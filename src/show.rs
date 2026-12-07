//! `show` (full detail for one thread) and `list` (recent threads).

use anyhow::{Context, Result};

use crate::findings;
use crate::App;

pub fn show(app: &App, id: &str) -> Result<String> {
    let th = app
        .store
        .thread(id)?
        .with_context(|| format!("no thread '{id}'"))?;
    let reviewer = match &th.reviewer_model {
        Some(m) => format!("{} ({m})", th.reviewer),
        None => th.reviewer.clone(),
    };
    let what = th
        .target
        .clone()
        .map(|t| format!("{} {t}", th.repo.clone().unwrap_or_default()))
        .unwrap_or_else(|| th.cwd.clone());
    let mut out = vec![format!(
        "{} · {} · reviewer {reviewer} · caller {} · {what} · {} round{} · {}",
        th.id,
        th.kind,
        th.caller,
        th.rounds,
        if th.rounds == 1 { "" } else { "s" },
        th.status
    )];

    if th.kind == "consult" {
        for m in app
            .store
            .messages(&th.id)?
            .iter()
            .filter(|m| m.role == "caller" || m.role == "reviewer")
        {
            let who = if m.role == "reviewer" {
                reviewer.clone()
            } else {
                th.caller.clone()
            };
            out.push(format!(
                "\n── round {} · {who} ──\n{}",
                m.round,
                m.content.trim()
            ));
        }
        return Ok(out.join("\n"));
    }

    if let Some(run) = app.store.last_run(&th.id)? {
        if !run.summary.trim().is_empty() {
            out.push(run.summary.trim().to_string());
        }
    }
    let fs = app.store.findings(&th.id)?;
    if fs.is_empty() {
        out.push("No findings.".into());
    }
    for f in &fs {
        let cite = f
            .citation
            .as_deref()
            .map(|c| format!(" ({c})"))
            .unwrap_or_default();
        out.push(format!(
            "\nF{} [{}] {} — {}{}{cite}",
            f.num,
            f.severity,
            f.status.replace('_', " "),
            f.title,
            findings::location(f)
        ));
        for (k, v) in [
            ("failure", &f.failure),
            ("evidence", &f.evidence),
            ("fix", &f.fix),
        ] {
            if !v.trim().is_empty() {
                out.push(format!("  {k}: {}", v.trim()));
            }
        }
        if let Some(n) = f.status_note.as_deref().filter(|n| !n.trim().is_empty()) {
            out.push(format!("  note: {}", n.trim()));
        }
    }
    Ok(out.join("\n"))
}

pub fn list(app: &App, limit: u32) -> Result<String> {
    let threads = app.store.recent_threads(limit)?;
    if threads.is_empty() {
        return Ok("No threads yet.".into());
    }
    Ok(threads
        .iter()
        .map(|t| {
            let what = t
                .target
                .clone()
                .map(|x| format!("{} {x}", t.repo.clone().unwrap_or_default()))
                .unwrap_or_else(|| t.cwd.clone());
            format!(
                "{}  {:<7} {:<6} {:<7} {}  {}",
                t.id,
                t.kind,
                t.reviewer,
                t.status,
                &t.updated_at[..16.min(t.updated_at.len())],
                what
            )
        })
        .collect::<Vec<_>>()
        .join("\n"))
}
