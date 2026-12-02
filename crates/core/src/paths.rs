//! Windows path arithmetic as the TS reference gets it from Node's `path.win32`. Text only: nothing
//! here touches the file system, so the rules of the sandbox can be checked on any machine.

fn sep(c: char) -> bool {
    c == '\\' || c == '/'
}

/// `path.isAbsolute`: rooted at a separator, or a drive letter followed by one.
pub fn is_absolute(path: &str) -> bool {
    let mut chars = path.chars();
    match chars.next() {
        Some(c) if sep(c) => true,
        Some(c) => {
            c.is_ascii_alphabetic() && chars.next() == Some(':') && chars.next().is_some_and(sep)
        }
        None => false,
    }
}

/// The device of a path (`C:` or `\\server\share`), where the rest begins, and whether it is absolute.
fn root(path: &[char]) -> (String, usize, bool) {
    let len = path.len();
    let text = |from: usize, to: usize| path[from..to].iter().collect::<String>();
    // The end of a run of separators, or of anything else, that starts at `at`.
    let run = |mut at: usize, separators: bool| {
        while at < len && sep(path[at]) == separators {
            at += 1;
        }
        at
    };
    if len == 0 {
        return (String::new(), 0, false);
    }
    if sep(path[0]) {
        if len == 1 || !sep(path[1]) {
            return (String::new(), 1, true);
        }
        let server = run(2, false);
        let share = run(server, true);
        let end = run(share, false);
        if server > 2 && server < len && share < len {
            let name = text(2, server);
            return if name == "." || name == "?" {
                (format!("\\\\{name}"), 4, true)
            } else {
                (format!("\\\\{name}\\{}", text(share, end)), end, true)
            };
        }
        return (String::new(), 0, true);
    }
    if len > 1 && path[0].is_ascii_alphabetic() && path[1] == ':' {
        let rooted = len > 2 && sep(path[2]);
        return (text(0, 2), if rooted { 3 } else { 2 }, rooted);
    }
    (String::new(), 0, false)
}

/// `.` and `..` folded away and separators made uniform; `..` above the root is dropped unless `above`.
fn fold(path: &str, above: bool) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for part in path.split(sep) {
        match part {
            "" | "." => {}
            ".." => {
                if kept.last().is_some_and(|last| *last != "..") {
                    kept.pop();
                } else if above {
                    kept.push("..");
                }
            }
            _ => kept.push(part),
        }
    }
    kept.join("\\")
}

/// `path.resolve(...parts)`: the last absolute part wins, earlier parts are its prefix, and the result
/// is folded. `cwd` stands for `process.cwd()`.
pub fn resolve(parts: &[&str], cwd: &str) -> String {
    let mut device = String::new();
    let mut tail = String::new();
    let mut absolute = false;
    for index in (-1..parts.len() as isize).rev() {
        let drive_root;
        let path: &str = if index >= 0 {
            let part = parts[index as usize];
            if part.is_empty() {
                continue;
            }
            part
        } else if device.is_empty() {
            cwd
        } else {
            // The current directory of that drive: the process one when it is on the drive, else the drive root.
            let lead: String = cwd.chars().take(2).collect();
            if lead.to_lowercase() != device.to_lowercase() && cwd.chars().nth(2) == Some('\\') {
                drive_root = format!("{device}\\");
                &drive_root
            } else {
                cwd
            }
        };
        let chars: Vec<char> = path.chars().collect();
        let (found, rest, rooted) = root(&chars);
        if !found.is_empty() {
            if device.is_empty() {
                device = found;
            } else if found.to_lowercase() != device.to_lowercase() {
                continue; // This part points to another device, so it does not apply.
            }
        }
        if absolute {
            if !device.is_empty() {
                break;
            }
        } else {
            tail = format!("{}\\{tail}", chars[rest..].iter().collect::<String>());
            absolute = rooted;
            if rooted && !device.is_empty() {
                break;
            }
        }
    }
    let tail = fold(&tail, !absolute);
    if absolute {
        format!("{device}\\{tail}")
    } else if device.is_empty() && tail.is_empty() {
        ".".to_owned()
    } else {
        format!("{device}{tail}")
    }
}

