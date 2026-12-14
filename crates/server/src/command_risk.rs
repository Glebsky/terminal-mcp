//! SPEC-013, second slice: the risk of a command for the approval card, from PowerShell's own parser.
//! The command is handed to a short helper process on stdin and is never run. Anything the parser
//! cannot vouch for is `critical`: an error, a timeout, a computed command name, a script block,
//! a subexpression, a .NET call, a redirection, a nested shell or any command not on the lists.
use crate::approval::Risk;
use base64::Engine;
use serde_json::Value;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Owner's decision 14.12: three seconds, then `critical`.
const PARSE_TIMEOUT: Duration = Duration::from_secs(3);
const ANSWER_MOST: usize = 256 * 1024;
const COMMAND_MOST: usize = 64 * 1024;

/// Only reads (owner's decision 14.12).
const LOW: &[&str] = &[
    "get-childitem",
    "dir",
    "ls",
    "gci",
    "get-content",
    "type",
    "cat",
    "gc",
    "get-item",
    "gi",
    "get-location",
    "pwd",
    "gl",
    "resolve-path",
    "rvpa",
    "test-path",
    "select-string",
    "sls",
];
/// Direct changes of files (owner's decision 14.12).
const HIGH: &[&str] = &[
    "new-item",
    "ni",
    "mkdir",
    "md",
    "set-content",
    "sc",
    "add-content",
    "ac",
    "out-file",
    "copy-item",
    "cp",
    "copy",
    "cpi",
    "move-item",
    "mv",
    "move",
    "mi",
    "rename-item",
    "ren",
    "rni",
];
/// Git options that point it at another repository, configuration or program.
const GIT_REDIRECTING: &[&str] = &[
    "-c",
    "-C",
    "--git-dir",
    "--work-tree",
    "--exec-path",
    "--namespace",
    "--config-env",
];

/// The helper: reads the command from stdin and prints what the parser found, as JSON.
const HELPER: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [System.Text.Encoding]::UTF8
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$text = [Console]::In.ReadToEnd()
$tokens = $null; $errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseInput($text, [ref]$tokens, [ref]$errors)
function Count($type) { @($ast.FindAll({ param($x) $x -is $type }.GetNewClosure(), $true)).Count }
$commands = @($ast.FindAll({ param($x) $x -is [System.Management.Automation.Language.CommandAst] }, $true) | ForEach-Object {
  $name = $_.GetCommandName()
  $op = [string]$_.InvocationOperator
  $rest = @($_.CommandElements | Select-Object -Skip 1 | ForEach-Object {
    if ($_ -is [System.Management.Automation.Language.StringConstantExpressionAst]) { $_.Value }
    elseif ($_ -is [System.Management.Automation.Language.CommandParameterAst]) { '-' + $_.ParameterName }
    else { '<expr>' }
  })
  @{ name = $name; op = $op; args = $rest }
})
$answer = @{
  errors = @($errors).Count
  commands = $commands
  redirections = (Count ([System.Management.Automation.Language.RedirectionAst]))
  blocks = (Count ([System.Management.Automation.Language.ScriptBlockExpressionAst]))
  subexpressions = (Count ([System.Management.Automation.Language.SubExpressionAst]))
  members = (Count ([System.Management.Automation.Language.InvokeMemberExpressionAst]))
}
[Console]::Out.Write((ConvertTo-Json $answer -Depth 5 -Compress))
"#;

fn system(name: &str) -> std::path::PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    std::path::PathBuf::from(root).join("System32").join(name)
}

/// What the card shows and the risk: the risk, the commands as parsed, and why it is critical.
pub struct Verdict {
    pub risk: Risk,
    pub commands: Vec<String>,
    pub reason: Option<&'static str>,
}

fn critical(reason: &'static str, commands: Vec<String>) -> Verdict {
    Verdict {
        risk: Risk::Critical,
        commands,
        reason: Some(reason),
    }
}

