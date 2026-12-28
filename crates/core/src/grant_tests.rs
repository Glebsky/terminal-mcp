use super::*;

fn places() -> Places {
    Places {
        profile: Some(r"C:\Users\me".to_owned()),
        system: vec![r"C:\Windows".to_owned(), r"C:\Program Files".to_owned()],
        server: vec![r"D:\srv\app".to_owned()],
    }
}

fn grant(access: Access) -> Grant {
    Grant {
        service: "main".to_owned(),
        model: "small".to_owned(),
        folder: r"D:\work\proj".to_owned(),
        access,
        commands: Vec::new(),
        browser: false,
        steps: 0,
    }
}

#[test]
fn a_folder_that_is_not_one_concrete_folder_is_denied() {
    let p = places();
    for folder in [
        r"C:\",
        "c:/",
        r"E:\",
        "e:",
        "C:",
        "proj",
        r".\proj",
        r"\\server\share\proj",
        r"D:\work\..\proj",
        r"D:\work\.\proj",
        "",
    ] {
        assert!(folder_denied(folder, &p), "{folder:?} is denied");
    }
}

#[test]
fn the_profile_and_its_usual_folders_are_denied_and_a_project_in_them_is_not() {
    let p = places();
    for folder in [
        r"C:\Users\me",
        r"c:\users\ME\",
        r"C:\Users",
        r"C:\Users\me\Desktop",
        "C:/Users/me/Documents/",
        r"C:\Users\me\Downloads",
        r"C:\Users\me\AppData",
        r"C:\Users\me\AppData\Local\Temp\proj",
    ] {
        assert!(folder_denied(folder, &p), "{folder:?} is denied");
    }
    for folder in [
        r"C:\Users\me\Desktop\proj",
        r"C:\Users\me\source\proj",
        r"C:\Users\me\Desktop2",
        r"C:\Users\other\proj",
        r"D:\work\proj",
    ] {
        assert!(!folder_denied(folder, &p), "{folder:?} is a project folder");
    }
}

#[test]
fn the_system_and_the_server_are_denied_with_all_inside_them() {
    let p = places();
    for folder in [
        r"C:\Windows",
        r"C:\Windows\System32",
        r"C:\Program Files\App\data",
        r"D:\srv\app",
        r"d:\SRV\app\config",
    ] {
        assert!(folder_denied(folder, &p), "{folder:?} is denied");
    }
    // A name that only starts the same is another folder; the folder above the server is a
    // project like any other, the file layer still guards the protected paths in it.
    for folder in [r"C:\Windows2\x", r"D:\srv\app2", r"D:\srv"] {
        assert!(!folder_denied(folder, &p), "{folder:?} is allowed");
    }
    // Without a profile in the environment nothing of a profile is known, the rest holds.
    let bare = Places {
        profile: None,
        ..places()
    };
    assert!(!folder_denied(r"C:\Users\me", &bare));
    assert!(folder_denied(r"C:\Windows", &bare));
}

#[test]
fn the_three_levels_are_read_write_and_full() {
    assert_eq!(Access::parse("read"), Some(Access::Read));
    assert_eq!(Access::parse("write"), Some(Access::Write));
    assert_eq!(Access::parse("full"), Some(Access::Full));
    assert_eq!(Access::parse("FULL"), None);
    assert_eq!(Access::parse("admin"), None);
    assert_eq!(Access::Full.name(), "full");
    assert_eq!(Access::Read.name(), "read");
    assert_eq!(Access::Write.name(), "write");
    assert!(!Access::Read.writes() && !Access::Read.runs());
    assert!(Access::Write.writes() && !Access::Write.runs());
    assert!(Access::Full.writes() && Access::Full.runs());
    assert!(Access::Read < Access::Write && Access::Write < Access::Full);
}

#[test]
fn a_proposal_is_not_a_grant_until_the_owner_confirms_it() {
    let mut g = Grants::default();
    let id = g.propose(grant(Access::Full)).unwrap();
    assert_eq!(id, 1);
    assert!(g.live.is_empty(), "nothing is granted by a proposal");
    assert_eq!(g.confirm(id, None), Ok(id));
    assert_eq!(g.live[&id].access, Access::Full);
    assert!(g.proposed.is_empty());
    assert_eq!(g.confirm(id, None), Err(Refusal::Unknown), "confirmed once");
    assert_eq!(g.confirm(77, None), Err(Refusal::Unknown));
}

