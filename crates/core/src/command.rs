//! SPEC-022 FR-8: which commands a worker may run on its own. A command that begins with an entry of
//! the list of the owner, as whole words, and has no chain, redirection or substitution, runs without a
//! card. A command with one of those is refused as it is. Any other command goes to a card.

/// What the default list of the grant offers (FR-8).
pub const DEFAULT_LIST: [&str; 8] = [
    "cargo check",
    "cargo test",
    "cargo build",
    "npm run check",
    "npm run test",
    "npm run build",
    "git status",
    "git diff",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// On the list: it runs without a card.
    Listed,
    /// It chains, redirects or substitutes: refused, with no card.
    Chain,
    /// Not on the list: a card for the owner.
    Other,
}

/// Signs that join, redirect or substitute. PowerShell also runs what stands in round brackets, so
/// they are refused too: more than the `$(` of the spec, and nothing a listed command needs.
const CHAIN: &[char] = &['&', '|', ';', '>', '<', '`', '(', ')', '\n', '\r'];

pub fn judge(command: &str, list: &[String]) -> Verdict {
    if command.chars().any(|c| CHAIN.contains(&c)) || command.contains("${") {
        return Verdict::Chain;
    }
    let words: Vec<&str> = command.split_whitespace().collect();
    let listed = list.iter().any(|entry| {
        let entry: Vec<&str> = entry.split_whitespace().collect();
        !entry.is_empty()
            && words.len() >= entry.len()
            && words
                .iter()
                .zip(&entry)
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
    });
    if listed {
        Verdict::Listed
    } else {
        Verdict::Other
    }
}

#[cfg(test)]
#[path = "command_tests.rs"]
mod tests;
