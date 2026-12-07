//! pr: review a teammate's pull request. Draft by default; `post` publishes it.
//! Running it again after they push rechecks and says whether to stamp.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::caller::{detect, select_reviewer, Harness};
use crate::config::home;
use crate::findings::{self, CiteAt};
use crate::git;
use crate::prompts::{self, PrInfo, ReviewSpec};
use crate::review::{apply_recheck, finish, recheck_digest, reviewer_label, run_reviewer};
use crate::store::{now, Finding, Thread};
use crate::{ensure_not_nested, App, Target};

pub struct PrArgs {
    pub pr: String,
    pub post: bool,
    pub stamp: bool,
    pub fresh: bool,
    pub brutal: bool,
}

struct Pr {
    slug: String,
    number: u64,
    url: String,
    title: String,
    author: String,
    body: String,
    base: String,
    head_sha: String,
    additions: u64,
    deletions: u64,
    state: String,
}

pub fn pr(app: &App, t: &Target, a: &PrArgs) -> Result<String> {
    let caller = detect(&t.cwd, t.mcp_client.as_deref());
    ensure_not_nested(&caller)?;
    let (slug, number) = parse_pr_ref(&a.pr, &t.cwd)?;
    let pr = fetch_pr(&slug, number)?;
    let full_diff = gh(&["pr", "diff", &number.to_string(), "-R", &slug])?;
    let checkout = local_checkout(&slug, &t.cwd).filter(|dir| {
        git::git(
            dir,
            &["fetch", "--quiet", "origin", &format!("pull/{number}/head")],
        )
        .is_ok()
    });
    let cite_at = match &checkout {
        Some(dir) => CiteAt::Commit(dir, &pr.head_sha),
        None => CiteAt::Unavailable,
    };
    let small = pr.additions + pr.deletions < app.cfg.limits.small_change_lines;
    let target = format!("#{number}");
    let existing = if a.fresh {
        None
    } else {
        app.store.latest_for_target("pr", &slug, &target)?
    };
    let header_base = format!(
        "PR #{number} · {} · @{} · +{}/−{}",
        pr.title, pr.author, pr.additions, pr.deletions
    );

    let (th, mut out) = match existing {
        Some(mut th) => {
            let last = app
                .store
                .last_run(&th.id)?
                .context("previous review has no run; use --fresh")?;
            let all = app.store.findings(&th.id)?;
            let retry = all.iter().any(|f| f.status == "needs_recheck");
            if last.head.as_deref() == Some(pr.head_sha.as_str()) && !retry {
                // Nothing new: answer from the ledger without calling the reviewer.
                let pending: Vec<&Finding> = all
                    .iter()
                    .filter(|f| !findings::is_closed(&f.status))
                    .collect();
                let mut out = vec![format!(
                    "{header_base} · no new commits since the last review"
                )];
                out.push(findings::counts(&pending).replace("finding", "unresolved finding"));
                out.extend(findings::digest(&pending));
                (th, out)
            } else {
                let prev = last.head.clone().unwrap_or_default();
                let (diff_full, range) = match &checkout {
                    Some(dir)
                        if git::git(dir, &["cat-file", "-e", &format!("{prev}^{{commit}}")])
                            .is_ok() =>
                    {
                        (
                            git::git(dir, &["diff", "--no-color", &prev, &pr.head_sha])?,
                            format!("{} → {}", git::short(&prev), git::short(&pr.head_sha)),
                        )
                    }
                    _ => (
                        full_diff.clone(),
                        "full PR diff; previous head not available locally".to_string(),
                    ),
                };
                let (diff, truncated) = git::truncate(&diff_full, app.cfg.limits.max_diff_bytes);
                let spec = ReviewSpec {
                    brutal: a.brutal || last.mode == "brutal",
                    small,
                    changed_lines: git::diff_stat_lines(&diff_full),
                };
                let info = pr_info(&pr, checkout.as_deref());
                let prompt = prompts::pr_recheck(
                    &info,
                    &spec,
                    &findings::format_open_for_prompt(&all),
                    &range,
                    &diff,
                    truncated,
                );
                let (reviewer, resume) = reviewer_for(app, &caller, t, &mut th)?;
                let round = th.rounds + 1;
                let res = run_reviewer(app, &th, reviewer, &prompt, resume.as_deref(), round)?;
                app.store
                    .add_message(&th.id, round, "reviewer", &res.text)?;
                let reply = findings::parse_reply(&res.text).with_context(|| {
                    format!(
                        "couldn't parse the recheck; raw reply in {}",
                        app.run_dir(&th.id, &format!("r{round}")).display()
                    )
                })?;
                let new = apply_recheck(app, &th.id, &all, &reply, &cite_at, &pr.head_sha, small)?;
                let mode = if spec.brutal { "brutal" } else { "default" };
                app.store.add_run(
                    &th.id,
                    Some(&prev),
                    Some(&pr.head_sha),
                    mode,
                    &reply.summary,
                )?;
                finish(app, &mut th, &res, round)?;
                let header = format!(
                    "{header_base} · recheck by {} · {range}",
                    reviewer_label(&th, &res)
                );
                let lines =
                    recheck_digest(&header, &reply.summary, &app.store.findings(&th.id)?, &new);
                (th, lines)
            }
        }
        None => {
            let sel = select_reviewer(&app.cfg, &caller, t.with, t.model.clone())?;
            let (diff, truncated) = git::truncate(&full_diff, app.cfg.limits.max_diff_bytes);
            let spec = ReviewSpec {
                brutal: a.brutal,
                small,
                changed_lines: pr.additions + pr.deletions,
            };
            let info = pr_info(&pr, checkout.as_deref());
            let prompt = prompts::pr_review(&info, &spec, &diff, truncated);
            let ts = now();
            let mut th = Thread {
                id: app.store.new_thread_id("pr")?,
                kind: "pr".into(),
                created_at: ts.clone(),
                updated_at: ts,
                cwd: checkout
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| t.cwd.to_string_lossy().to_string()),
                repo: Some(slug.clone()),
                target: Some(target.clone()),
                caller: caller.label(),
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
            let reply = findings::parse_reply(&res.text).with_context(|| {
                format!(
                    "couldn't parse the review; raw reply in {}",
                    app.run_dir(&th.id, "r1").display()
                )
            })?;
            let mut fs = findings::build(reply.findings, &cite_at, Some(&pr.head_sha), small);
            app.store.add_findings(&th.id, &mut fs)?;
            let risk = reply.risk.clone().unwrap_or_else(|| "unknown".into());
            let stored_summary = format!("{}\nRisk: {risk}", reply.summary.trim());
            app.store.add_run(
                &th.id,
                None,
                Some(&pr.head_sha),
                if a.brutal { "brutal" } else { "default" },
                &stored_summary,
            )?;
            finish(app, &mut th, &res, 1)?;
            let refs: Vec<&Finding> = fs.iter().collect();
            let mut out = vec![format!(
                "{header_base} · {} · {}",
                reviewer_label(&th, &res),
                th.id
            )];
            if let Some(w) = sel.warning {
                out.push(format!("⚠ {w}"));
            }
            if pr.state != "OPEN" {
                out.push(format!("⚠ PR is {}", pr.state.to_lowercase()));
            }
            out.push(format!("What it does: {}", reply.summary.trim()));
            out.push(format!("Risk: {risk}"));
            out.push(findings::counts(&refs));
            out.extend(findings::digest(&refs));
            (th, out)
        }
    };

    let all = app.store.findings(&th.id)?;
    out.push(stamp_line(&all));
    out.push(format!("Details: crosscheck show {}", th.id));
    if a.post {
        out.push(post(app, &th, &pr, &all, &full_diff, a.stamp)?);
    } else {
        out.push(format!(
            "Draft only, nothing posted. Post: crosscheck pr {} --post{}",
            pr.url,
            if a.stamp {
                " --stamp"
            } else {
                " (add --stamp to approve)"
            }
        ));
    }
    Ok(out.join("\n"))
}

