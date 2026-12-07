pub mod caller;
pub mod config;
pub mod consult;
pub mod findings;
pub mod git;
pub mod harness;
pub mod intent;
pub mod mcp;
pub mod pr;
pub mod prompts;
pub mod review;
pub mod show;
pub mod store;

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Result};

use crate::caller::Caller;
use crate::config::Config;

/// Everything a command needs.
pub struct App {
    pub cfg: Config,
    pub store: store::Store,
}

impl App {
    pub fn open() -> Result<Self> {
        let cfg = Config::load()?;
        let store = store::Store::open(&cfg.data_dir().join("crosscheck.db"))?;
        Ok(Self { cfg, store })
    }

    pub fn run_dir(&self, thread: &str, suffix: &str) -> PathBuf {
        self.cfg
            .data_dir()
            .join("runs")
            .join(format!("{thread}-{suffix}"))
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.cfg.limits.timeout_secs)
    }
}

/// Common options for picking a reviewer and locating the caller.
#[derive(Debug, Clone, Default)]
pub struct Target {
    pub cwd: PathBuf,
    pub with: Option<caller::Harness>,
    pub model: Option<String>,
    pub mcp_client: Option<String>,
}

pub fn ensure_not_nested(caller: &Caller) -> Result<()> {
    if caller.nested {
        bail!("crosscheck is already running a review above this process; a reviewer can't start another review");
    }
    Ok(())
}

/// "branch foo @ abc123, uncommitted changes" for prompts.
pub fn git_context(dir: &Path) -> Option<String> {
    let root = git::repo_root(dir)?;
    let head = git::head(&root).ok()?;
    let mut s = format!(
        "git: {} @ {}",
        git::branch(&root).unwrap_or_else(|| "detached".into()),
        git::short(&head)
    );
    if git::dirty_fingerprint(&root).is_some() {
        s.push_str(", uncommitted changes");
    }
    Some(s)
}