/// Bytes of the root (`C:\` or `\\server\share\`) at the start of a resolved absolute path.
fn root_len(path: &str) -> usize {
    let chars: Vec<char> = path.chars().collect();
    (root(&chars).0.len() + 1).min(path.len())
}

/// `path.dirname` of a resolved path. `None` at a root, where the reference sees `dirname(p) === p`.
pub fn parent(path: &str) -> Option<&str> {
    let root = root_len(path);
    let rest = path.get(root..).filter(|rest| !rest.is_empty())?;
    Some(match rest.rfind('\\') {
        Some(at) => &path[..root + at],
        None => &path[..root],
    })
}

/// `path.basename` of a resolved path.
pub fn file_name(path: &str) -> &str {
    path.rsplit('\\').next().unwrap_or(path)
}

/// `path.join(dir, name)` for a resolved directory and one plain name.
pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('\\') {
        format!("{dir}{name}")
    } else {
        format!("{dir}\\{name}")
    }
}

/// `isInside(root, target)` of the reference: the same path or one below it. Windows compares without case.
pub fn is_inside(root: &str, target: &str, cwd: &str) -> bool {
    let root = resolve(&[root], cwd).to_lowercase();
    let target = resolve(&[target], cwd).to_lowercase();
    target == root
        || target
            .strip_prefix(root.as_str())
            .is_some_and(|rest| root.ends_with('\\') || rest.starts_with('\\'))
}

/// The first name of `target` below `dir`: `path.relative(dir, target).split(sep)[0]`. Empty when they are the same.
pub fn first_below(dir: &str, target: &str, cwd: &str) -> String {
    let dir = resolve(&[dir], cwd).to_lowercase();
    let target = resolve(&[target], cwd).to_lowercase();
    let rest = target.strip_prefix(dir.as_str()).unwrap_or("");
    let rest = rest.trim_start_matches('\\');
    rest.split('\\').next().unwrap_or("").to_owned()
}

