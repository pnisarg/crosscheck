//! Prompt templates. Kept in one place so the reviewer's contract is easy to tune.

pub const RULES: &str = "Ground rules:
- Read-only. Do not edit or create files, commit, push, deploy, publish, log in, or start long-running jobs. Reading code and read-only commands (git log/diff/show/blame, rg, ls) are fine.
- Verify before you assert. Check claims against the code and cite file:line. If you couldn't verify something, say so plainly.
- Think independently. Don't agree to be agreeable; don't invent problems to look useful.
- Don't use crosscheck yourself.";

pub struct Ctx<'a> {
    pub caller: &'a str,
    pub cwd: &'a str,
    pub git: Option<String>,
    pub intent: Option<&'a str>,
}

fn header(ctx: &Ctx) -> String {
    let mut s = format!("Working directory: {}", ctx.cwd);
    if let Some(g) = &ctx.git {
        s.push_str(&format!(" ({g})"));
    }
    s.push_str("\n\n## What the user asked (their own words, most recent last)\n");
    s.push_str(ctx.intent.unwrap_or("(not available)"));
    s
}

pub fn consult_first(ctx: &Ctx, brief: &str) -> String {
    format!(
        "You are a senior engineer giving a second opinion to a coworker. The coworker is {caller}, an AI coding agent working for the user. They want to get on the same page with you before building.

{RULES}

{header}

## Brief from {caller}
{brief}

## How to reply
Talk like a coworker: direct, concrete, short. Max 150 words.
First line exactly: VERDICT: AGREE | AGREE WITH CHANGES | DISAGREE | NEED INFO
Then at most 5 bullets with the points that matter most (mistakes, risks, simpler alternatives). Cite file:line for code claims.
If something can only be decided by the user, end with one line: OPEN QUESTION: <question>",
        caller = ctx.caller,
        header = header(ctx),
    )
}

pub fn consult_followup(caller: &str, brief: &str) -> String {
    format!(
        "Reply from {caller}:
{brief}

Same rules and reply format as before: VERDICT line, at most 5 bullets, optional OPEN QUESTION, max 150 words. If you're now aligned, say VERDICT: AGREE and list the final agreed points."
    )
}

/// Used when the reviewer's session can't be resumed: replay the thread so far.
pub fn consult_replay(
    first_prompt: &str,
    history: &[(String, String)],
    brief: &str,
    caller: &str,
) -> String {
    let mut s = String::from(first_prompt);
    s.push_str("\n\n## Conversation so far\n");
    for (role, content) in history {
        s.push_str(&format!("\n[{role}]\n{content}\n"));
    }
    s.push_str(&format!(
        "\n## Latest reply from {caller}\n{brief}\n\nReply in the same format."
    ));
    s
}

pub const FINDING_SHAPE: &str = r#"{"severity": "blocker|major|minor|nit", "title": "<short>", "file": "<repo-relative path or null>", "line": <number or null>, "failure": "<what goes wrong, when>", "evidence": "<how you know: code you read, command you ran>", "fix": "<what would resolve it>"}"#;

pub struct ReviewSpec {
    pub brutal: bool,
    pub small: bool,
    pub changed_lines: u64,
}

fn mode_text(spec: &ReviewSpec) -> String {
    let mut s = if spec.brutal {
        "Brutal review. Hunt for real bugs: logic errors, edge cases, races, error handling, security, data loss, backwards-compatibility breaks. Be adversarial, but every finding must be real and evidenced.".to_string()
    } else {
        "Sanity + maintainability review. Look for: things that are clearly wrong, missing or broken tests, dead code, confusing names or structure, needless complexity or over-engineering, and things that will be painful to maintain. Skip nits a formatter or linter would catch.".to_string()
    };
    s.push_str(&format!("\nSize: {} changed lines.", spec.changed_lines));
    if spec.small {
        s.push_str(" This is a small change: report only blocker or major findings, and don't suggest new abstractions.");
    } else {
        s.push_str(" Don't suggest abstractions or refactors the change doesn't need.");
    }
    s
}

