---
name: consult
description: Get a second opinion from another frontier model (via crosscheck) on what we're about to build, iterate until you agree, then give the user the agreed plan. Use when the user runs /consult or says "consult Codex/Claude", "get a second opinion", or "check with the other model".
argument-hint: "[topic] [with codex|claude|pi] [model <name>]"
---

# Consult

The user wants a second opinion from another model before building. Do the legwork: work out what we're deciding, write a strong brief, run the conversation with the reviewer, and come back with an agreed plan.

The user's topic is whatever they wrote with the command: $ARGUMENTS
If that's empty (or literally `$ARGUMENTS`), infer the topic from the conversation.

## 1. Do your homework first
- Work out the decision on the table from the conversation and the user's own words. If it's genuinely unclear, ask one short question before consulting.
- Read the relevant code. Don't send the reviewer a guess you could have checked yourself.
- Form your own view: findings, the plan, alternatives you rejected and why, and what you're unsure about.

## 2. Write the brief
Concise (roughly 150–400 words), structured:
- **Goal**: what the user wants, in their words where possible.
- **Context**: repo, files, constraints. Cite paths and file:line.
- **Findings**: what you verified, and how.
- **Plan**: numbered steps.
- **Unsure about**: the 1–3 things you most want challenged.

Don't oversell the plan; leave the reviewer room to disagree.

## 3. Consult
- Call the crosscheck `consult` tool with the brief, and `cwd` set to the directory or worktree you're working in. If the tool isn't available, run `crosscheck consult -C <dir> -f <brief-file>` and continue with `-t <thread>`.
- Leave the reviewer choice to crosscheck (it picks the other model family) unless the user named a harness or model; then pass `with` / `model`.
- Read each reply critically. Verify factual claims (file:line, PR state, behavior) before accepting them. Concede when the reviewer is right; push back with evidence when it's wrong.
- Reply on the same `thread` until VERDICT: AGREE, an OPEN QUESTION only the user can answer, or the round limit. Each reply: what you accept, what you reject and why, and the updated plan.

## 4. Report back (short)
- Reviewer, verdict, thread id
- Agreed plan in 5 bullets or fewer
- What changed because of the review (1–2 bullets), if anything
- The open question for the user, if any

Then stop and wait for the user's go-ahead before building.
