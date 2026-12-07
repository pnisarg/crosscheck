use std::process::Command;

use anyhow::Result;

use super::{exec, RunRequest, RunResult};

/// `pi -p` with only read-only tools and no MCP. Pi has no sandbox, so bash is off;
/// prompts include the diff. Sessions live in crosscheck's own dir so `--session-id`
/// can resume them.
pub fn run(req: &RunRequest) -> Result<RunResult> {
    let session_id = req
        .resume
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let session_dir = req
        .run_dir
        .parent()
        .and_then(|p| p.parent())
        .map(|d| d.join("pi-sessions"))
        .unwrap_or_else(|| req.run_dir.join("pi-sessions"));
    std::fs::create_dir_all(&session_dir)?;

    let mut cmd = Command::new("pi");
    cmd.args([
        "-p",
        "--tools",
        "read,grep,find,ls",
        "--no-mcp",
        "--no-skills",
    ])
    .arg("--session-dir")
    .arg(&session_dir)
    .args(["--session-id", &session_id]);
    if let Some(m) = req.model {
        cmd.args(["--model", m]);
    }
    if let Some(e) = req.effort {
        cmd.args(["--thinking", e]);
    }
    // The prompt can be large; attach it as a file instead of an argument.
    let prompt_file = req.run_dir.join("prompt.md");
    cmd.arg(format!("@{}", prompt_file.display()))
        .arg("Follow the instructions in the attached file.");
    let out = exec(cmd, None, req)?;
    Ok(RunResult {
        text: out.stdout.trim().to_string(),
        session_id: Some(session_id),
        model: req.model.map(str::to_string),
    })
}
