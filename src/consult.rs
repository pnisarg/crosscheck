//! consult: a coworker-style second opinion, continued across rounds in one thread.

use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::caller::{detect, select_reviewer, Harness};
use crate::harness::{self, RunRequest};
use crate::prompts::{self, Ctx};
use crate::store::{now, Thread};
use crate::{ensure_not_nested, git_context, intent, App, Target};

pub struct Outcome {
    pub thread_id: String,
    pub text: String,
    /// False when the round limit stopped us before calling the reviewer.
    pub can_continue: bool,
}

pub fn consult(app: &App, t: &Target, brief: &str, thread: Option<&str>) -> Result<Outcome> {
    if brief.trim().is_empty() {
        bail!("nothing to consult about: the brief is empty");
    }
    let caller = detect(&t.cwd, t.mcp_client.as_deref());
    ensure_not_nested(&caller)?;
    let max = app.cfg.limits.max_rounds;

    let (mut th, warning, prompt, round) = match thread {
        Some(id) => {
            let th = app
                .store
                .thread(id)?
                .with_context(|| format!("no thread '{id}'"))?;
            if th.kind != "consult" {
                bail!("{} is a {} thread, not a consult", th.id, th.kind);
            }
            if let Some(h) = t.with {
                if h.name() != th.reviewer {
                    bail!(
                        "thread {} is with {}; start a new thread to switch reviewers",
                        th.id,
                        th.reviewer
                    );
                }
            }
            let round = th.rounds + 1;
            if round > max {
                return Ok(Outcome {
                    thread_id: th.id.clone(),
                    text: format!(
                        "Round limit ({max}) reached for {}. Stop here: summarize what you agree on and any open disagreement for the user.",
                        th.id
                    ),
                    can_continue: false,
                });
            }
            let prompt = prompts::consult_followup(&th.caller, brief);
            (th, None, prompt, round)
        }
        None => {
            let sel = select_reviewer(&app.cfg, &caller, t.with, t.model.clone())?;
            let intent = intent::user_words(&caller, &t.cwd);
            let cwd = t.cwd.to_string_lossy().to_string();
            let caller_label = caller.label();
            let ctx = Ctx {
                caller: &caller_label,
                cwd: &cwd,
                git: git_context(&t.cwd),
                intent: intent.as_deref(),
            };
            let prompt = prompts::consult_first(&ctx, brief);
            let ts = now();
            let th = Thread {
                id: app.store.new_thread_id("cc")?,
                kind: "consult".into(),
                created_at: ts.clone(),
                updated_at: ts,
                cwd,
                repo: crate::git::repo_root(&t.cwd).map(|p| p.to_string_lossy().to_string()),
                target: None,
                caller: caller_label,
                caller_session: caller.session_id.clone(),
                reviewer: sel.harness.name().into(),
                reviewer_model: sel.model.clone(),
                reviewer_session: None,
                rounds: 0,
                status: "open".into(),
            };
            app.store.insert_thread(&th)?;
            app.store.add_message(&th.id, 0, "prompt", &prompt)?;
            (th, sel.warning, prompt, 1)
        }
    };

    app.store.add_message(&th.id, round, "caller", brief)?;
    let reviewer = Harness::parse(&th.reviewer)?;
    let req = RunRequest {
        prompt: &prompt,
        cwd: Path::new(&th.cwd),
        model: th.reviewer_model.as_deref(),
        effort: app.cfg.default_effort(reviewer),
        resume: th.reviewer_session.as_deref(),
        run_dir: app.run_dir(&th.id, &format!("r{round}")),
        timeout: app.timeout(),
    };
    let res = match harness::run(reviewer, &req) {
        Ok(r) => r,
        Err(err) if req.resume.is_some() => {
            // The reviewer's session is gone or broken: start fresh with the thread replayed.
            eprintln!(
                "crosscheck: couldn't resume {} session ({err:#}); replaying the thread",
                th.reviewer
            );
            let replay = replay_prompt(app, &th, round, brief)?;
            harness::run(
                reviewer,
                &RunRequest {
                    prompt: &replay,
                    resume: None,
                    run_dir: app.run_dir(&th.id, &format!("r{round}-replay")),
                    ..req
                },
            )?
        }
        Err(err) => return Err(err),
    };

    app.store
        .add_message(&th.id, round, "reviewer", &res.text)?;
    th.rounds = round;
    if res.session_id.is_some() {
        th.reviewer_session = res.session_id.clone();
    }
    if th.reviewer_model.is_none() {
        th.reviewer_model = res.model.clone();
    }
    th.status = match verdict(&res.text).as_deref() {
        Some("AGREE") => "agreed".into(),
        _ => "open".into(),
    };
    app.store.update_thread(&th)?;

    let label = match &th.reviewer_model {
        Some(m) => format!("{} ({m})", th.reviewer),
        None => th.reviewer.clone(),
    };
    let mut text = format!("{label} · {} · round {round}/{max}\n", th.id);
    if let Some(w) = warning {
        text.push_str(&format!("⚠ {w}\n"));
    }
    text.push('\n');
    text.push_str(res.text.trim());
    Ok(Outcome {
        thread_id: th.id,
        text,
        can_continue: round < max,
    })
}

fn replay_prompt(app: &App, th: &Thread, round: u32, brief: &str) -> Result<String> {
    let msgs = app.store.messages(&th.id)?;
    let first = msgs
        .iter()
        .find(|m| m.role == "prompt")
        .map(|m| m.content.clone())
        .unwrap_or_default();
    let history: Vec<(String, String)> = msgs
        .iter()
        .filter(|m| m.role != "prompt" && m.round < round)
        .map(|m| {
            (
                if m.role == "reviewer" {
                    "you".to_string()
                } else {
                    th.caller.clone()
                },
                m.content.clone(),
            )
        })
        .collect();
    Ok(prompts::consult_replay(&first, &history, brief, &th.caller))
}

/// `VERDICT: AGREE WITH CHANGES` → "AGREE WITH CHANGES".
pub fn verdict(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let l = l.trim().trim_start_matches(['*', '#', ' ']);
        let rest = l
            .strip_prefix("VERDICT:")
            .or_else(|| l.strip_prefix("Verdict:"))?;
        Some(rest.trim().trim_matches('*').trim().to_ascii_uppercase())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_verdicts() {
        assert_eq!(verdict("VERDICT: AGREE\n- ok").as_deref(), Some("AGREE"));
        assert_eq!(
            verdict("**VERDICT: agree with changes**").as_deref(),
            Some("AGREE WITH CHANGES")
        );
        assert_eq!(verdict("no verdict here"), None);
    }
}
