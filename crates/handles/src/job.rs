//! A group of processes that ends as one (SPEC-011 R4a).
//!
//! A command started by `terminal_execute` may start processes of its own, and those may outlive the
//! process that started them. Windows keeps every process started inside a job in that job, so ending
//! the job ends the whole tree, including a process whose parent has already exited.
//!
//! The job is not set to end its processes when the last handle to it closes: a process that a command
//! left running in the background must outlive the call and the server, as with the TS reference. The
//! job is ended only when asked, at a time limit or when the call is cancelled.

use std::io;

/// A job with no limits. Dropping it closes the handle and leaves its processes running.
#[derive(Debug)]
pub struct Job {
    #[cfg(windows)]
    handle: std::os::windows::io::OwnedHandle,
}

impl Job {
    /// A new job without a name, which no other program can open.
    pub fn new() -> io::Result<Job> {
        sys::new()
    }

    /// A job whose processes end when its last handle closes: a tunnel program ends with the server,
    /// however the server ends (SPEC-011 R4c, FR-11).
    pub fn ending_with_owner() -> io::Result<Job> {
        sys::ending_with_owner()
    }

    /// Puts the process into the job. Every process it starts from now on is in the job too.
    pub fn assign(&self, process: RawProcess) -> io::Result<()> {
        sys::assign(self, process)
    }

    /// Ends every process in the job with `code` as its exit code.
    pub fn terminate(&self, code: u32) -> io::Result<()> {
        sys::terminate(self, code)
    }

    /// How many processes of the job are still running.
    pub fn active(&self) -> io::Result<u32> {
        sys::active(self)
    }
}

/// Keeps the standard input, output and error of this process out of the processes it starts. Windows
/// hands every inheritable handle to a child, so without this a command and whatever it leaves running
/// would hold the pipes the server talks to its parent through, as the reference's children do not.
pub fn private_std_handles() {
    sys::private_std_handles();
}

/// The handle of a live process, borrowed for one call (`Child::raw_handle` of std or tokio).
#[cfg(windows)]
pub type RawProcess = std::os::windows::io::RawHandle;
#[cfg(not(windows))]
pub type RawProcess = *mut std::ffi::c_void;

/// Lets every thread of a process that was started suspended run. A process is started suspended so
/// that it is in the job before it can start anything; this is the step after `Job::assign`.
pub fn resume(pid: u32) -> io::Result<()> {
    sys::resume(pid)
}

#[cfg(windows)]
mod sys {
    use super::{Job, RawProcess};
    use std::{
        io, mem,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, FALSE, HANDLE, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                Thread32Next,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
                QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
            },
            Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME},
        },
    };

    fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `handle` was just returned by Windows to this process, is valid and is owned by nobody else.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    fn done(ok: i32) -> io::Result<()> {
        if ok == FALSE {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub fn new() -> io::Result<Job> {
        // SAFETY: both pointers may be null: default security, no name.
        let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        Ok(Job {
            handle: owned(handle)?,
        })
    }

    pub fn ending_with_owner() -> io::Result<Job> {
        let job = new()?;
        // SAFETY: a plain structure of integers, for which all zeroes is a valid value.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        // SAFETY: the job handle lives in `job`; `info` is a live buffer of `size` bytes for the call.
        done(unsafe {
            SetInformationJobObject(
                job.handle.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size,
            )
        })?;
        Ok(job)
    }

    pub fn assign(job: &Job, process: RawProcess) -> io::Result<()> {
        // SAFETY: the job handle lives in `job`; the caller lends a live process handle for this call.
        done(unsafe { AssignProcessToJobObject(job.handle.as_raw_handle(), process) })
    }

    pub fn terminate(job: &Job, code: u32) -> io::Result<()> {
        // SAFETY: the job handle lives in `job`.
        done(unsafe { TerminateJobObject(job.handle.as_raw_handle(), code) })
    }

    pub fn active(job: &Job) -> io::Result<u32> {
        // SAFETY: a plain structure of integers, for which all zeroes is a valid value.
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { mem::zeroed() };
        let size = mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32;
        // SAFETY: `info` is a live buffer of `size` bytes for the call; the returned length is not wanted.
        done(unsafe {
            QueryInformationJobObject(
                job.handle.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size,
                ptr::null_mut(),
            )
        })?;
        Ok(info.ActiveProcesses)
    }

    pub fn private_std_handles() {
        use windows_sys::Win32::{
            Foundation::{HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation},
            System::Console::{
                GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
            },
        };
        for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: GetStdHandle takes a constant and returns a handle this process owns, or none.
            let handle = unsafe { GetStdHandle(which) };
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                continue;
            }
            // SAFETY: the handle is live for the life of the process; only its inherit flag changes.
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
        }
    }

    pub fn resume(pid: u32) -> io::Result<()> {
        // SAFETY: no pointers; the snapshot handle is owned below.
        let snapshot = owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) })?;
        // SAFETY: a plain structure of integers, for which all zeroes is a valid value.
        let mut entry: THREADENTRY32 = unsafe { mem::zeroed() };
        entry.dwSize = mem::size_of::<THREADENTRY32>() as u32;
        let mut resumed = 0;
        // SAFETY: the snapshot handle lives in `snapshot` and `entry` is a live buffer of the size it states.
        let mut more = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) } != FALSE;
        while more {
            if entry.th32OwnerProcessID == pid {
                // SAFETY: no pointers; a null handle is checked.
                let thread =
                    unsafe { OpenThread(THREAD_SUSPEND_RESUME, FALSE, entry.th32ThreadID) };
                if thread.is_null() {
                    return Err(io::Error::last_os_error());
                }
                // SAFETY: `thread` was just opened; it is resumed once and closed here.
                let count = unsafe { ResumeThread(thread) };
                // SAFETY: as above; closed exactly once.
                unsafe { CloseHandle(thread) };
                if count == u32::MAX {
                    return Err(io::Error::last_os_error());
                }
                resumed += 1;
            }
            // SAFETY: as for `Thread32First`.
            more = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) } != FALSE;
        }
        if resumed == 0 {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no thread of process {pid}"),
            ));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod sys {
    use super::{Job, RawProcess};
    use std::io;

    fn unsupported<T>() -> io::Result<T> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "jobs are a Windows feature",
        ))
    }
    pub fn new() -> io::Result<Job> {
        unsupported()
    }
    pub fn ending_with_owner() -> io::Result<Job> {
        unsupported()
    }
    pub fn assign(_: &Job, _: RawProcess) -> io::Result<()> {
        unsupported()
    }
    pub fn terminate(_: &Job, _: u32) -> io::Result<()> {
        unsupported()
    }
    pub fn active(_: &Job) -> io::Result<u32> {
        unsupported()
    }
    pub fn private_std_handles() {}
    pub fn resume(_: u32) -> io::Result<()> {
        unsupported()
    }
}
