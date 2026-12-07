use std::process::Command;

use anyhow::Result;
use serde_json::Value;

use super::{exec, RunRequest, RunResult};

/// `codex exec` in the read-only sandbox, prompt on stdin, JSON events on stdout.
pub fn run(req: &RunRequest) -> Result<RunResult> {
    let last = req.run_dir.join("last.txt");
    let mut cmd = Command::new("codex");
    cmd.arg("exec");
    if let Some(id) = req.resume {
        cmd.args(["resume", id]);
    } else {
        cmd.args(["--sandbox", "read-only"]).arg("-C").arg(req.cwd);
    }
    // `resume` has no --sandbox flag; the config override works for both.
    cmd.args([
        "-c",
        "sandbox_mode=\"read-only\"",
        "--skip-git-repo-check",
        "--json",
        "-o",
    ])
    .arg(&last);
    if let Some(m) = req.model {
        cmd.args(["-m", m]);
    }
    if let Some(e) = req.effort {
        cmd.arg("-c").arg(format!("model_reasoning_effort=\"{e}\""));
    }
    cmd.arg("-");
    let out = exec(cmd, Some(req.prompt), req)?;

    let mut session_id = req.resume.map(str::to_string);
    let mut fallback_text = String::new();
    for line in out.stdout.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v["type"].as_str() {
            Some("thread.started") => {
                if let Some(id) = v["thread_id"].as_str() {
                    session_id = Some(id.to_string());
                }
            }
            Some("item.completed") if v["item"]["type"] == "agent_message" => {
                if let Some(t) = v["item"]["text"].as_str() {
                    fallback_text = t.to_string();
                }
            }
            _ => {}
        }
    }
    let text = std::fs::read_to_string(&last)
        .ok()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(fallback_text);
    Ok(RunResult {
        text,
        session_id,
        model: req.model.map(str::to_string),
    })
}