fn rank(risk: Risk) -> u8 {
    match risk {
        Risk::None => 0,
        Risk::Low => 1,
        Risk::High => 2,
        Risk::Critical => 3,
    }
}

/// One git call by its arguments after `git`.
fn git(args: &[String]) -> Risk {
    let mut rest = args.iter();
    let sub = loop {
        match rest.next() {
            None => return Risk::Critical,
            Some(arg) if arg == "<expr>" => return Risk::Critical,
            Some(arg)
                if GIT_REDIRECTING
                    .iter()
                    .any(|o| arg == o || arg.starts_with(&format!("{o}="))) =>
            {
                return Risk::Critical;
            }
            Some(arg) if arg.starts_with('-') => continue,
            Some(arg) => break arg.to_ascii_lowercase(),
        }
    };
    let tail: Vec<&String> = rest.collect();
    if tail
        .iter()
        .any(|a| *a == "<expr>" || a.starts_with("--output") || *a == "--ext-diff")
    {
        return Risk::Critical;
    }
    let forced = tail
        .iter()
        .any(|a| matches!(a.as_str(), "-f" | "--force" | "--" | "." | "-B" | "--hard"));
    match sub.as_str() {
        "status" | "log" | "diff" | "show" => Risk::Low,
        "add" | "commit" | "merge" if !forced => Risk::High,
        "checkout" if !forced && tail.len() == 1 => Risk::High,
        _ => Risk::Critical,
    }
}

fn one(name: &str, args: &[String]) -> Risk {
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    if name == "git" {
        return git(args);
    }
    if LOW.contains(&name) {
        Risk::Low
    } else if HIGH.contains(&name) {
        Risk::High
    } else {
        Risk::Critical
    }
}

