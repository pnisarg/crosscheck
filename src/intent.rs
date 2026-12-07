//! The user's own words from the caller's session, via sessiongrep. The reviewer reads
//! these before the caller's brief so it judges against what the user asked for, not
//! the caller's framing of it.

use std::path::Path;
use std::process::Command;

use crate::caller::Caller;

const MAX_MESSAGES: usize = 6;
const MAX_EACH: usize = 700;

pub fn user_words(caller: &Caller, cwd: &Path) -> Option<String> {
    let provider = caller.harness?.provider();
    let id = match &caller.session_id {
        Some(id) => format!("{provider}:{id}"),
        None => latest_session(provider, cwd)?,
    };
    let out = Command::new("sessiongrep")
        .args(["show", "--raw", &id])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let msgs = parse_user_messages(&String::from_utf8_lossy(&out.stdout));
    if msgs.is_empty() {
        return None;
    }
    let start = msgs.len().saturating_sub(MAX_MESSAGES);
    let picked: Vec<String> = msgs[start..]
        .iter()
        .map(|m| {
            let m = m.trim();
            if m.chars().count() > MAX_EACH {
                format!("{}…", m.chars().take(MAX_EACH).collect::<String>())
            } else {
                m.to_string()
            }
        })
        .map(|m| format!("> {}", m.replace('\n', "\n> ")))
        .collect();
    Some(picked.join("\n\n"))
}

/// Most recent session for this provider in this directory.
fn latest_session(provider: &str, cwd: &Path) -> Option<String> {
    let out = Command::new("sessiongrep")
        .args(["list", "--provider", provider, "--limit", "1", "--path"])
        .arg(cwd)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next()?;
    let toks: Vec<&str> = first.split_whitespace().collect();
    let pos = toks.iter().position(|t| *t == provider)?;
    toks.get(pos + 1).map(|id| format!("{provider}:{id}"))
}

/// sessiongrep transcripts are blocks headed `[<ts>] user` / `[<ts>] assistant`.
fn parse_user_messages(transcript: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    for line in transcript.lines() {
        if line.starts_with('[') && (line.ends_with("] user") || line.ends_with("] assistant")) {
            if let Some(m) = current.take() {
                out.push(m);
            }
            if line.ends_with("] user") {
                current = Some(String::new());
            }
            continue;
        }
        if let Some(m) = current.as_mut() {
            if !m.is_empty() {
                m.push('\n');
            }
            m.push_str(line);
        }
    }
    if let Some(m) = current {
        out.push(m);
    }
    out.into_iter()
        .map(|m| m.trim().to_string())
        .filter(|m| {
            !m.is_empty()
                && m != "Tool loaded."
                && !m.starts_with("<command-")
                && !m.starts_with("<local-command")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_user_blocks() {
        let t = "[2026-11-10 21:23:09 UTC] user\nbuild crosscheck\nplease\n\n[2026-11-10 21:23:12 UTC] assistant\nok\n\n[unknown-time] user\nTool loaded.\n\n[2026-11-10 21:24:00 UTC] user\nship it\n";
        assert_eq!(
            parse_user_messages(t),
            vec!["build crosscheck\nplease", "ship it"]
        );
    }
}