#[test]
fn the_owner_lowers_the_level_and_nobody_raises_it() {
    let mut g = Grants::default();
    let low = g.propose(grant(Access::Write)).unwrap();
    assert_eq!(g.confirm(low, Some(Access::Full)), Err(Refusal::Raise));
    assert!(
        g.live.is_empty() && g.proposed.contains_key(&low),
        "it still waits"
    );
    assert_eq!(g.confirm(low, Some(Access::Read)), Ok(low));
    assert_eq!(g.live[&low].access, Access::Read);

    // Lowered below full, the commands of the proposal are dropped: they need full.
    let mut with_commands = grant(Access::Full);
    with_commands.commands = vec!["cargo test".to_owned()];
    let id = g.propose(with_commands).unwrap();
    assert_eq!(g.confirm(id, Some(Access::Write)), Ok(id));
    assert!(g.live[&id].commands.is_empty());
}

#[test]
fn the_owner_issues_revokes_and_declines() {
    let mut g = Grants::default();
    let a = g.issue(grant(Access::Read)).unwrap();
    let b = g.propose(grant(Access::Full)).unwrap();
    assert_eq!((a, b), (1, 2), "one row of numbers for both");
    assert!(g.revoke(a));
    assert!(!g.revoke(a), "gone");
    assert!(g.live.is_empty());
    assert!(g.decline(b));
    assert!(!g.decline(b));
    assert_eq!(g.confirm(b, None), Err(Refusal::Unknown));
    assert_eq!(
        g.issue(grant(Access::Read)),
        Ok(3),
        "a number is not used twice"
    );
}

#[test]
fn at_most_eight_grants_and_eight_proposals() {
    let mut g = Grants::default();
    for _ in 0..GRANTS_MOST {
        g.issue(grant(Access::Read)).unwrap();
    }
    assert_eq!(g.issue(grant(Access::Read)), Err(Refusal::Full));
    for _ in 0..PROPOSALS_MOST {
        g.propose(grant(Access::Read)).unwrap();
    }
    assert_eq!(g.propose(grant(Access::Read)), Err(Refusal::Full));
    let waiting = *g.proposed.keys().next().unwrap();
    assert_eq!(
        g.confirm(waiting, None),
        Err(Refusal::Full),
        "no room among the grants"
    );
    assert!(g.proposed.contains_key(&waiting));
    let first = *g.live.keys().next().unwrap();
    g.revoke(first);
    assert_eq!(g.confirm(waiting, None), Ok(waiting));
}

#[test]
fn a_grant_of_a_wrong_shape_is_refused() {
    let mut g = Grants::default();
    let mut no_service = grant(Access::Read);
    no_service.service = " ".to_owned();
    let mut no_model = grant(Access::Read);
    no_model.model = String::new();
    let mut commands_without_full = grant(Access::Write);
    commands_without_full.commands = vec!["npm test".to_owned()];
    let mut too_many = grant(Access::Full);
    too_many.commands = (0..=COMMANDS_MOST).map(|n| format!("run {n}")).collect();
    let mut too_long = grant(Access::Full);
    too_long.commands = vec!["x".repeat(COMMAND_LONGEST + 1)];
    let mut empty_command = grant(Access::Full);
    empty_command.commands = vec!["  ".to_owned()];
    for bad in [
        no_service,
        no_model,
        commands_without_full,
        too_many,
        too_long,
        empty_command,
    ] {
        assert_eq!(g.propose(bad.clone()), Err(Refusal::Shape));
        assert_eq!(g.issue(bad), Err(Refusal::Shape));
    }
    assert_eq!(g.next, 0, "a refused grant takes no number");
    let mut most = grant(Access::Full);
    most.commands = (0..COMMANDS_MOST)
        .map(|_| "y".repeat(COMMAND_LONGEST))
        .collect();
    assert!(g.issue(most).is_ok());
}
