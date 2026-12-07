//! Minimal MCP server over stdio (newline-delimited JSON-RPC).

use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::caller::Harness;
use crate::{consult, pr, review, show, App, Target};

pub fn serve() -> Result<()> {
    let app = App::open()?;
    let stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let mut client: Option<String> = None;

    for line in stdin.lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                write(
                    &mut stdout,
                    &error(Value::Null, -32700, &format!("parse error: {e}")),
                );
                continue;
            }
        };
        // Notifications and responses carry no id (or no method): nothing to answer.
        let (Some(id), Some(method)) = (
            msg.get("id").cloned(),
            msg.get("method").and_then(Value::as_str),
        ) else {
            continue;
        };
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        let resp = match method {
            "initialize" => {
                client = params["clientInfo"]["name"].as_str().map(str::to_string);
                let version = params["protocolVersion"].as_str().unwrap_or("2024-11-05");
                ok(
                    id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "crosscheck", "version": env!("CARGO_PKG_VERSION") }
                    }),
                )
            }
            "ping" => ok(id, json!({})),
            "tools/list" => ok(id, json!({ "tools": tools() })),
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or_default();
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                match call(&app, name, &args, client.clone()) {
                    Ok(text) => ok(id, json!({ "content": [{ "type": "text", "text": text }] })),
                    Err(e) => ok(
                        id,
                        json!({ "content": [{ "type": "text", "text": format!("crosscheck: {e:#}") }], "isError": true }),
                    ),
                }
            }
            other => error(id, -32601, &format!("method not found: {other}")),
        };
        write(&mut stdout, &resp);
    }
    Ok(())
}

fn call(app: &App, name: &str, a: &Value, client: Option<String>) -> Result<String> {
    let s = |k: &str| {
        a.get(k)
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|v| !v.trim().is_empty())
    };
    let b = |k: &str| a.get(k).and_then(Value::as_bool).unwrap_or(false);
    let cwd = match s("cwd") {
        Some(c) => PathBuf::from(c),
        None => std::env::current_dir()?,
    };
    let target = Target {
        cwd,
        with: s("with").map(|h| Harness::parse(&h)).transpose()?,
        model: s("model"),
        mcp_client: client,
    };
    match name {
        "consult" => {
            let brief = s("brief").context("'brief' is required")?;
            let o = consult::consult(app, &target, &brief, s("thread").as_deref())?;
            Ok(if o.can_continue {
                format!("{}\n\n(To reply, call consult again with thread=\"{}\". When aligned, summarize the agreed plan for the user.)", o.text, o.thread_id)
            } else {
                o.text
            })
        }
        "review" => review::review(
            app,
            &target,
            &review::ReviewArgs {
                base: s("base"),
                brutal: b("brutal"),
                fresh: b("fresh"),
            },
        ),
        "pr_review" => pr::pr(
            app,
            &target,
            &pr::PrArgs {
                pr: s("pr").context("'pr' is required")?,
                post: b("post"),
                stamp: b("stamp"),
                fresh: b("fresh"),
                brutal: b("brutal"),
            },
        ),
        "show" => show::show(app, &s("id").context("'id' is required")?),
        other => anyhow::bail!("unknown tool '{other}'"),
    }
}

fn tools() -> Value {
    let reviewer_props = json!({
        "with": { "type": "string", "enum": ["claude", "codex", "pi"], "description": "Reviewer harness. Default: the other model family from yours (Claude→Codex, Codex→Claude). Only set when the user asks." },
        "model": { "type": "string", "description": "Exact reviewer model. Only set when the user asks." },
        "cwd": { "type": "string", "description": "Your current working directory or worktree (absolute path)." }
    });
    let with_reviewer = |mut props: Value| {
        props
            .as_object_mut()
            .unwrap()
            .extend(reviewer_props.as_object().unwrap().clone());
        props
    };
    json!([
        {
            "name": "consult",
            "description": "Get a second opinion from another AI coding agent, like bouncing ideas off a coworker. Use it before building something new: send your understanding, findings and plan as `brief`. The reviewer reads the user's own recent messages and the code, then replies with a VERDICT (AGREE / AGREE WITH CHANGES / DISAGREE / NEED INFO) and a few points. Reply with `thread` to iterate until AGREE or an OPEN QUESTION only the user can answer. Then give the user a short summary of the agreed plan. Can take a few minutes.",
            "inputSchema": { "type": "object", "properties": with_reviewer(json!({
                "brief": { "type": "string", "description": "What we're doing and why, what you found (with file paths), the plan, and what you're unsure about. On follow-ups: your response to the reviewer's points." },
                "thread": { "type": "string", "description": "Thread id from a previous consult reply, to continue that conversation." }
            })), "required": ["brief"] }
        },
        {
            "name": "review",
            "description": "Second-opinion review of the current branch (committed and uncommitted changes vs the base branch). Default is a sanity + maintainability review; brutal=true hunts for bugs, edge cases and security issues. Calling it again after fixes rechecks earlier findings (resolved / open / needs recheck / needs judgment) and reviews only the new changes. Can take several minutes.",
            "inputSchema": { "type": "object", "properties": with_reviewer(json!({
                "brutal": { "type": "boolean", "description": "Adversarial bug hunt instead of sanity + maintainability." },
                "base": { "type": "string", "description": "Base ref (default origin/HEAD)." },
                "fresh": { "type": "boolean", "description": "Start a new review instead of rechecking the last one." }
            })) }
        },
        {
            "name": "pr_review",
            "description": "Review a teammate's GitHub PR: plain-English summary of what it does, risk, findings sized to the PR, and Stamp: yes/no. Draft by default. Set post=true only when the user asked to post; stamp=true approves and is refused while blocker/major findings are open. Calling again after the author pushes rechecks. Can take several minutes.",
            "inputSchema": { "type": "object", "properties": with_reviewer(json!({
                "pr": { "type": "string", "description": "PR URL, owner/repo#N, or a number in the current repo." },
                "post": { "type": "boolean", "description": "Post the review to GitHub (inline comments + summary)." },
                "stamp": { "type": "boolean", "description": "Approve the PR when posting." },
                "brutal": { "type": "boolean", "description": "Adversarial bug hunt." },
                "fresh": { "type": "boolean", "description": "Start a new review instead of rechecking." }
            })), "required": ["pr"] }
        },
        {
            "name": "show",
            "description": "Full details of a crosscheck thread: the whole consult conversation, or every finding with evidence and status.",
            "inputSchema": { "type": "object", "properties": { "id": { "type": "string", "description": "Thread id (or unique prefix)." } }, "required": ["id"] }
        }
    ])
}

fn ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn write(out: &mut impl Write, msg: &Value) {
    let _ = writeln!(out, "{msg}");
    let _ = out.flush();
}
