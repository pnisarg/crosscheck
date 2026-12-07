use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};

pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .context("running git")?;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

pub fn repo_root(dir: &Path) -> Option<PathBuf> {
    git(dir, &["rev-parse", "--show-toplevel"])
        .ok()
        .map(|s| PathBuf::from(s.trim()))
}

pub fn branch(dir: &Path) -> Option<String> {
    git(dir, &["branch", "--show-current"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn head(dir: &Path) -> Result<String> {
    Ok(git(dir, &["rev-parse", "HEAD"])?.trim().to_string())
}

pub fn short(sha: &str) -> &str {
    &sha[..sha.len().min(9)]
}

/// `origin/main` (or whatever origin/HEAD points at), falling back to main/master.
pub fn default_base(dir: &Path) -> Result<String> {
    if let Ok(s) = git(
        dir,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    ) {
        return Ok(s.trim().to_string());
    }
    for b in ["origin/main", "origin/master", "main", "master"] {
        if git(dir, &["rev-parse", "--verify", "--quiet", b]).is_ok() {
            return Ok(b.to_string());
        }
    }
    bail!("couldn't find a base branch; pass --base")
}

pub fn merge_base(dir: &Path, a: &str, b: &str) -> Result<String> {
    Ok(git(dir, &["merge-base", a, b])?.trim().to_string())
}

/// Hash of uncommitted changes (tracked + untracked names), or None when clean.
pub fn dirty_fingerprint(dir: &Path) -> Option<String> {
    let status = git(dir, &["status", "--porcelain"]).ok()?;
    if status.trim().is_empty() {
        return None;
    }
    let diff = git(dir, &["diff", "HEAD"]).unwrap_or_default();
    // Untracked files only show up by name in status; fold in their size and mtime so
    // editing one counts as a change (cheap: no file contents are read).
    let mut untracked = String::new();
    for f in git(dir, &["ls-files", "-z", "--others", "--exclude-standard"])
        .unwrap_or_default()
        .split('\0')
    {
        if f.is_empty() {
            continue;
        }
        if let Ok(meta) = std::fs::metadata(dir.join(f)) {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            untracked.push_str(&format!("{f}\0{}\0{mtime}\n", meta.len()));
        }
    }
    let mut h: u64 = 0xcbf29ce484222325;
    for b in status.bytes().chain(diff.bytes()).chain(untracked.bytes()) {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    Some(format!("{:08x}", h as u32))
}

/// Diff from `from` to the working tree, plus untracked files listed by name.
pub fn diff_to_worktree(dir: &Path, from: &str) -> Result<String> {
    let mut d = git(dir, &["diff", "--no-color", from])?;
    let untracked = git(dir, &["ls-files", "--others", "--exclude-standard"]).unwrap_or_default();
    if !untracked.trim().is_empty() {
        d.push_str("\n# Untracked files (not in diff, read them directly):\n");
        for f in untracked.lines() {
            d.push_str(&format!("#   {f}\n"));
        }
    }
    Ok(d)
}

pub fn diff_stat_lines(diff: &str) -> u64 {
    diff.lines()
        .filter(|l| {
            (l.starts_with('+') && !l.starts_with("+++"))
                || (l.starts_with('-') && !l.starts_with("---"))
        })
        .count() as u64
}

/// Number of lines in a file in the working tree, or None if missing.
pub fn worktree_line_count(root: &Path, file: &str) -> Option<usize> {
    std::fs::read_to_string(root.join(file))
        .ok()
        .map(|s| s.lines().count())
}

/// Number of lines in a file at a commit, or None if missing.
pub fn line_count_at(root: &Path, sha: &str, file: &str) -> Option<usize> {
    git(root, &["show", &format!("{sha}:{file}")])
        .ok()
        .map(|s| s.lines().count())
}

pub fn truncate(s: &str, max: usize) -> (String, bool) {
    if s.len() <= max {
        return (s.to_string(), false);
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    (s[..end].to_string(), true)
}

/// `owner/repo` from origin's URL.
pub fn origin_slug(dir: &Path) -> Option<String> {
    let url = git(dir, &["remote", "get-url", "origin"]).ok()?;
    slug_from_url(url.trim())
}

pub fn slug_from_url(url: &str) -> Option<String> {
    let s = url.trim().trim_end_matches(".git");
    let rest = s
        .strip_prefix("git@github.com:")
        .or_else(|| s.strip_prefix("https://github.com/"))
        .or_else(|| s.strip_prefix("ssh://git@github.com/"))?;
    let mut parts = rest.split('/');
    Some(format!("{}/{}", parts.next()?, parts.next()?).to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(
            slug_from_url("git@github.com:acme/widgets.git").as_deref(),
            Some("acme/widgets")
        );
        assert_eq!(
            slug_from_url("https://github.com/Foo/Bar").as_deref(),
            Some("foo/bar")
        );
        assert_eq!(slug_from_url("https://gitlab.com/a/b"), None);
    }

    #[test]
    fn counts_changed_lines() {
        let d = "--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n-a\n+b\n c\n";
        assert_eq!(diff_stat_lines(d), 2);
    }
}
