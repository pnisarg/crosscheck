use std::process::Command;

use anyhow::{bail, Result};
use serde_json::Value;

use super::{exec, RunRequest, RunResult};

/// Read-only tools only. Anything not listed is denied (`--permission-mode dontAsk`).
const ALLOWED: &[&str] = &[
    "Read",
    "Grep",
    "Glob",
    "Bash(git log:*)",
    "Bash(git diff:*)",
    "Bash(git show:*)",
    "Bash(git blame:*)",
    "Bash(git status:*)",
    "Bash(git ls-files:*)",
    "Bash(git rev-parse:*)",
    "Bash(git merge-base:*)",
    "Bash(rg:*)",
    "Bash(ls:*)",
    "Bash(wc:*)",
];

/// `claude -p` with JSON output, no MCP servers, read-only tools, prompt on stdin.
pub fn run(req: &RunRequest) -> Result<RunResult> {
    let mut cmd = Command::new("claude");
    cmd.args([
        "-p",
        "--output-format",
        "json",
        "--strict-mcp-config",
        "--permission-mode",
        "dontAsk",
        "--tools",
        "Read,Grep,Glob,Bash",
        "--allowedTools",
    ]);
    cmd.args(ALLOWED);
    if let Some(m) = req.model {
        cmd.args(["--model", m]);
    }
    if let Some(e) = req.effort {
        cmd.args(["--effort", e]);
    }
    if let Some(id) = req.resume {
        cmd.args(["--resume", id]);
    }
    let out = exec(cmd, Some(req.prompt), req)?;

    let v: Value = serde_json::from_str(out.stdout.trim())
        .or_else(|_| {
            // Some versions print a JSON array of events; the result is the last one.
            serde_json::from_str::<Vec<Value>>(out.stdout.trim())
                .map(|events| events.into_iter().last().unwrap_or(Value::Null))
        })
        .unwrap_or(Value::Null);
    if v["is_error"].as_bool() == Some(true) {
        bail!(
            "claude reported an error: {}",
            v["result"].as_str().unwrap_or("unknown")
        );
    }
    let text = v["result"].as_str().unwrap_or_default().to_string();
    let session_id = v["session_id"].as_str().map(str::to_string);
    let model = v["modelUsage"]
        .as_object()
        .and_then(|m| m.keys().next().cloned())
        .or_else(|| req.model.map(str::to_string));
    Ok(RunResult {
        text,
        session_id,
        model,
    })
}
