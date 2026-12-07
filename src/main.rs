use std::io::{IsTerminal, Read};
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};

use crosscheck::caller::{detect, select_reviewer, Harness};
use crosscheck::{consult, mcp, pr, review, show, App, Target};

#[derive(Parser)]
#[command(
    name = "crosscheck",
    version,
    about = "Second opinions from another agent harness"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args, Clone, Default)]
struct ReviewerOpts {
    /// Reviewer harness: claude, codex or pi (default: the other model family from yours)
    #[arg(long = "with", value_name = "HARNESS")]
    with: Option<String>,
    /// Exact reviewer model, e.g. gpt-6.1-sol or claude-opus-5-5
    #[arg(long)]
    model: Option<String>,
    /// Directory to work in (default: current directory)
    #[arg(long, short = 'C')]
    cwd: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Second opinion on an idea or plan, like asking a coworker
    Consult {
        /// The brief (or use --file, or pipe it on stdin)
        brief: Vec<String>,
        /// Read the brief from a file
        #[arg(long, short = 'f')]
        file: Option<PathBuf>,
        /// Continue an existing thread
        #[arg(long, short = 't')]
        thread: Option<String>,
        #[command(flatten)]
        r: ReviewerOpts,
    },
    /// Review your current branch; run again after fixes to recheck
    Review {
        /// Hunt for bugs, edge cases and security issues
        #[arg(long)]
        brutal: bool,
        /// Base ref (default: origin/HEAD)
        #[arg(long)]
        base: Option<String>,
        /// Start a new review instead of rechecking the last one
        #[arg(long)]
        fresh: bool,
        #[command(flatten)]
        r: ReviewerOpts,
    },
    /// Review a teammate's PR (draft unless --post)
    Pr {
        /// PR URL, owner/repo#N, or a number in the current repo
        pr: String,
        /// Post the review to GitHub
        #[arg(long)]
        post: bool,
        /// Approve when posting (refused while blocker/major findings are open)
        #[arg(long)]
        stamp: bool,
        /// Hunt for bugs, edge cases and security issues
        #[arg(long)]
        brutal: bool,
        /// Start a new review instead of rechecking the last one
        #[arg(long)]
        fresh: bool,
        #[command(flatten)]
        r: ReviewerOpts,
    },
    /// Full details of a thread
    Show { id: String },
    /// Recent threads
    List {
        #[arg(long, default_value_t = 15)]
        limit: u32,
    },
    /// Who's calling, and which reviewer would be picked
    Who {
        #[command(flatten)]
        r: ReviewerOpts,
    },
    /// Run the MCP server on stdio
    Mcp,
}

fn target(r: &ReviewerOpts) -> Result<Target> {
    Ok(Target {
        cwd: match &r.cwd {
            Some(c) => std::fs::canonicalize(c)
                .with_context(|| format!("no such directory {}", c.display()))?,
            None => std::env::current_dir()?,
        },
        with: r.with.as_deref().map(Harness::parse).transpose()?,
        model: r.model.clone(),
        mcp_client: None,
    })
}

fn read_brief(words: &[String], file: Option<&PathBuf>) -> Result<String> {
    let mut parts = Vec::new();
    if let Some(f) = file {
        parts.push(std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display()))?);
    }
    if !words.is_empty() {
        parts.push(words.join(" "));
    }
    if parts.is_empty() && !std::io::stdin().is_terminal() {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        parts.push(s);
    }
    let brief = parts.join("\n\n");
    if brief.trim().is_empty() {
        bail!("give a brief: crosscheck consult \"…\", --file plan.md, or pipe it in");
    }
    Ok(brief)
}

fn run(cli: Cli) -> Result<()> {
    match cli.cmd {
        Cmd::Mcp => return mcp::serve(),
        Cmd::Who { r } => {
            let t = target(&r)?;
            let app = App::open()?;
            let c = detect(&t.cwd, None);
            let s = select_reviewer(&app.cfg, &c, t.with, t.model.clone())?;
            println!(
                "caller:   {} · family {} · via {}{}",
                c.label(),
                c.family.name(),
                c.detected_by,
                c.session_id
                    .as_deref()
                    .map(|s| format!(" · session {s}"))
                    .unwrap_or_default()
            );
            println!("reviewer: {} · family {}", s.label(), s.family.name());
            if let Some(w) = s.warning {
                println!("⚠ {w}");
            }
            if c.nested {
                println!("⚠ running under a crosscheck reviewer: reviews are disabled here");
            }
            return Ok(());
        }
        _ => {}
    }
    let app = App::open()?;
    let out = match cli.cmd {
        Cmd::Consult {
            brief,
            file,
            thread,
            r,
        } => {
            let t = target(&r)?;
            let brief = read_brief(&brief, file.as_ref())?;
            let o = consult::consult(&app, &t, &brief, thread.as_deref())?;
            if o.can_continue {
                format!(
                    "{}\n\nReply: crosscheck consult -t {} \"…\"",
                    o.text, o.thread_id
                )
            } else {
                o.text
            }
        }
        Cmd::Review {
            brutal,
            base,
            fresh,
            r,
        } => review::review(
            &app,
            &target(&r)?,
            &review::ReviewArgs {
                base,
                brutal,
                fresh,
            },
        )?,
        Cmd::Pr {
            pr: p,
            post,
            stamp,
            brutal,
            fresh,
            r,
        } => pr::pr(
            &app,
            &target(&r)?,
            &pr::PrArgs {
                pr: p,
                post,
                stamp,
                fresh,
                brutal,
            },
        )?,
        Cmd::Show { id } => show::show(&app, &id)?,
        Cmd::List { limit } => show::list(&app, limit)?,
        Cmd::Who { .. } | Cmd::Mcp => unreachable!(),
    };
    println!("{out}");
    Ok(())
}

fn main() {
    if let Err(e) = run(Cli::parse()) {
        eprintln!("crosscheck: {e:#}");
        std::process::exit(1);
    }
}