/// First post of a thread shows every unresolved finding; later posts show only what's
/// new at this head plus a status line. Never posts the same head twice (except to approve).
fn post(
    app: &App,
    th: &Thread,
    pr: &Pr,
    all: &[Finding],
    diff: &str,
    stamp: bool,
) -> Result<String> {
    let posted: Vec<String> = app
        .store
        .messages(&th.id)?
        .into_iter()
        .filter(|m| m.role == "posted")
        .map(|m| m.content)
        .collect();
    let msg = if posted.iter().any(|h| h == &pr.head_sha) {
        if !stamp {
            return Ok("Already posted a review at this commit; nothing new to post.".into());
        }
        post_review(pr, all, &[], "", diff, true, PostKind::ApproveOnly)?
    } else {
        let new: Vec<u32> = all
            .iter()
            .filter(|f| f.first_sha.as_deref() == Some(pr.head_sha.as_str()))
            .map(|f| f.num)
            .collect();
        let summary = app
            .store
            .last_run(&th.id)?
            .map(|r| r.summary)
            .unwrap_or_default();
        let kind = if posted.is_empty() {
            PostKind::Full
        } else {
            PostKind::Recheck
        };
        post_review(pr, all, &new, &summary, diff, stamp, kind)?
    };
    app.store
        .add_message(&th.id, th.rounds, "posted", &pr.head_sha)?;
    Ok(msg)
}

