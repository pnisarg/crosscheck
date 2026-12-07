//! review: second opinion on your own branch. Running it again after new commits
//! rechecks the open findings and reviews only what changed.

use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::caller::{detect, select_reviewer, Caller, Harness};
use crate::findings::{self, CiteAt};
use crate::git;
use crate::harness::{self, RunRequest, RunResult};
use crate::prompts::{self, Ctx, ReviewSpec};
use crate::store::{now, Finding, Thread};
use crate::{ensure_not_nested, intent, App, Target};

pub struct ReviewArgs {
    pub base: Option<String>,
    pub brutal: bool,
    pub fresh: bool,
}

pub fn review(app: &App, t: &Target, a: &ReviewArgs) -> Result<String> {
    let caller = detect(&t.cwd, t.mcp_client.as_deref());
    ensure_not_nested(&caller)?;
    let root = git::repo_root(&t.cwd).context("not inside a git repository")?;
    let head = git::head(&root)?;
    let branch = git::branch(&root).unwrap_or_else(|| format!("detached@{}", git::short(&head)));
    let head_label = match git::dirty_fingerprint(&root) {
        Some(fp) => format!("{head}+{fp}"),
        None => head.clone(),
    };
    let repo_key = git::origin_slug(&root).unwrap_or_else(|| root.to_string_lossy().to_string());

    let existing = if a.fresh {
        None
    } else {
        app.store.latest_for_target("review", &repo_key, &branch)?
    };
    match existing {
        Some(th) => recheck(app, t, a, &caller, th, &root, &head_label),
        None => first(
            app,
            t,
            a,
            &caller,
            &root,
            &repo_key,
            &branch,
            &head,
            &head_label,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn first(
    app: &App,
    t: &Target,
    a: &ReviewArgs,
    caller: &Caller,
    root: &Path,
    repo_key: &str,
    branch: &str,
    head: &str,
    head_label: &str,
) -> Result<String> {
    let base_ref = match &a.base {
        Some(b) => b.clone(),
        None => git::default_base(root)?,
    };
    let base = git::merge_base(root, &base_ref, "HEAD")?;
    let full = git::diff_to_worktree(root, &base)?;
    if full.trim().is_empty() {
        bail!("no changes on {branch} compared to {base_ref}");
    }
    let changed = git::diff_stat_lines(&full);
    let (diff, truncated) = git::truncate(&full, app.cfg.limits.max_diff_bytes);
    let sel = select_reviewer(&app.cfg, caller, t.with, t.model.clone())?;
    let intent = intent::user_words(caller, &t.cwd);
    let caller_label = caller.label();
    let cwd = root.to_string_lossy().to_string();
    let ctx = Ctx {
        caller: &caller_label,
        cwd: &cwd,
        git: Some(format!("branch {branch}")),
        intent: intent.as_deref(),
    };
    let spec = ReviewSpec {
        brutal: a.brutal,
        small: false,
        changed_lines: changed,
    };
    let dirty = head_label.contains('+');
    let range = format!(
        "{base_ref} (merge-base {}) → {branch} @ {}{}",
        git::short(&base),
        git::short(head),
        if dirty { " + uncommitted changes" } else { "" }
    );
    let prompt = prompts::review(&ctx, &spec, &range, &diff, truncated);

    let ts = now();
    let mut th = Thread {
        id: app.store.new_thread_id("rv")?,
        kind: "review".into(),
        created_at: ts.clone(),
        updated_at: ts,
        cwd: cwd.clone(),
        repo: Some(repo_key.to_string()),
        target: Some(branch.to_string()),
        caller: caller_label.clone(),
        caller_session: caller.session_id.clone(),
        reviewer: sel.harness.name().into(),
        reviewer_model: sel.model.clone(),
        reviewer_session: None,
        rounds: 0,
        status: "open".into(),
    };
    app.store.insert_thread(&th)?;
    let res = run_reviewer(app, &th, sel.harness, &prompt, None, 1)?;
    app.store.add_message(&th.id, 1, "reviewer", &res.text)?;
    let mode = if a.brutal { "brutal" } else { "default" };
    let header = format!(
        "{} · {} · {branch} vs {base_ref} @ {}{} · {mode}",
        reviewer_label(&th, &res),
        th.id,
        git::short(head),
        if dirty { "+dirty" } else { "" }
    );

    let reply = match findings::parse_reply(&res.text) {
        Ok(r) => r,
        Err(err) => {
            finish(app, &mut th, &res, 1)?;
            return Ok(format!(
                "{header}\n⚠ couldn't parse findings ({err}); raw reply:\n\n{}",
                res.text.trim()
            ));
        }
    };
    let mut fs = findings::build(
        reply.findings,
        &CiteAt::Worktree(root),
        Some(head_label),
        false,
    );
    app.store.add_findings(&th.id, &mut fs)?;
    app.store
        .add_run(&th.id, Some(&base), Some(head_label), mode, &reply.summary)?;
    finish(app, &mut th, &res, 1)?;

    let refs: Vec<&Finding> = fs.iter().collect();
    let mut out = vec![header];
    if let Some(w) = sel.warning {
        out.push(format!("⚠ {w}"));
    }
    if !reply.summary.trim().is_empty() {
        out.push(reply.summary.trim().to_string());
    }
    out.push(findings::counts(&refs));
    out.extend(findings::digest(&refs));
    out.push(format!(
        "Details: crosscheck show {} · run review again after fixes to recheck",
        th.id
    ));
    Ok(out.join("\n"))
}

fn recheck(
    app: &App,
    t: &Target,
    a: &ReviewArgs,
    caller: &Caller,
    mut th: Thread,
    root: &Path,
    head_label: &str,
) -> Result<String> {
    let last = app
        .store
        .last_run(&th.id)?
        .context("previous review has no recorded run; use --fresh")?;
    let prev_label = last.head.clone().unwrap_or_default();
    let all = app.store.findings(&th.id)?;
    let still: Vec<&Finding> = all
        .iter()
        .filter(|f| !findings::is_closed(&f.status))
        .collect();
    let retry = still.iter().any(|f| f.status == "needs_recheck");
    if prev_label == head_label && !retry {
        let mut out = vec![format!(
            "{} · no changes since the last review at {}",
            th.id,
            short_label(&prev_label)
        )];
        out.push(findings::counts(&still).replace("finding", "unresolved finding"));
        out.extend(findings::digest(&still));
        out.push("Use --fresh for a brand-new review.".into());
        return Ok(out.join("\n"));
    }
    let prev_sha = prev_label.split('+').next().unwrap_or_default().to_string();
    let (full, note) =
        if git::git(root, &["cat-file", "-e", &format!("{prev_sha}^{{commit}}")]).is_ok() {
            (git::diff_to_worktree(root, &prev_sha)?, String::new())
        } else {
            let base = last
                .base
                .clone()
                .context("previous base unknown; use --fresh")?;
            (
                git::diff_to_worktree(root, &base)?,
                " (previous commit is gone; showing the full branch diff)".to_string(),
            )
        };
    let (diff, truncated) = git::truncate(&full, app.cfg.limits.max_diff_bytes);
    let brutal = a.brutal || last.mode == "brutal";
    let mode = if brutal { "brutal" } else { "default" };
    let spec = ReviewSpec {
        brutal,
        small: false,
        changed_lines: git::diff_stat_lines(&full),
    };

    // Same reviewer as before unless overridden; resume its session when possible.
    let (reviewer, resume) = if t.with.is_some() || t.model.is_some() {
        let sel = select_reviewer(&app.cfg, caller, t.with, t.model.clone())?;
        th.reviewer = sel.harness.name().into();
        th.reviewer_model = sel.model;
        th.reviewer_session = None;
        (sel.harness, None)
    } else {
        (Harness::parse(&th.reviewer)?, th.reviewer_session.clone())
    };
    let intent = intent::user_words(caller, &t.cwd);
    let caller_label = caller.label();
    let ctx = Ctx {
        caller: &caller_label,
        cwd: &th.cwd,
        git: crate::git_context(root),
        intent: intent.as_deref(),
    };
    let range = format!(
        "{} → {}{note}",
        short_label(&prev_label),
        short_label(head_label)
    );
    let open_text = findings::format_open_for_prompt(&all);
    let prompt = prompts::recheck(&ctx, &spec, &range, &open_text, &diff, truncated);
    let round = th.rounds + 1;
    let res = run_reviewer(app, &th, reviewer, &prompt, resume.as_deref(), round)?;
    app.store
        .add_message(&th.id, round, "reviewer", &res.text)?;
    let header = format!(
        "{} · recheck {} · {range}",
        reviewer_label(&th, &res),
        th.id
    );

    let reply = match findings::parse_reply(&res.text) {
        Ok(r) => r,
        Err(err) => {
            finish(app, &mut th, &res, round)?;
            return Ok(format!(
                "{header}\n⚠ couldn't parse the recheck ({err}); raw reply:\n\n{}",
                res.text.trim()
            ));
        }
    };
    let new = apply_recheck(
        app,
        &th.id,
        &all,
        &reply,
        &CiteAt::Worktree(root),
        head_label,
        false,
    )?;
    app.store.add_run(
        &th.id,
        Some(&prev_sha),
        Some(head_label),
        mode,
        &reply.summary,
    )?;
    finish(app, &mut th, &res, round)?;
    let mut out = recheck_digest(&header, &reply.summary, &app.store.findings(&th.id)?, &new);
    out.push(format!("Details: crosscheck show {}", th.id));
    Ok(out.join("\n"))
}

/// Apply status updates and add new findings. Open findings the reviewer didn't address
/// become needs_recheck: silence isn't evidence of a fix.
pub fn apply_recheck(
    app: &App,
    thread: &str,
    before: &[Finding],
    reply: &findings::ReviewReply,
    at: &CiteAt,
    head_label: &str,
    small: bool,
) -> Result<Vec<u32>> {
    let mut touched = Vec::new();
    for u in &reply.updates {
        let (Some(num), Some(status)) = (
            findings::parse_finding_id(&u.id),
            findings::normalize_status(&u.status),
        ) else {
            continue;
        };
        if app
            .store
            .update_finding_status(thread, num, status, u.note.trim(), Some(head_label))?
        {
            touched.push(num);
        }
    }
    for f in before
        .iter()
        .filter(|f| !findings::is_closed(&f.status) && !touched.contains(&f.num))
    {
        app.store.update_finding_status(
            thread,
            f.num,
            "needs_recheck",
            "reviewer didn't address it in the recheck",
            None,
        )?;
    }
    let mut new = findings::build(
        reply.new_findings.iter().map(clone_raw).collect(),
        at,
        Some(head_label),
        small,
    );
    app.store.add_findings(thread, &mut new)?;
    Ok(new.iter().map(|f| f.num).collect())
}

fn clone_raw(r: &findings::RawFinding) -> findings::RawFinding {
    findings::RawFinding {
        severity: r.severity.clone(),
        title: r.title.clone(),
        file: r.file.clone(),
        line: r.line,
        failure: r.failure.clone(),
        evidence: r.evidence.clone(),
        fix: r.fix.clone(),
    }
}

pub fn recheck_digest(header: &str, summary: &str, all: &[Finding], new: &[u32]) -> Vec<String> {
    let count = |s: &str| {
        all.iter()
            .filter(|f| f.status == s && !new.contains(&f.num))
            .count()
    };
    let mut parts = Vec::new();
    for (status, label) in [
        ("resolved", "resolved"),
        ("withdrawn", "withdrawn"),
        ("open", "open"),
        ("needs_recheck", "needs recheck"),
        ("needs_judgment", "needs your judgment"),
    ] {
        let n = count(status);
        if n > 0 {
            parts.push(format!("{n} {label}"));
        }
    }
    if !new.is_empty() {
        parts.push(format!("{} new", new.len()));
    }
    let mut out = vec![header.to_string()];
    if !summary.trim().is_empty() {
        out.push(summary.trim().to_string());
    }
    out.push(if parts.is_empty() {
        "nothing to report".into()
    } else {
        parts.join(" · ")
    });
    let mut pending: Vec<&Finding> = all
        .iter()
        .filter(|f| !findings::is_closed(&f.status))
        .collect();
    pending.sort_by_key(|f| (findings::severity_rank(&f.severity), f.num));
    for f in pending {
        let tag = if new.contains(&f.num) {
            "new".to_string()
        } else {
            f.status.replace('_', " ")
        };
        let mut line = format!(
            "- F{} {tag} [{}] {}{}",
            f.num,
            f.severity,
            f.title,
            findings::location(f)
        );
        if matches!(f.status.as_str(), "needs_judgment" | "needs_recheck") {
            if let Some(n) = f.status_note.as_deref().filter(|n| !n.is_empty()) {
                line.push_str(&format!(" — {n}"));
            }
        }
        out.push(line);
    }
    out
}

pub fn run_reviewer(
    app: &App,
    th: &Thread,
    h: Harness,
    prompt: &str,
    resume: Option<&str>,
    round: u32,
) -> Result<RunResult> {
    let req = RunRequest {
        prompt,
        cwd: Path::new(&th.cwd),
        model: th.reviewer_model.as_deref(),
        effort: app.cfg.default_effort(h),
        resume,
        run_dir: app.run_dir(&th.id, &format!("r{round}")),
        timeout: app.timeout(),
    };
    match harness::run(h, &req) {
        Ok(r) => Ok(r),
        Err(err) if resume.is_some() => {
            eprintln!(
                "crosscheck: couldn't resume {} session ({err:#}); running fresh",
                h.name()
            );
            harness::run(
                h,
                &RunRequest {
                    resume: None,
                    run_dir: app.run_dir(&th.id, &format!("r{round}-fresh")),
                    ..req
                },
            )
        }
        Err(err) => Err(err),
    }
}

pub fn finish(app: &App, th: &mut Thread, res: &RunResult, round: u32) -> Result<()> {
    th.rounds = round;
    if res.session_id.is_some() {
        th.reviewer_session = res.session_id.clone();
    }
    if th.reviewer_model.is_none() {
        th.reviewer_model = res.model.clone();
    }
    app.store.update_thread(th)
}

pub fn reviewer_label(th: &Thread, res: &RunResult) -> String {
    match th.reviewer_model.as_deref().or(res.model.as_deref()) {
        Some(m) => format!("{} ({m})", th.reviewer),
        None => th.reviewer.clone(),
    }
}

pub fn short_label(label: &str) -> String {
    match label.split_once('+') {
        Some((sha, _)) => format!("{}+dirty", git::short(sha)),
        None => git::short(label).to_string(),
    }
}
