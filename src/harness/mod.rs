//! One adapter per harness. Each runs the reviewer headless and read-only, optionally
//! resuming its earlier session, and returns the final reply text.

mod claude;
mod codex;
mod pi;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

use crate::caller::Harness;

pub struct RunRequest<'a> {
    pub prompt: &'a str,
    pub cwd: &'a Path,
    pub model: Option<&'a str>,
    /// Reasoning effort level (e.g. "xhigh"), if configured.
    pub effort: Option<&'a str>,
    /// Reviewer session to continue, if any.
    pub resume: Option<&'a str>,
    /// Where logs for this run go.
    pub run_dir: PathBuf,
    pub timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct RunResult {
    pub text: String,
    pub session_id: Option<String>,
    pub model: Option<String>,
}

pub fn run(h: Harness, req: &RunRequest) -> Result<RunResult> {
    std::fs::create_dir_all(&req.run_dir)?;
    std::fs::write(req.run_dir.join("prompt.md"), req.prompt)?;
    let res = match h {
        Harness::Claude => claude::run(req),
        Harness::Codex => codex::run(req),
        Harness::Pi => pi::run(req),
    }
    .with_context(|| {
        format!(
            "{} reviewer failed (logs: {})",
            h.name(),
            req.run_dir.display()
        )
    })?;
    if res.text.trim().is_empty() {
        bail!(
            "{} returned an empty reply (logs: {})",
            h.name(),
            req.run_dir.display()
        );
    }
    std::fs::write(req.run_dir.join("reply.md"), &res.text)?;
    Ok(res)
}

/// Env vars a harness sets for its own children. The reviewer must not inherit them, or
/// it will think it's nested inside the caller (and e.g. herdr hooks would repaint the
/// caller's pane).
const SCRUB_EXACT: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_HOST_SHORT_TEMP_DIRS",
    "CLAUDE_CODE_SSE_PORT",
    "ENABLE_IDE_INTEGRATION",
    "CLAUDE_PID",
    "CLAUDE_JOB_DIR",
    "CLAUDE_EFFORT",
    "CODEX_THREAD_ID",
    "CODEX_SESSION_ID",
    "CODEX_TOOL_CALL_ID",
    "CODEX_CI",
    "CODEX_SANDBOX",
    "CODEX_SANDBOX_NETWORK_DISABLED",
    "CROSSCHECK_CALLER",
];
const SCRUB_PREFIX: &[&str] = &["HERDR_"];

pub(crate) struct Output {
    pub stdout: String,
}

/// Run a command with stdin, logging stdout/stderr to the run dir, killing it on timeout.
pub(crate) fn exec(mut cmd: Command, stdin: Option<&str>, req: &RunRequest) -> Result<Output> {
    for (k, _) in std::env::vars_os() {
        let k = k.to_string_lossy();
        if SCRUB_EXACT.contains(&k.as_ref()) || SCRUB_PREFIX.iter().any(|p| k.starts_with(p)) {
            cmd.env_remove(k.as_ref());
        }
    }
    cmd.env("CROSSCHECK_REVIEWER", "1");
    let out_path = req.run_dir.join("stdout.log");
    let err_path = req.run_dir.join("stderr.log");
    cmd.current_dir(req.cwd)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(std::fs::File::create(&out_path)?)
        .stderr(std::fs::File::create(&err_path)?);
    std::fs::write(req.run_dir.join("command.txt"), format!("{cmd:?}"))?;

    let program = cmd.get_program().to_string_lossy().to_string();
    let mut child = cmd
        .spawn()
        .with_context(|| format!("couldn't start '{program}' — is it installed and on PATH?"))?;
    if let Some(input) = stdin {
        let mut pipe = child.stdin.take().context("stdin pipe")?;
        pipe.write_all(input.as_bytes())?;
    }
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > req.timeout {
            let _ = child.kill();
            let _ = child.wait();
            bail!("timed out after {}s", req.timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let stdout = std::fs::read_to_string(&out_path).unwrap_or_default();
    let stderr = std::fs::read_to_string(&err_path).unwrap_or_default();
    if !status.success() {
        let tail: String = last_lines(&stderr, 8);
        bail!("'{program}' exited with {status}: {tail}");
    }
    Ok(Output { stdout })
}

fn last_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}