fn reviewer_for(
    app: &App,
    caller: &crate::caller::Caller,
    t: &Target,
    th: &mut Thread,
) -> Result<(Harness, Option<String>)> {
    if t.with.is_some() || t.model.is_some() {
        let sel = select_reviewer(&app.cfg, caller, t.with, t.model.clone())?;
        th.reviewer = sel.harness.name().into();
        th.reviewer_model = sel.model;
        th.reviewer_session = None;
        Ok((sel.harness, None))
    } else {
        Ok((Harness::parse(&th.reviewer)?, th.reviewer_session.clone()))
    }
}

fn pr_info<'a>(pr: &'a Pr, checkout: Option<&'a Path>) -> PrInfo<'a> {
    PrInfo {
        url: &pr.url,
        title: &pr.title,
        author: &pr.author,
        body: &pr.body,
        base: &pr.base,
        head_sha: &pr.head_sha,
        local_checkout: checkout.and_then(|p| p.to_str()),
    }
}

/// Blocker/major findings that aren't resolved block the stamp.
fn blocking(all: &[Finding]) -> Vec<&Finding> {
    all.iter()
        .filter(|f| !findings::is_closed(&f.status) && findings::severity_rank(&f.severity) <= 1)
        .collect()
}

fn stamp_line(all: &[Finding]) -> String {
    let b = blocking(all);
    if b.is_empty() {
        "Stamp: yes".into()
    } else {
        let ids: Vec<String> = b.iter().map(|f| format!("F{}", f.num)).collect();
        format!("Stamp: no — {} not resolved", ids.join(", "))
    }
}

pub fn parse_pr_ref(s: &str, cwd: &Path) -> Result<(String, u64)> {
    let s = s.trim();
    if let Some(rest) = s
        .strip_prefix("https://github.com/")
        .or_else(|| s.strip_prefix("http://github.com/"))
    {
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() >= 4 && parts[2] == "pull" {
            let n = parts[3]
                .split(['?', '#'])
                .next()
                .unwrap_or("")
                .parse()
                .context("bad PR number in URL")?;
            return Ok((format!("{}/{}", parts[0], parts[1]).to_ascii_lowercase(), n));
        }
        bail!("not a pull request URL: {s}");
    }
    if let Some((slug, n)) = s.split_once('#') {
        if !slug.is_empty() {
            return Ok((
                slug.to_ascii_lowercase(),
                n.parse().context("bad PR number")?,
            ));
        }
    }
    let n: u64 = s
        .trim_start_matches('#')
        .parse()
        .with_context(|| format!("expected a PR URL, owner/repo#N or a number, got '{s}'"))?;
    let slug = git::origin_slug(cwd)
        .context("PR number given but this directory has no GitHub origin; pass the full URL")?;
    Ok((slug, n))
}

