use super::*;

fn list() -> Vec<String> {
    DEFAULT_LIST.iter().map(|c| (*c).to_owned()).collect()
}

#[test]
fn a_command_that_begins_with_an_entry_of_the_list_is_listed() {
    for command in [
        "cargo test",
        "cargo test --release -- --nocapture",
        "git status",
        "  npm run check  ",
        "CARGO TEST",
        "git diff HEAD~1",
        "cargo build --release",
        "cargo test \"name with spaces\"",
    ] {
        assert_eq!(judge(command, &list()), Verdict::Listed, "{command}");
    }
}

#[test]
fn an_entry_is_whole_words_and_not_the_beginning_of_a_word() {
    for command in [
        "cargo testing",
        "git statusx",
        "cargo",
        "git",
        "npm run checker",
    ] {
        assert_eq!(judge(command, &list()), Verdict::Other, "{command}");
    }
}

#[test]
fn chains_redirections_and_substitutions_are_refused_even_after_a_listed_start() {
    for command in [
        "cargo test && del x",
        "cargo test | more",
        "cargo test > out.txt",
        "cargo test >> out.txt",
        "cargo test < in.txt",
        "cargo test; rm x",
        "cargo test `whoami`",
        "cargo test $(whoami)",
        "cargo test (calc)",
        "cargo test (calc",
        "cargo test calc)",
        "cargo test ${env:X}",
        "cargo test & calc",
        "cargo test\nrm x",
        "cargo test\rrm x",
        "cargo test 2>&1",
        "del x && cargo test",
    ] {
        assert_eq!(judge(command, &list()), Verdict::Chain, "{command:?}");
    }
}

#[test]
fn what_is_not_in_the_list_is_other_and_an_empty_list_lists_nothing() {
    for command in ["rm -r x", "del x", "powershell -c calc", "", "   "] {
        assert_eq!(judge(command, &list()), Verdict::Other, "{command:?}");
    }
    assert_eq!(judge("cargo test", &[]), Verdict::Other);
    // An entry of the owner's list works the same way, and a blank entry lists nothing.
    let mine = vec!["make all".to_owned(), " ".to_owned(), String::new()];
    assert_eq!(judge("make all -j4", &mine), Verdict::Listed);
    assert_eq!(judge("make clean", &mine), Verdict::Other);
    assert_eq!(judge("anything", &mine), Verdict::Other);
}

#[test]
fn the_default_list_is_the_eight_of_the_spec() {
    assert_eq!(
        DEFAULT_LIST,
        [
            "cargo check",
            "cargo test",
            "cargo build",
            "npm run check",
            "npm run test",
            "npm run build",
            "git status",
            "git diff",
        ]
    );
}
