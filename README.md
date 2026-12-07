# crosscheck

Second opinions from another agent, without relaying messages between panes. See [PRD.md](PRD.md).

The reviewer defaults to the *other* model family: Claude Code → Codex, Codex → Claude, Pi → opposite of Pi's current model. It runs headless and read-only.

## Use

```bash
crosscheck consult "plan / findings / question"     # coworker second opinion
crosscheck consult -t cc-1a2b3c "my reply"           # continue the thread
crosscheck review [--brutal]                         # your branch; run again after fixes = recheck
crosscheck pr <url> [--post [--stamp]]               # teammate PR; draft unless --post
crosscheck show <id> · crosscheck list · crosscheck who
```

Override the reviewer with `--with claude|codex|pi` or `--model <name>` (e.g. `--model gpt-6.1-sol`, `--model openai-codex/gpt-6-astra` for Pi).

## Install

```bash
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/pnisarg/crosscheck/releases/latest/download/crosscheck-installer.sh | sh
```

Installs to `~/.cargo/bin`. Or build from source: `cargo install --locked --git https://github.com/pnisarg/crosscheck`.

Then:

```bash
claude mcp add --scope user crosscheck -- crosscheck mcp
codex mcp add crosscheck -- crosscheck mcp
```

Codex needs a longer MCP tool timeout (reviews take minutes). In `~/.codex/config.toml`:

```toml
[mcp_servers.crosscheck]
tool_timeout_sec = 1200
```

From Codex, call crosscheck through MCP, not the shell tool: the shell sandbox has no network.

`/consult` skill (writes the brief for you, iterates until agreement, reports the plan):

```bash
for d in ~/.claude/skills ~/.codex/skills ~/.pi/agent/skills; do ln -s /path/to/crosscheck/skills/consult "$d/consult"; done
```

## Config (optional)

`~/.config/crosscheck/config.toml`:

```toml
[reviewer]
for_claude = "codex"   # who reviews when you're on a Claude model
for_gpt = "claude"     # ... on a GPT model
fallback = "codex"     # caller not detected (plain terminal)

[models]               # default model per reviewer harness
codex = "gpt-6.1-sol"

[efforts]              # reasoning effort per reviewer harness
codex = "xhigh"        # codex: model_reasoning_effort · claude: --effort · pi: --thinking

[limits]
max_rounds = 4
timeout_secs = 1200
small_change_lines = 80   # smaller PRs only get blocker/major findings
```

Data lives in `~/.local/share/crosscheck/` (SQLite + per-run logs under `runs/`).
