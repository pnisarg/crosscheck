//! Who is calling crosscheck (which harness, which model family, which session),
//! and which reviewer to use.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Result};
use serde::Serialize;

use crate::config::{home, Config};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Harness {
    Claude,
    Codex,
    Pi,
}

impl Harness {
    pub fn name(self) -> &'static str {
        match self {
            Harness::Claude => "claude",
            Harness::Codex => "codex",
            Harness::Pi => "pi",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" | "claudecode" => Harness::Claude,
            "codex" => Harness::Codex,
            "pi" => Harness::Pi,
            other => bail!("unknown harness '{other}' (expected claude, codex or pi)"),
        })
    }

    /// sessiongrep provider name for this harness.
    pub fn provider(self) -> &'static str {
        self.name()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Family {
    Claude,
    Gpt,
    Other,
}

impl Family {
    pub fn name(self) -> &'static str {
        match self {
            Family::Claude => "claude",
            Family::Gpt => "gpt",
            Family::Other => "other",
        }
    }
}

pub fn family_of_model(model: &str) -> Family {
    let m = model.to_ascii_lowercase();
    if ["claude", "opus", "sonnet", "haiku", "anthropic", "fable"]
        .iter()
        .any(|k| m.contains(k))
    {
        Family::Claude
    } else if m.contains("gpt")
        || m.contains("openai")
        || m.contains("codex")
        || m.starts_with('o') && m[1..].starts_with(|c: char| c.is_ascii_digit())
    {
        Family::Gpt
    } else {
        Family::Other
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Caller {
    pub harness: Option<Harness>,
    pub family: Family,
    pub model: Option<String>,
    pub session_id: Option<String>,
    /// How the harness was identified, for `crosscheck who`.
    pub detected_by: String,
    /// True when we're running underneath a crosscheck reviewer (recursion guard).
    pub nested: bool,
}

impl Caller {
    pub fn label(&self) -> String {
        match self.harness {
            Some(h) => match &self.model {
                Some(m) => format!("{} ({m})", h.name()),
                None => h.name().to_string(),
            },
            None => "the user".into(),
        }
    }
}

/// Detect the calling harness. Order: `CROSSCHECK_CALLER` env, nearest harness in the
/// process tree, MCP client name hint. Env vars like CLAUDECODE are *not* used to pick the
/// harness because nested harnesses inherit them.
pub fn detect(cwd: &Path, mcp_client: Option<&str>) -> Caller {
    let ancestors = ancestors();
    let nested = std::env::var_os("CROSSCHECK_REVIEWER").is_some()
        || ancestors.iter().any(is_crosscheck_reviewer_parent);

    let (harness, detected_by) = if let Ok(v) = std::env::var("CROSSCHECK_CALLER") {
        (Harness::parse(&v).ok(), "CROSSCHECK_CALLER".to_string())
    } else if let Some(h) = ancestors.iter().find_map(classify) {
        (Some(h), "process tree".to_string())
    } else if let Some(h) = mcp_client.and_then(classify_client) {
        (
            Some(h),
            format!("mcp client '{}'", mcp_client.unwrap_or_default()),
        )
    } else {
        (None, "not detected".to_string())
    };

    let mut caller = Caller {
        harness,
        family: Family::Other,
        model: None,
        session_id: None,
        detected_by,
        nested,
    };
    match harness {
        Some(Harness::Claude) => {
            caller.family = Family::Claude;
            caller.session_id = env_nonempty("CLAUDE_CODE_SESSION_ID");
            caller.model = env_nonempty("ANTHROPIC_MODEL");
        }
        Some(Harness::Codex) => {
            caller.family = Family::Gpt;
            caller.session_id = env_nonempty("CODEX_THREAD_ID");
        }
        Some(Harness::Pi) => {
            let (session, model) = pi_current(cwd);
            caller.session_id = session;
            caller.family = model
                .as_deref()
                .map(family_of_model)
                .unwrap_or(Family::Other);
            caller.model = model;
        }
        None => {}
    }
    caller
}

fn env_nonempty(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.trim().is_empty())
}

#[derive(Debug, Clone)]
pub struct Proc {
    pub argv0: String,
    pub args: String,
}

/// Parent chain of this process, nearest first (bounded).
fn ancestors() -> Vec<Proc> {
    let mut out = Vec::new();
    let mut pid = std::process::id().to_string();
    for _ in 0..40 {
        let Ok(o) = Command::new("/bin/ps")
            .args(["-ww", "-o", "ppid=,args=", "-p", &pid])
            .output()
        else {
            break;
        };
        let line = String::from_utf8_lossy(&o.stdout).trim().to_string();
        let Some((ppid, args)) = line.split_once(char::is_whitespace) else {
            break;
        };
        let ppid = ppid.trim().to_string();
        if pid != std::process::id().to_string() {
            let args = args.trim().to_string();
            let argv0 = args.split_whitespace().next().unwrap_or("").to_string();
            out.push(Proc { argv0, args });
        }
        if ppid == "0" || ppid == "1" || ppid.is_empty() {
            break;
        }
        pid = ppid;
    }
    out
}

pub fn classify(p: &Proc) -> Option<Harness> {
    let base = Path::new(&p.argv0)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let args = p.args.as_str();
    if base == "claude"
        || p.argv0.contains("/claude/versions/")
        || args.contains("@anthropic-ai/claude-code")
    {
        Some(Harness::Claude)
    } else if base == "codex" || args.contains("@openai/codex") {
        Some(Harness::Codex)
    } else if base == "pi" || args.contains("pi-coding-agent") {
        Some(Harness::Pi)
    } else {
        None
    }
}

/// A `crosscheck` process that is not the MCP server is one that's running a review;
/// anything below it is a reviewer and must not start another review.
fn is_crosscheck_reviewer_parent(p: &Proc) -> bool {
    let base = Path::new(&p.argv0)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    base == "crosscheck" && !p.args.split_whitespace().any(|a| a == "who")
}

fn classify_client(name: &str) -> Option<Harness> {
    let n = name.to_ascii_lowercase();
    if n.contains("claude") {
        Some(Harness::Claude)
    } else if n.contains("codex") {
        Some(Harness::Codex)
    } else if n == "pi" || n.starts_with("pi-") || n.contains("pi-coding") {
        Some(Harness::Pi)
    } else {
        None
    }
}

/// Pi keeps one JSONL per session under `~/.pi/agent/sessions/--<cwd with / as ->--/`.
/// The most recently written one is the live session; its last `model_change` is the model.
pub fn pi_current(cwd: &Path) -> (Option<String>, Option<String>) {
    let dir = pi_sessions_dir().join(pi_dir_name(cwd));
    let newest = std::fs::read_dir(&dir).ok().and_then(|rd| {
        rd.filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
            .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
            .map(|e| e.path())
    });
    let mut session = None;
    let mut model = None;
    if let Some(path) = newest {
        session = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.rsplit_once('_').map(|(_, id)| id.to_string()));
        if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines().filter(|l| l.contains("\"model_change\"")) {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
                    let provider = v["provider"].as_str().unwrap_or("");
                    let id = v["modelId"].as_str().unwrap_or("");
                    if !id.is_empty() {
                        model = Some(if provider.is_empty() {
                            id.to_string()
                        } else {
                            format!("{provider}/{id}")
                        });
                    }
                }
            }
        }
    }
    (session, model.or_else(pi_default_model))
}