/// One spelling for every way Windows lets a caller name the same file: no `\\?\` prefix, no stream
/// suffix, no trailing dots or spaces, no case (`policyKey` of the reference).
pub fn policy_key(input: &str, cwd: &str) -> String {
    let resolved = resolve(&[input], cwd);
    let unc = resolved
        .get(..8)
        .is_some_and(|lead| lead.eq_ignore_ascii_case("\\\\?\\UNC\\"));
    let flat = if unc {
        format!("\\\\{}", &resolved[8..])
    } else {
        match resolved.strip_prefix("\\\\?\\") {
            Some(rest) => rest.to_owned(),
            None => resolved,
        }
    };
    let cut = root_len(&flat);
    let (head, rest) = match flat.get(..cut) {
        Some(head) => (head, &flat[cut..]),
        None => ("", flat.as_str()),
    };
    let names: Vec<&str> = rest
        .split('\\')
        .map(|name| {
            let name = name.split(':').next().unwrap_or("");
            name.trim_end_matches(['.', ' '])
        })
        .collect();
    format!("{head}{}", names.join("\\")).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    const CWD: &str = "D:\\work";

    #[test]
    fn resolve_follows_the_reference_for_every_spelling_a_client_may_send() {
        for (parts, expected) in [
            (vec!["C:\\root", "sub\\..\\a.txt"], "C:\\root\\a.txt"),
            (vec!["C:\\root", "./x//y/"], "C:\\root\\x\\y"),
            (vec!["C:\\root", "a.txt\\."], "C:\\root\\a.txt"),
            (vec!["C:\\root", "..\\..\\.."], "C:\\"),
            (vec!["C:\\root", ".env."], "C:\\root\\.env."),
            (vec!["C:\\root", "..foo"], "C:\\root\\..foo"),
            (vec!["C:\\root", "C:a.txt"], "C:\\root\\a.txt"),
            (vec!["C:\\root", "Q:a.txt"], "Q:\\a.txt"),
            (vec!["C:\\root", "d:a.txt"], "d:\\work\\a.txt"), // The drive keeps the spelling of the part that named it.
            (vec!["C:\\root", "D:/other/x"], "D:\\other\\x"),
            (vec!["/Windows"], "D:\\Windows"),
            (vec!["C:\\root", "\\Windows"], "C:\\Windows"),
            (vec!["x"], "D:\\work\\x"),
            (vec!["//server/share/x/../y"], "\\\\server\\share\\y"),
            (vec!["\\\\server\\share"], "\\\\server\\share\\"),
            (vec!["\\\\?\\C:\\a\\b"], "\\\\?\\C:\\a\\b"),
            (vec!["\\\\.\\NUL"], "\\\\.\\NUL"),
            (vec!["C:\\"], "C:\\"),
        ] {
            assert_eq!(resolve(&parts, CWD), expected, "{parts:?}");
        }
    }
    #[test]
    fn absolute_means_rooted_not_merely_on_a_drive() {
        for path in ["C:\\x", "c:/x", "\\x", "/x", "\\\\server\\share"] {
            assert!(is_absolute(path), "{path}");
        }
        for path in ["", "x", "C:x", "C:", ".\\x", ".."] {
            assert!(!is_absolute(path), "{path}");
        }
    }
    #[test]
    fn inside_is_the_folder_itself_or_below_it_whatever_the_case() {
        for (root, target, expected) in [
            ("C:\\Root", "c:\\root", true),
            ("C:\\Root", "c:\\root\\Sub\\a.txt", true),
            ("C:\\root", "C:\\root\\..foo", true),
            ("C:\\", "C:\\x", true),
            ("C:\\root", "C:\\rootx", false),
            ("C:\\root", "C:\\root\\..\\x", false),
            ("C:\\root", "C:\\", false),
            ("C:\\root", "D:\\root", false),
            ("C:\\root", "\\\\?\\C:\\root\\a.txt", false),
            ("C:\\root", "\\\\server\\share\\root", false),
            ("C:\\root", "\\\\.\\NUL", false),
        ] {
            assert_eq!(is_inside(root, target, CWD), expected, "{root} <- {target}");
        }
    }
    #[test]
    fn policy_key_is_the_same_for_every_spelling_of_one_file() {
        for (path, expected) in [
            ("C:\\Root\\.ENV", "c:\\root\\.env"),
            ("C:\\root\\.env::$DATA", "c:\\root\\.env"),
            ("C:\\root\\.env. .", "c:\\root\\.env"),
            ("C:\\root\\Folder .\\a.txt:alt", "c:\\root\\folder\\a.txt"),
            ("\\\\?\\C:\\root\\X", "c:\\root\\x"),
            ("\\\\?\\UNC\\Srv\\Share\\A", "\\\\srv\\share\\a"),
            ("C:\\", "c:\\"),
        ] {
            assert_eq!(policy_key(path, CWD), expected, "{path}");
        }
    }
    #[test]
    fn parents_names_and_joins_stop_at_the_root() {
        assert_eq!(parent("C:\\a\\b"), Some("C:\\a"));
        assert_eq!(parent("C:\\a"), Some("C:\\"));
        assert_eq!(parent("C:\\"), None);
        assert_eq!(parent("\\\\server\\share\\a"), Some("\\\\server\\share\\"));
        assert_eq!(parent("\\\\server\\share\\"), None);
        assert_eq!(file_name("C:\\a\\b.txt"), "b.txt");
        assert_eq!(join("C:\\", "a"), "C:\\a");
        assert_eq!(join("C:\\a", "b"), "C:\\a\\b");
        assert_eq!(
            first_below("C:\\App", "c:\\app\\.env.local\\x", CWD),
            ".env.local"
        );
        assert_eq!(first_below("C:\\App", "c:\\app", CWD), "");
    }
}
