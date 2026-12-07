//! Parsing reviewer JSON, checking citations, and the short digest.

use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;

use crate::git;
use crate::store::Finding;

#[derive(Debug, Deserialize, Default)]
pub struct RawFinding {
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default, deserialize_with = "lenient_line")]
    pub line: Option<u32>,
    #[serde(default)]
    pub failure: String,
    #[serde(default)]
    pub evidence: String,
    #[serde(default)]
    pub fix: String,
}

#[derive(Debug, Deserialize)]
pub struct Update {
    pub id: String,
    pub status: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Deserialize, Default)]
pub struct ReviewReply {
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub risk: Option<String>,
    #[serde(default)]
    pub findings: Vec<RawFinding>,
    #[serde(default)]
    pub updates: Vec<Update>,
    #[serde(default)]
    pub new_findings: Vec<RawFinding>,
}

fn lenient_line<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(match v {
        Value::Number(n) => n.as_u64().map(|n| n as u32),
        Value::String(s) => s
            .split(|c: char| !c.is_ascii_digit())
            .find(|p| !p.is_empty())
            .and_then(|p| p.parse().ok()),
        _ => None,
    })
}

/// Pull the JSON object out of a reply that may be wrapped in prose or a code fence.
pub fn parse_reply(text: &str) -> Result<ReviewReply> {
    let start = text
        .find('{')
        .context("reviewer reply has no JSON object")?;
    let end = text
        .rfind('}')
        .context("reviewer reply has no JSON object")?;
    let json = &text[start..=end];
    serde_json::from_str(json).context("reviewer reply isn't the expected JSON")
}

pub fn normalize_severity(s: &str) -> String {
    match s.trim().to_ascii_lowercase().as_str() {
        "blocker" | "critical" => "blocker",
        "major" | "high" | "important" => "major",
        "minor" | "medium" | "low" => "minor",
        _ => "nit",
    }
    .to_string()
}

pub fn severity_rank(s: &str) -> u8 {
    match s {
        "blocker" => 0,
        "major" => 1,
        "minor" => 2,
        _ => 3,
    }
}

pub fn normalize_status(s: &str) -> Option<&'static str> {
    Some(
        match s
            .trim()
            .to_ascii_lowercase()
            .replace([' ', '-'], "_")
            .as_str()
        {
            "resolved" | "fixed" => "resolved",
            "withdrawn" | "retracted" | "invalid" | "not_a_bug" | "false_positive" => "withdrawn",
            "open" | "still_open" => "open",
            "needs_recheck" | "recheck" => "needs_recheck",
            "needs_judgment" | "needs_judgement" | "judgment" => "needs_judgment",
            _ => return None,
        },
    )
}

/// Where cited lines are checked: the working tree (own review) or a commit (PR).
pub enum CiteAt<'a> {
    Worktree(&'a Path),
    Commit(&'a Path, &'a str),
    Unavailable,
}

/// Convert raw findings, check each citation, drop small-change noise.
pub fn build(raw: Vec<RawFinding>, at: &CiteAt, sha: Option<&str>, small: bool) -> Vec<Finding> {
    let mut out: Vec<Finding> = raw
        .into_iter()
        .filter(|r| !r.title.trim().is_empty())
        .map(|r| {
            let severity = normalize_severity(&r.severity);
            let file = r
                .file
                .map(|f| f.trim().trim_start_matches("./").to_string())
                .filter(|f| !f.is_empty() && f != "null");
            let citation = cite(at, file.as_deref(), r.line);
            Finding {
                num: 0,
                severity,
                title: r.title.trim().to_string(),
                file,
                line: r.line,
                failure: r.failure,
                evidence: r.evidence,
                fix: r.fix,
                citation,
                status: "open".into(),
                status_note: None,
                first_sha: sha.map(str::to_string),
                last_sha: sha.map(str::to_string),
            }
        })
        .filter(|f| !small || severity_rank(&f.severity) <= 1)
        .collect();
    out.sort_by_key(|f| severity_rank(&f.severity));
    out
}

/// "citation checked" means only that the cited file/line exists in what was reviewed —
/// not that the finding is right.
fn cite(at: &CiteAt, file: Option<&str>, line: Option<u32>) -> Option<String> {
    let file = file?;
    let count = match at {
        CiteAt::Worktree(root) => git::worktree_line_count(root, file),
        CiteAt::Commit(root, sha) => git::line_count_at(root, sha, file),
        CiteAt::Unavailable => return Some("citation unchecked".into()),
    };
    Some(match (count, line) {
        (None, _) => "file not found".into(),
        (Some(n), Some(l)) if l as usize > n || l == 0 => {
            format!("line {l} out of range ({n} lines)")
        }
        _ => "citation checked".into(),
    })
}

pub fn location(f: &Finding) -> String {
    match (&f.file, f.line) {
        (Some(file), Some(line)) => format!(" — {file}:{line}"),
        (Some(file), None) => format!(" — {file}"),
        _ => String::new(),
    }
}