fn gh(args: &[&str]) -> Result<String> {
    let out = Command::new("gh")
        .args(args)
        .output()
        .context("running gh (is it installed?)")?;
    if !out.status.success() {
        bail!(
            "gh {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn fetch_pr(slug: &str, number: u64) -> Result<Pr> {
    let raw = gh(&[
        "pr",
        "view",
        &number.to_string(),
        "-R",
        slug,
        "--json",
        "number,title,body,author,baseRefName,headRefOid,additions,deletions,url,state",
    ])?;
    let v: Value = serde_json::from_str(&raw)?;
    Ok(Pr {
        slug: slug.to_string(),
        number,
        url: v["url"].as_str().unwrap_or_default().to_string(),
        title: v["title"].as_str().unwrap_or_default().to_string(),
        author: v["author"]["login"]
            .as_str()
            .unwrap_or("unknown")
            .to_string(),
        body: v["body"].as_str().unwrap_or_default().to_string(),
        base: v["baseRefName"].as_str().unwrap_or_default().to_string(),
        head_sha: v["headRefOid"]
            .as_str()
            .context("PR has no head commit")?
            .to_string(),
        additions: v["additions"].as_u64().unwrap_or(0),
        deletions: v["deletions"].as_u64().unwrap_or(0),
        state: v["state"].as_str().unwrap_or("OPEN").to_string(),
    })
}

/// The cwd if it's a checkout of this repo, else `~/src/<name>` if that is.
fn local_checkout(slug: &str, cwd: &Path) -> Option<PathBuf> {
    let name = slug.rsplit('/').next()?;
    let candidates = [git::repo_root(cwd), Some(home().join("src").join(name))];
    candidates
        .into_iter()
        .flatten()
        .find(|dir| git::origin_slug(dir).as_deref() == Some(slug))
}

/// New-side line numbers that appear in the diff, per file. GitHub only accepts inline
/// comments on these.
pub fn commentable_lines(diff: &str) -> HashMap<String, HashSet<u32>> {
    let mut map: HashMap<String, HashSet<u32>> = HashMap::new();
    let mut file: Option<String> = None;
    let mut line: u32 = 0;
    for l in diff.lines() {
        if l.starts_with("diff --git") {
            file = None;
        } else if let Some(p) = l.strip_prefix("+++ ") {
            file = p.strip_prefix("b/").map(str::to_string);
        } else if let Some(h) = l.strip_prefix("@@ ") {
            // @@ -a,b +c,d @@
            line = h
                .split_whitespace()
                .find_map(|t| t.strip_prefix('+'))
                .and_then(|t| t.split(',').next())
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
        } else if let Some(f) = &file {
            if l.starts_with('+') || l.starts_with(' ') {
                map.entry(f.clone()).or_default().insert(line);
                line += 1;
            }
        }
    }
    map
}

fn comment_body(f: &Finding) -> String {
    let mut s = format!("**{}**: {}", f.severity, f.title);
    if !f.failure.trim().is_empty() {
        s.push_str(&format!("\n\n{}", f.failure.trim()));
    }
    if !f.fix.trim().is_empty() {
        s.push_str(&format!("\n\nSuggested fix: {}", f.fix.trim()));
    }
    s
}

/// Post a review. First review: all findings. Recheck: new findings inline, status in body.
#[derive(PartialEq, Clone, Copy)]
enum PostKind {
    Full,
    Recheck,
    ApproveOnly,
}

fn post_review(
    pr: &Pr,
    all: &[Finding],
    new: &[u32],
    summary: &str,
    diff: &str,
    stamp: bool,
    kind: PostKind,
) -> Result<String> {
    let blockers = blocking(all);
    if stamp && !blockers.is_empty() {
        let ids: Vec<String> = blockers.iter().map(|f| format!("F{}", f.num)).collect();
        bail!(
            "not approving: {} still unresolved. Post without --stamp, or recheck after fixes",
            ids.join(", ")
        );
    }
    let lines = commentable_lines(diff);
    let to_post: Vec<&Finding> = all
        .iter()
        .filter(|f| match kind {
            PostKind::Full => !findings::is_closed(&f.status),
            PostKind::Recheck => !findings::is_closed(&f.status) && new.contains(&f.num),
            PostKind::ApproveOnly => false,
        })
        .collect();
    let mut comments = Vec::new();
    let mut in_body = Vec::new();
    for f in &to_post {
        match (&f.file, f.line) {
            (Some(file), Some(line)) if lines.get(file).is_some_and(|s| s.contains(&line)) => {
                comments.push(
                    json!({ "path": file, "line": line, "side": "RIGHT", "body": comment_body(f) }),
                );
            }
            _ => in_body.push(format!(
                "- **{}**: {}{}",
                f.severity,
                f.title,
                findings::location(f)
            )),
        }
    }
    let mut body = String::new();
    if kind == PostKind::Recheck {
        let closed = all
            .iter()
            .filter(|f| findings::is_closed(&f.status))
            .count();
        let pending: Vec<String> = all
            .iter()
            .filter(|f| !findings::is_closed(&f.status) && !new.contains(&f.num))
            .map(|f| format!("- {} ({})", f.title, f.status.replace('_', " ")))
            .collect();
        body.push_str(&format!(
            "Re-checked at {}: {closed} closed (resolved or withdrawn).",
            git::short(&pr.head_sha)
        ));
        if !pending.is_empty() {
            body.push_str(&format!("\n\nStill open:\n{}", pending.join("\n")));
        }
    } else if kind == PostKind::Full {
        body.push_str(summary.lines().next().unwrap_or("").trim());
    }
    if !in_body.is_empty() {
        body.push_str(&format!("\n\n{}", in_body.join("\n")));
    }
    let event = if stamp { "APPROVE" } else { "COMMENT" };
    let payload = json!({ "commit_id": pr.head_sha, "event": event, "body": body.trim(), "comments": comments });
    let mut child = Command::new("gh")
        .args([
            "api",
            "--method",
            "POST",
            &format!("repos/{}/pulls/{}/reviews", pr.slug, pr.number),
            "--input",
            "-",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .context("running gh api")?;
    {
        use std::io::Write;
        child
            .stdin
            .take()
            .context("stdin")?
            .write_all(payload.to_string().as_bytes())?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!(
            "posting review failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    Ok(format!(
        "Posted {} with {} inline comment{}: {}",
        if stamp { "approval" } else { "review" },
        comments.len(),
        if comments.len() == 1 { "" } else { "s" },
        v["html_url"].as_str().unwrap_or(&pr.url)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pr_refs() {
        let cwd = Path::new("/");
        assert_eq!(
            parse_pr_ref("https://github.com/Acme/Widgets/pull/3599", cwd).unwrap(),
            ("acme/widgets".into(), 3599)
        );
        assert_eq!(
            parse_pr_ref("https://github.com/a/b/pull/12/changes", cwd).unwrap(),
            ("a/b".into(), 12)
        );
        assert_eq!(parse_pr_ref("a/b#7", cwd).unwrap(), ("a/b".into(), 7));
    }

    #[test]
    fn commentable_lines_follow_hunks() {
        let d = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -10,3 +10,4 @@ fn x\n ctx\n-old\n+new\n+new2\n ctx2\n";
        let m = commentable_lines(d);
        let s = &m["x.rs"];
        assert!(s.contains(&10) && s.contains(&11) && s.contains(&12) && s.contains(&13));
        assert!(!s.contains(&14));
    }
}