/// What the PowerShell parser said, judged.
fn judge(answer: &Value) -> Verdict {
    let count = |key: &str| answer[key].as_u64().unwrap_or(u64::MAX);
    let commands: Vec<(Option<String>, String, Vec<String>)> = answer["commands"]
        .as_array()
        .map(|list| {
            list.iter()
                .map(|c| {
                    let args = c["args"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .map(|v| v.as_str().unwrap_or("<expr>").to_owned())
                                .collect()
                        })
                        .unwrap_or_default();
                    (
                        c["name"].as_str().map(str::to_owned),
                        c["op"].as_str().unwrap_or("").to_owned(),
                        args,
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let shown: Vec<String> = commands
        .iter()
        .map(|(name, _, args)| {
            let mut line = name.clone().unwrap_or_else(|| "<computed>".to_owned());
            for arg in args {
                line.push(' ');
                line.push_str(arg);
            }
            line
        })
        .collect();
    if count("errors") != 0 {
        return critical("parse_failed", shown);
    }
    if count("blocks") != 0 || count("subexpressions") != 0 {
        return critical("script_block", shown);
    }
    if count("members") != 0 {
        return critical("dotnet_call", shown);
    }
    if count("redirections") != 0 {
        return critical("redirection", shown);
    }
    if commands.is_empty() {
        return Verdict {
            risk: Risk::High,
            commands: shown,
            reason: Some("no_command"),
        };
    }
    let mut worst = Risk::Low;
    for (name, op, args) in &commands {
        let risk = match name {
            None => return critical("computed_name", shown),
            Some(_) if !op.is_empty() && op != "Unknown" => {
                return critical("call_operator", shown);
            }
            Some(name) => one(name, args),
        };
        if rank(risk) > rank(worst) {
            worst = risk;
        }
    }
    Verdict {
        reason: (worst == Risk::Critical).then_some("not_on_the_lists"),
        risk: worst,
        commands: shown,
    }
}

/// `cmd`: a careful split; any operator, escape or variable is `critical`.
fn cmd_line(command: &str) -> Verdict {
    let shown = vec![command.chars().take(300).collect::<String>()];
    if command.chars().any(|c| {
        matches!(
            c,
            '&' | '|' | '<' | '>' | '^' | '%' | '(' | ')' | '"' | '\n' | '\r' | '!'
        )
    }) {
        return critical("cmd_operator", shown);
    }
    let words: Vec<String> = command.split_whitespace().map(str::to_owned).collect();
    let Some((first, rest)) = words.split_first() else {
        return critical("parse_failed", shown);
    };
    let name = first.to_ascii_lowercase();
    let risk = match name.as_str() {
        "dir" | "type" | "cd" | "where" | "findstr" | "echo" => Risk::Low,
        "mkdir" | "md" | "copy" | "move" | "ren" | "rename" => Risk::High,
        "git" | "git.exe" => git(rest),
        _ => Risk::Critical,
    };
    Verdict {
        reason: (risk == Risk::Critical).then_some("not_on_the_lists"),
        risk,
        commands: shown,
    }
}

/// The risk of `command` in its shell. Never lower than the parser can vouch for.
pub async fn classify(command: &str, cmd: bool) -> Verdict {
    if command.trim().is_empty() || command.len() > COMMAND_MOST {
        return critical("parse_failed", Vec::new());
    }
    if cmd {
        return cmd_line(command);
    }
    let script: Vec<u8> = HELPER.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(script);
    let mut helper = tokio::process::Command::new(system(r"WindowsPowerShell\v1.0\powershell.exe"));
    helper
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-EncodedCommand",
            &encoded,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    helper.creation_flags(0x0800_0000);
    let run = async {
        let mut child = helper.spawn().ok()?;
        let mut stdin = child.stdin.take()?;
        stdin.write_all(command.as_bytes()).await.ok()?;
        drop(stdin);
        let mut out = Vec::new();
        child
            .stdout
            .take()?
            .take(ANSWER_MOST as u64)
            .read_to_end(&mut out)
            .await
            .ok()?;
        let _ = child.wait().await;
        serde_json::from_slice::<Value>(&out).ok()
    };
    match tokio::time::timeout(PARSE_TIMEOUT, run).await {
        Ok(Some(answer)) => judge(&answer),
        Ok(None) => critical("parse_failed", Vec::new()),
        Err(_) => critical("parse_timeout", Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn of(commands: Value) -> Risk {
        judge(&json!({ "errors": 0, "redirections": 0, "blocks": 0, "subexpressions": 0, "members": 0, "commands": commands })).risk
    }

    #[test]
    fn reads_are_low_and_the_worst_part_wins() {
        assert_eq!(
            of(json!([{ "name": "Get-ChildItem", "op": "Unknown", "args": ["-Force"] }])),
            Risk::Low
        );
        assert_eq!(
            of(json!([{ "name": "git", "op": "Unknown", "args": ["status", "--short"] }])),
            Risk::Low
        );
        assert_eq!(
            of(
                json!([{ "name": "Get-Item", "op": "Unknown", "args": ["a"] }, { "name": "Remove-Item", "op": "Unknown", "args": ["a"] }])
            ),
            Risk::Critical
        );
        assert_eq!(
            of(json!([{ "name": "Set-Content", "op": "Unknown", "args": ["a", "b"] }])),
            Risk::High
        );
    }

    #[test]
    fn what_cannot_be_vouched_for_is_critical() {
        assert_eq!(
            of(json!([{ "name": null, "op": "Ampersand", "args": [] }])),
            Risk::Critical
        );
        assert_eq!(
            of(json!([{ "name": "git", "op": "Unknown", "args": ["-c", "x=y", "status"] }])),
            Risk::Critical
        );
        assert_eq!(
            of(json!([{ "name": "git", "op": "Unknown", "args": ["reset", "--hard"] }])),
            Risk::Critical
        );
        assert_eq!(
            of(json!([{ "name": "iex", "op": "Unknown", "args": ["x"] }])),
            Risk::Critical
        );
        assert_eq!(cmd_line("dir & del x").risk, Risk::Critical);
        assert_eq!(cmd_line("dir /b").risk, Risk::Low);
        assert_eq!(judge(&json!({ "errors": 1 })).risk, Risk::Critical);
    }
}