fn citation_flag(f: &Finding) -> String {
    match f.citation.as_deref() {
        Some("citation checked") | Some("citation unchecked") | None => String::new(),
        Some(other) => format!(" ⚠ {other}"),
    }
}

pub fn finding_line(f: &Finding) -> String {
    format!(
        "- F{} [{}] {}{}{}",
        f.num,
        f.severity,
        f.title,
        location(f),
        citation_flag(f)
    )
}

/// Short digest: every blocker/major, then fill to 3 lines with the rest.
pub fn digest(findings: &[&Finding]) -> Vec<String> {
    let mut sorted: Vec<&&Finding> = findings.iter().collect();
    sorted.sort_by_key(|f| (severity_rank(&f.severity), f.num));
    let serious = sorted
        .iter()
        .filter(|f| severity_rank(&f.severity) <= 1)
        .count();
    let show = serious.max(3.min(sorted.len()));
    let mut lines: Vec<String> = sorted.iter().take(show).map(|f| finding_line(f)).collect();
    if sorted.len() > show {
        lines.push(format!("(+{} more)", sorted.len() - show));
    }
    lines
}

pub fn counts(findings: &[&Finding]) -> String {
    if findings.is_empty() {
        return "no findings".into();
    }
    let mut parts = Vec::new();
    for sev in ["blocker", "major", "minor", "nit"] {
        let n = findings.iter().filter(|f| f.severity == sev).count();
        if n > 0 {
            parts.push(format!("{n} {sev}"));
        }
    }
    format!(
        "{} finding{} ({})",
        findings.len(),
        if findings.len() == 1 { "" } else { "s" },
        parts.join(", ")
    )
}

pub fn format_open_for_prompt(findings: &[Finding]) -> String {
    let open: Vec<String> = findings
        .iter()
        .filter(|f| !is_closed(&f.status))
        .map(|f| {
            let mut s = format!(
                "F{} [{}] {}{}\n  failure: {}\n  evidence: {}\n  fix: {}",
                f.num,
                f.severity,
                f.title,
                location(f),
                f.failure,
                f.evidence,
                f.fix
            );
            let note = f.status_note.as_deref().filter(|n| !n.trim().is_empty());
            if f.status != "open" || note.is_some() {
                s.push_str(&format!(
                    "\n  last status: {}{}",
                    f.status,
                    note.map(|n| format!(" — {n}")).unwrap_or_default()
                ));
            }
            s
        })
        .collect();
    if open.is_empty() {
        "(none)".into()
    } else {
        open.join("\n")
    }
}

/// Resolved or withdrawn: no longer needs anyone's attention.
pub fn is_closed(status: &str) -> bool {
    matches!(status, "resolved" | "withdrawn")
}

pub fn parse_finding_id(id: &str) -> Option<u32> {
    id.trim().trim_start_matches(['F', 'f']).parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_json_with_lenient_lines() {
        let text = "Here you go:\n```json\n{\"summary\":\"ok\",\"findings\":[{\"severity\":\"High\",\"title\":\"t\",\"file\":\"a.rs\",\"line\":\"12-14\",\"failure\":\"f\",\"evidence\":\"e\",\"fix\":\"x\"}]}\n```";
        let r = parse_reply(text).unwrap();
        assert_eq!(r.findings[0].line, Some(12));
        assert_eq!(normalize_severity(&r.findings[0].severity), "major");
    }

    #[test]
    fn digest_keeps_all_serious_findings() {
        let mk = |num, sev: &str| Finding {
            num,
            severity: sev.into(),
            title: format!("t{num}"),
            status: "open".into(),
            ..Default::default()
        };
        let fs = [
            mk(1, "major"),
            mk(2, "major"),
            mk(3, "blocker"),
            mk(4, "major"),
            mk(5, "nit"),
        ];
        let refs: Vec<&Finding> = fs.iter().collect();
        let d = digest(&refs);
        assert_eq!(d.len(), 5); // 4 serious + "(+1 more)"
        assert!(d[0].contains("F3 [blocker]"));
        assert_eq!(d[4], "(+1 more)");
    }

    #[test]
    fn small_changes_drop_minor_findings() {
        let raw = vec![
            RawFinding {
                severity: "minor".into(),
                title: "a".into(),
                ..Default::default()
            },
            RawFinding {
                severity: "blocker".into(),
                title: "b".into(),
                ..Default::default()
            },
        ];
        let fs = build(raw, &CiteAt::Unavailable, None, true);
        assert_eq!(fs.len(), 1);
        assert_eq!(fs[0].severity, "blocker");
    }

    #[test]
    fn statuses() {
        assert_eq!(normalize_status("Needs Judgment"), Some("needs_judgment"));
        assert_eq!(normalize_status("fixed"), Some("resolved"));
        assert_eq!(normalize_status("false positive"), Some("withdrawn"));
        assert_eq!(normalize_status("maybe"), None);
        assert_eq!(parse_finding_id("F12"), Some(12));
    }
}
