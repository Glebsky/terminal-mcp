//! The two things the settings need from `path.win32` of Node: joining a folder with a name, and
//! whether a path, once resolved, is the root of a drive or of a share (SPEC-012 FR-6).

fn is_separator(c: char) -> bool {
    c == '\\' || c == '/'
}

/// `path.join(folder, name)` for a folder that is already a clean absolute path.
pub fn join(folder: &str, name: &str) -> String {
    format!("{}\\{name}", folder.trim_end_matches(is_separator))
}

struct Parsed<'a> {
    /// `C:` or `\\server\share`, or nothing.
    device: String,
    absolute: bool,
    rest: &'a str,
}

fn parse(path: &str) -> Parsed<'_> {
    let chars: Vec<(usize, char)> = path.char_indices().collect();
    let at = |index: usize| chars.get(index).map(|pair| pair.1);
    let offset = |index: usize| chars.get(index).map_or(path.len(), |pair| pair.0);
    if at(0).is_some_and(is_separator) {
        if at(1).is_some_and(is_separator) {
            // \\server\share: both names are needed, or it is a path from the root of the current drive.
            let run = |mut index: usize, separators: bool| {
                while at(index).is_some_and(|c| is_separator(c) == separators) {
                    index += 1;
                }
                index
            };
            let server_end = run(2, false);
            if server_end > 2 && server_end < chars.len() {
                let share_start = run(server_end, true);
                let share_end = run(share_start, false);
                if share_end > share_start {
                    let server = &path[offset(2)..offset(server_end)];
                    let share = &path[offset(share_start)..offset(share_end)];
                    return Parsed {
                        device: format!("\\\\{server}\\{share}"),
                        absolute: true,
                        rest: &path[offset(share_end)..],
                    };
                }
            }
        }
        return Parsed {
            device: String::new(),
            absolute: true,
            rest: &path[offset(1)..],
        };
    }
    if at(0).is_some_and(|c| c.is_ascii_alphabetic()) && at(1) == Some(':') {
        let absolute = at(2).is_some_and(is_separator);
        return Parsed {
            device: path[..2].to_owned(),
            absolute,
            rest: &path[offset(if absolute { 3 } else { 2 })..],
        };
    }
    Parsed {
        device: String::new(),
        absolute: false,
        rest: path,
    }
}

/// Whether `path.resolve(path)` gives a path whose `path.parse(..).root` is the whole of it.
/// `folder_on` answers where the process stands on a drive such as `D:` when the path is `D:name`.
pub fn resolves_to_root(
    path: &str,
    current: &str,
    folder_on: &dyn Fn(&str) -> Option<String>,
) -> bool {
    let given = parse(path);
    let mut tail = String::new();
    if !given.absolute {
        let mut base = current.to_owned();
        if !given.device.is_empty() {
            base = folder_on(&given.device).unwrap_or(base);
            if !parse(&base).device.eq_ignore_ascii_case(&given.device) {
                base = format!("{}\\", given.device);
            }
        }
        tail.push_str(parse(&base).rest);
        tail.push('\\');
    }
    tail.push_str(given.rest);
    let mut names: Vec<&str> = Vec::new();
    for name in tail.split(is_separator) {
        match name {
            "" | "." => {}
            ".." => {
                names.pop();
            }
            name => names.push(name),
        }
    }
    names.is_empty()
}

/// The same question for the running process.
pub fn is_root_here(path: &str) -> bool {
    let current = std::env::current_dir()
        .map(|dir| dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    resolves_to_root(path, &current, &|device| {
        std::env::var_os(format!("={device}")).map(|dir| dir.to_string_lossy().into_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(path: &str) -> bool {
        resolves_to_root(path, r"C:\work\here", &|_| None)
    }

    #[test]
    fn drives_and_shares_are_roots() {
        for path in [
            r"C:\",
            "C:/",
            "/",
            r"\",
            r"C:\a\..",
            r"C:\.",
            r"D:",
            r"D:\",
            r"\\server\share",
            r"\\server\share\",
            r"..\..",
            r"C:..\..\..",
        ] {
            assert!(root(path), "{path} is a root");
        }
    }

    #[test]
    fn folders_are_not_roots() {
        for path in [
            r"C:\a",
            "sub dir",
            ".",
            r"C:",
            r"C:name",
            r"\\server\share\a",
            r"\a",
            r"..",
            r"\\server",
        ] {
            assert!(!root(path), "{path} is not a root");
        }
    }

    #[test]
    fn a_drive_relative_path_starts_where_the_process_stands_on_that_drive() {
        assert!(!resolves_to_root("D:", r"C:\work", &|_| Some(
            r"D:\deep".to_owned()
        )));
        assert!(resolves_to_root("D:..", r"C:\work", &|_| Some(
            r"D:\deep".to_owned()
        )));
    }

    #[test]
    fn joins_with_one_separator() {
        assert_eq!(join(r"C:\a\", ".env"), r"C:\a\.env");
        assert_eq!(join(r"C:\a", "workspace"), r"C:\a\workspace");
    }
}