pub fn review(ctx: &Ctx, spec: &ReviewSpec, range: &str, diff: &str, truncated: bool) -> String {
    format!(
        "You are a second reviewer on a code change. The author is {caller}.

{RULES}

{header}

## Review
{mode}
Change under review: {range}. The diff is below{trunc}; read surrounding code as needed.

```diff
{diff}
```

## How to reply
Reply with ONLY a JSON object, no prose around it:
{{\"summary\": \"<1-2 plain-English sentences on overall state>\", \"findings\": [{shape}]}}
An empty findings list is fine. Don't pad. Order by severity.",
        caller = ctx.caller,
        header = header(ctx),
        mode = mode_text(spec),
        trunc = if truncated {
            " (truncated; run git diff yourself for the rest)"
        } else {
            ""
        },
        shape = FINDING_SHAPE,
    )
}

pub fn recheck(
    ctx: &Ctx,
    spec: &ReviewSpec,
    range: &str,
    open: &str,
    diff: &str,
    truncated: bool,
) -> String {
    format!(
        "You are a second reviewer re-checking a code change after new commits. The author is {caller}.

{RULES}

{header}

## Findings still open from the last review
{open}

## New changes since the last review: {range}{trunc}
```diff
{diff}
```

## What to do
1. For each open finding, decide its status from the code as it is now:
   - resolved: the code now prevents the failure (say how, cite file:line)
   - open: it still fails
   - needs_recheck: the code moved or changed so much you can't tell
   - needs_judgment: it depends on a fact or decision only the user can supply (name it)
   - withdrawn: the original finding was wrong (say why)
   The author saying \"fixed\" is not evidence. If there are no new changes, re-examine the findings against the current code.
2. Review the new changes for new problems. {mode}

## How to reply
Reply with ONLY a JSON object, no prose around it:
{{\"summary\": \"<1-2 plain-English sentences>\", \"updates\": [{{\"id\": \"F1\", \"status\": \"resolved|open|needs_recheck|needs_judgment|withdrawn\", \"note\": \"<one line, cite file:line>\"}}], \"new_findings\": [{shape}]}}",
        caller = ctx.caller,
        header = header(ctx),
        mode = mode_text(spec),
        trunc = if truncated { " (truncated; run git diff yourself for the rest)" } else { "" },
        shape = FINDING_SHAPE,
    )
}

pub struct PrInfo<'a> {
    pub url: &'a str,
    pub title: &'a str,
    pub author: &'a str,
    pub body: &'a str,
    pub base: &'a str,
    pub head_sha: &'a str,
    pub local_checkout: Option<&'a str>,
}

pub fn pr_review(pr: &PrInfo, spec: &ReviewSpec, diff: &str, truncated: bool) -> String {
    let checkout = match pr.local_checkout {
        Some(dir) => format!(
            "A local checkout is at {dir}; the PR head is fetched there, so you can read files at the PR head with `git show {sha}:<path>`. The working tree itself may be on a different commit.",
            sha = pr.head_sha
        ),
        None => "There's no local checkout; the diff below is all you have.".to_string(),
    };
    format!(
        "You are reviewing a teammate's pull request for the user.

{RULES}

## Pull request
{url} — \"{title}\" by {author}, into {base}, head {sha}.
{checkout}

Description:
{body}

## Review
{mode}

```diff
{diff}
```{trunc}

## How to reply
Reply with ONLY a JSON object, no prose around it:
{{\"summary\": \"<what this PR does and why, in 2-3 very simple sentences a non-expert could follow>\", \"risk\": \"low|medium|high\", \"findings\": [{shape}]}}
Use paths relative to the repo root and line numbers on the new side of the diff. An empty findings list is fine.",
        url = pr.url,
        title = pr.title,
        author = pr.author,
        base = pr.base,
        sha = pr.head_sha,
        body = if pr.body.trim().is_empty() { "(none)" } else { pr.body },
        mode = mode_text(spec),
        trunc = if truncated { "\n(diff truncated)" } else { "" },
        shape = FINDING_SHAPE,
    )
}

pub fn pr_recheck(
    pr: &PrInfo,
    spec: &ReviewSpec,
    open: &str,
    range: &str,
    diff: &str,
    truncated: bool,
) -> String {
    format!(
        "You are re-checking a teammate's pull request after they pushed new commits.

{RULES}

## Pull request
{url} — \"{title}\" by {author}, head now {sha}.

## Findings still open from your last review
{open}

## New changes since your last review ({range}){trunc}
```diff
{diff}
```

## What to do
1. For each open finding: resolved (cite how) | open | needs_recheck | needs_judgment (name the missing fact) | withdrawn (the original finding was wrong; say why). The author saying \"fixed\" is not evidence.
2. Review the new changes for new problems. {mode}

## How to reply
Reply with ONLY a JSON object, no prose around it:
{{\"summary\": \"<1-2 simple sentences on what changed>\", \"updates\": [{{\"id\": \"F1\", \"status\": \"resolved|open|needs_recheck|needs_judgment|withdrawn\", \"note\": \"<one line>\"}}], \"new_findings\": [{shape}]}}",
        url = pr.url,
        title = pr.title,
        author = pr.author,
        sha = pr.head_sha,
        mode = mode_text(spec),
        trunc = if truncated { " (truncated)" } else { "" },
        shape = FINDING_SHAPE,
    )
}
