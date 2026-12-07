# crosscheck — PRD

**Goal:** a second frontier model at every step, without me relaying messages between panes.

**Shape:** CLI + MCP server. Model- and harness-agnostic. Reviewer runs headless and read-only.

## Reviewer choice
- Default: the *other* model family from the one I'm using.
  Claude Code → Codex · Codex → Claude · Pi → opposite of Pi's current model.
- Caller detected from the process tree (nearest harness ancestor); Pi's model read from its session.
- Override: `--with codex|claude|pi`, `--model <name>`, or config. Same-family override runs with a warning.
- One adapter per harness (headless command, read-only flags, output parsing).

## Modes
1. **consult** — coworker second opinion. Caller sends a brief; reviewer pushes back, verifies against code.
   Threads continue (`--thread`) until AGREE or an open question for me. Round cap.
   Reviewer sees my own words (from sessiongrep) before the caller's framing.
2. **review** — my own branch/PR. Default: sanity + maintainability. `--brutal`: bugs, edge cases, security.
   Findings saved per repo/branch/commit. Running again after new commits = recheck:
   each finding resolved / open / needs recheck / needs judgment, plus review of the new diff.
3. **pr <url>** — teammates' PRs. Plain-English summary, review sized to the PR.
   Draft by default; `--post` posts inline comments + summary via gh; `--stamp` approves.
   Re-run after their push → recheck + "Stamp: yes/no".

## Rules
- Reviewer never edits, commits, pushes, deploys, or logs in.
- Cited file:line checked against the reviewed commit before I see it.
- Output short by default; details on request (`crosscheck show`).

## Not in v1
Running tests in a sandbox · multi-reviewer councils · open source.
