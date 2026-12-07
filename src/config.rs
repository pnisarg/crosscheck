use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::caller::Harness;

/// Optional config at `~/.config/crosscheck/config.toml` (or `$CROSSCHECK_CONFIG`).
/// Every key is optional.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub reviewer: ReviewerConfig,
    pub models: PerHarness,
    /// Reasoning effort per reviewer harness (e.g. "xhigh"). Unset = the harness's default.
    pub efforts: PerHarness,
    pub limits: Limits,
    pub data_dir: Option<String>,
}

/// Which harness reviews, keyed by the model family the caller is on.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ReviewerConfig {
    pub for_claude: String,
    pub for_gpt: String,
    /// Used when the caller can't be detected (plain terminal) or runs another family.
    pub fallback: String,
}

/// A string setting per reviewer harness (`[models]`, `[efforts]`). Unset = the harness's
/// own default.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PerHarness {
    pub claude: Option<String>,
    pub codex: Option<String>,
    pub pi: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Limits {
    pub max_rounds: u32,
    pub timeout_secs: u64,
    pub max_diff_bytes: usize,
    /// PRs with fewer changed lines than this only get blocker/major findings.
    pub small_change_lines: u64,
}

impl Default for ReviewerConfig {
    fn default() -> Self {
        Self {
            for_claude: "codex".into(),
            for_gpt: "claude".into(),
            fallback: "codex".into(),
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_rounds: 4,
            timeout_secs: 1200,
            max_diff_bytes: 150_000,
            small_change_lines: 80,
        }
    }
}

impl Config {
    pub fn load() -> Result<Self> {
        let path = match std::env::var_os("CROSSCHECK_CONFIG") {
            Some(p) => PathBuf::from(p),
            None => home().join(".config/crosscheck/config.toml"),
        };
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let cfg: Config =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        for h in [
            &cfg.reviewer.for_claude,
            &cfg.reviewer.for_gpt,
            &cfg.reviewer.fallback,
        ] {
            Harness::parse(h).with_context(|| format!("{}: reviewer", path.display()))?;
        }
        for h in [Harness::Claude, Harness::Codex, Harness::Pi] {
            if let Some(e) = cfg.default_effort(h) {
                if !e
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                {
                    anyhow::bail!(
                        "{}: efforts.{}: invalid level '{e}'",
                        path.display(),
                        h.name()
                    );
                }
            }
        }
        Ok(cfg)
    }

    pub fn data_dir(&self) -> PathBuf {
        match &self.data_dir {
            Some(d) => expand_tilde(d),
            None => home().join(".local/share/crosscheck"),
        }
    }

    pub fn default_model(&self, h: Harness) -> Option<String> {
        self.models.get(h).map(str::to_string)
    }

    pub fn default_effort(&self, h: Harness) -> Option<&str> {
        self.efforts.get(h)
    }
}

impl PerHarness {
    fn get(&self, h: Harness) -> Option<&str> {
        let v = match h {
            Harness::Claude => &self.claude,
            Harness::Codex => &self.codex,
            Harness::Pi => &self.pi,
        };
        v.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
}

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn expand_tilde(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(p),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_models_and_efforts_per_harness() {
        let cfg: Config = toml::from_str(
            r#"
            [models]
            codex = "gpt-6.2-astra"
            [efforts]
            codex = "xhigh"
            claude = " "
            "#,
        )
        .unwrap();
        assert_eq!(
            cfg.default_model(Harness::Codex).as_deref(),
            Some("gpt-6.2-astra")
        );
        assert_eq!(cfg.default_effort(Harness::Codex), Some("xhigh"));
        assert_eq!(cfg.default_effort(Harness::Claude), None);
        assert_eq!(cfg.default_effort(Harness::Pi), None);
        assert_eq!(Config::default().default_effort(Harness::Codex), None);
    }
}
