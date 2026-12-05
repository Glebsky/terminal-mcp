//! One at a time for each path (`withPathLock` of the reference). A call takes its place in the
//! queue of every path it changes in one step and waits only for those who came before it. So the
//! calls on one path run in the order they came, and two calls never wait for each other.
use mcp_terminal_core::paths;
use std::{
    collections::HashMap,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
};

/// The last call in the queue of each path that has one.
#[derive(Default)]
pub(super) struct Queues {
    last: Mutex<HashMap<String, Arc<Gate>>>,
}

/// Closed while its call works. Whoever comes next on the same path waits until it opens.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: Condvar,
}

/// A call whose turn it is. The next one goes when this is dropped.
pub(super) struct Turn<'a> {
    queues: &'a Queues,
    keys: Vec<String>,
    gate: Arc<Gate>,
}

/// A holder that panicked left the value usable: it is one flag, or a map that is changed whole.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What two spellings of one path have in common. Windows does not tell the case of a name apart,
/// and neither does the key. A link is not followed, as in the reference.
fn key(path: &str, home: &str) -> String {
    paths::resolve(&[path], home).to_lowercase()
}

impl Queues {
    /// Waits until every earlier call on any of `paths` is over. `home` is where a path that is not
    /// absolute is counted from.
    pub(super) fn wait(&self, paths: &[&str], home: &str) -> Turn<'_> {
        let mut keys: Vec<String> = Vec::new();
        for path in paths {
            let key = key(path, home);
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        let gate = Arc::new(Gate::default());
        let earlier: Vec<Arc<Gate>> = {
            let mut last = locked(&self.last);
            let before = keys
                .iter()
                .filter_map(|key| last.insert(key.clone(), gate.clone()));
            before.collect()
        };
        for gate in earlier {
            let mut open = locked(&gate.open);
            while !*open {
                open = gate
                    .opened
                    .wait(open)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }
        Turn {
            queues: self,
            keys,
            gate,
        }
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        *locked(&self.gate.open) = true;
        self.gate.opened.notify_all();
        // A path nobody came to after this call has no queue any more.
        let mut last = locked(&self.queues.last);
        for key in &self.keys {
            if last
                .get(key)
                .is_some_and(|gate| Arc::ptr_eq(gate, &self.gate))
            {
                last.remove(key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::atomic::{AtomicBool, AtomicU32, Ordering},
        thread,
        time::Duration,
    };

    const HOME: &str = r"C:\q";

    #[test]
    fn calls_on_one_path_take_turns_and_calls_on_two_paths_never_wait_for_each_other() {
        let queues = Queues::default();
        let (busy, done) = (AtomicBool::new(false), AtomicU32::new(0));
        thread::scope(|scope| {
            for i in 0..24u32 {
                let (queues, busy, done) = (&queues, &busy, &done);
                scope.spawn(move || {
                    // One file under two spellings, and a second path taken before it or after it.
                    let file = [r"C:\q\File.txt", r"sub\..\FILE.TXT"][i as usize % 2];
                    let other = r"C:\q\other.txt";
                    let paths = if i % 3 == 0 {
                        [file, other]
                    } else {
                        [other, file]
                    };
                    let _turn = queues.wait(&paths, HOME);
                    assert!(!busy.swap(true, Ordering::SeqCst), "two calls at once");
                    thread::sleep(Duration::from_millis(2));
                    busy.store(false, Ordering::SeqCst);
                    done.fetch_add(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(done.load(Ordering::SeqCst), 24);
        assert!(locked(&queues.last).is_empty(), "a queue is left behind");
    }

    #[test]
    fn calls_on_one_path_run_in_the_order_they_came() {
        let queues = Queues::default();
        let path = r"C:\q\file.txt";
        let last = || {
            let last = locked(&queues.last);
            last.get(&key(path, HOME)).map(Arc::as_ptr)
        };
        let order = Mutex::new(Vec::new());
        let first = queues.wait(&[path], HOME);
        thread::scope(|scope| {
            for i in 0..8 {
                let before = last();
                let (queues, order) = (&queues, &order);
                scope.spawn(move || {
                    let _turn = queues.wait(&[path], HOME);
                    locked(order).push(i);
                });
                // The next one is started when this one has taken its place.
                while last() == before {
                    thread::sleep(Duration::from_millis(1));
                }
            }
            assert!(
                locked(&order).is_empty(),
                "a call did not wait for the first one"
            );
            drop(first);
        });
        assert_eq!(*locked(&order), [0, 1, 2, 3, 4, 5, 6, 7]);
        // Calls on other paths do not wait for it.
        let held = queues.wait(&[path], HOME);
        drop(queues.wait(&[r"C:\q\another.txt", r"C:\q\file.txt.bak"], HOME));
        drop(held);
    }
}