pub fn pi_default_model() -> Option<String> {
    let text = std::fs::read_to_string(home().join(".pi/agent/settings.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let model = v["defaultModel"].as_str()?;
    Some(match v["defaultProvider"].as_str() {
        Some(p) => format!("{p}/{model}"),
        None => model.to_string(),
    })
}

fn pi_sessions_dir() -> PathBuf {
    home().join(".pi/agent/sessions")
}

fn pi_dir_name(cwd: &Path) -> String {
    let s = cwd.to_string_lossy();
    format!("--{}--", s.trim_start_matches('/').replace('/', "-"))
}

#[derive(Clone, Debug, Serialize)]
pub struct Selection {
    pub harness: Harness,
    pub model: Option<String>,
    pub family: Family,
    pub warning: Option<String>,
}

impl Selection {
    pub fn label(&self) -> String {
        match &self.model {
            Some(m) => format!("{} ({m})", self.harness.name()),
            None => self.harness.name().to_string(),
        }
    }
}

/// Pick the reviewer: explicit `--with`/`--model`, else the other model family.
pub fn select_reviewer(
    cfg: &Config,
    caller: &Caller,
    with: Option<Harness>,
    model: Option<String>,
) -> Result<Selection> {
    let model = model.filter(|m| !m.trim().is_empty());
    let harness = match (with, &model) {
        (Some(h), _) => h,
        (None, Some(m)) => harness_for_model(m)?,
        (None, None) => {
            let name = match (caller.harness, caller.family) {
                (Some(_), Family::Claude) => &cfg.reviewer.for_claude,
                (Some(_), Family::Gpt) => &cfg.reviewer.for_gpt,
                _ => &cfg.reviewer.fallback,
            };
            Harness::parse(name)?
        }
    };
    let model = model.or_else(|| cfg.default_model(harness));
    let family = match (&model, harness) {
        (Some(m), _) => family_of_model(m),
        (None, Harness::Claude) => Family::Claude,
        (None, Harness::Codex) => Family::Gpt,
        (None, Harness::Pi) => pi_default_model()
            .as_deref()
            .map(family_of_model)
            .unwrap_or(Family::Other),
    };
    let warning = (family != Family::Other && family == caller.family).then(|| {
        format!(
            "reviewer is the same model family as you ({}); a same-model second opinion catches less",
            family.name()
        )
    });
    Ok(Selection {
        harness,
        model,
        family,
        warning,
    })
}

fn harness_for_model(m: &str) -> Result<Harness> {
    if m.contains('/') {
        return Ok(Harness::Pi);
    }
    match family_of_model(m) {
        Family::Claude => Ok(Harness::Claude),
        Family::Gpt => Ok(Harness::Codex),
        Family::Other => bail!("can't tell which harness runs '{m}'; add --with claude|codex|pi"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(argv0: &str, args: &str) -> Proc {
        Proc {
            argv0: argv0.into(),
            args: args.into(),
        }
    }

    #[test]
    fn classifies_harness_processes() {
        assert_eq!(
            classify(&p(
                "/Users/x/.local/share/claude/versions/2.1.322",
                "/Users/x/.local/share/claude/versions/2.1.322 --session-id a"
            )),
            Some(Harness::Claude)
        );
        assert_eq!(classify(&p("claude", "claude")), Some(Harness::Claude));
        assert_eq!(classify(&p("/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex", "codex -c x")), Some(Harness::Codex));
        assert_eq!(
            classify(&p(
                "node",
                "node /x/lib/node_modules/@earendil-works/pi-coding-agent/dist/cli.js"
            )),
            Some(Harness::Pi)
        );
        assert_eq!(
            classify(&p(
                "/bin/zsh",
                "/bin/zsh -c crosscheck consult --with codex"
            )),
            None
        );
    }

    #[test]
    fn model_families() {
        assert_eq!(family_of_model("claude-opus-5-5"), Family::Claude);
        assert_eq!(
            family_of_model("anthropic/claude-sonnet-5-5"),
            Family::Claude
        );
        assert_eq!(family_of_model("gpt-6.1-sol"), Family::Gpt);
        assert_eq!(family_of_model("openai-codex/gpt-6-astra"), Family::Gpt);
        assert_eq!(family_of_model("o4-mini"), Family::Gpt);
        assert_eq!(family_of_model("kimi-k3"), Family::Other);
    }

    fn caller(h: Option<Harness>, f: Family) -> Caller {
        Caller {
            harness: h,
            family: f,
            model: None,
            session_id: None,
            detected_by: String::new(),
            nested: false,
        }
    }

    #[test]
    fn picks_other_family_by_default() {
        let cfg = Config::default();
        let s = select_reviewer(
            &cfg,
            &caller(Some(Harness::Claude), Family::Claude),
            None,
            None,
        )
        .unwrap();
        assert_eq!(s.harness, Harness::Codex);
        assert!(s.warning.is_none());
        let s =
            select_reviewer(&cfg, &caller(Some(Harness::Codex), Family::Gpt), None, None).unwrap();
        assert_eq!(s.harness, Harness::Claude);
        // Pi running a GPT model gets Claude.
        let s = select_reviewer(&cfg, &caller(Some(Harness::Pi), Family::Gpt), None, None).unwrap();
        assert_eq!(s.harness, Harness::Claude);
        // Plain terminal falls back to codex.
        let s = select_reviewer(&cfg, &caller(None, Family::Other), None, None).unwrap();
        assert_eq!(s.harness, Harness::Codex);
    }

    #[test]
    fn overrides_and_same_family_warning() {
        let cfg = Config::default();
        let c = caller(Some(Harness::Claude), Family::Claude);
        let s = select_reviewer(&cfg, &c, Some(Harness::Claude), None).unwrap();
        assert!(s.warning.is_some());
        let s = select_reviewer(&cfg, &c, None, Some("gpt-6.1-sol".into())).unwrap();
        assert_eq!(s.harness, Harness::Codex);
        assert_eq!(s.model.as_deref(), Some("gpt-6.1-sol"));
        let s = select_reviewer(&cfg, &c, None, Some("openai-codex/gpt-6-astra".into())).unwrap();
        assert_eq!(s.harness, Harness::Pi);
        assert!(select_reviewer(&cfg, &c, None, Some("mystery".into())).is_err());
    }

    #[test]
    fn pi_dir_encoding() {
        assert_eq!(
            pi_dir_name(Path::new("/Users/n/src/platform")),
            "--Users-n-src-platform--"
        );
    }
}
