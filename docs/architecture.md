# Architecture

```
Screen: kravn-local (app), kravn-code (editor) or kravn-extension (browser)
 ├ panel        crates/kravn-panel   the chat, the same on every screen (Leptos, WebAssembly)
 └ host         each one's own       windows, commands, notices, comparisons
        │ one JSON per line; messages in crates/kravn-protocol
        ▼
 agent          kravn-core agent     one for all: keeps the screens together
        ▼
 worker         kravn-core work      one per screen: models, tools and history
```

How the agent works: [`agent.md`](agent.md). The panel does not know the providers: it receives the same events from all of them.

## The core

| Files | What they do |
|---|---|
| `agent.rs` | The agent, and how a screen connects to it |
| `hub.rs` | Hands out the requests among the open conversations |
| `providers/` | `claude`, `codex` (also Ollama models with tools), `antigravity` and `chat_only` |
| `detect.rs`, `login.rs` | What is installed, with which account, and signing in |
| `plans.rs` | What was used of each paid plan |
| `context.rs`, `rules.rs`, `skills.rs`, `mcp.rs`, `memory.rs`, `import.rs` | What a model receives when it starts |
| `agents.rs`, `host.rs` | Agents, and the MCP server that gives them to the models |
| `history.rs`, `outside.rs`, `peers.rs` | Saved, imported and simultaneous conversations |
| `guard.rs` | Permissions and hooks for GPT, Antigravity and local models |
| `snapshots.rs`, `worktree.rs` | Undo and separate copies |

## Engines

| Models | Engine | Why |
|---|---|---|
| Claude | The official `claude`, unmodified | Brings all its behavior and uses the plan in a permitted way |
| GPT | The official `codex app-server` | The same reason |
| Google Antigravity | The official `agy acp` (Agent Client Protocol) | The same reason |
| Local, with tools | Codex's open engine, included in Kravn | Rust, Apache 2.0, with tools, MCP and permissions |
| Local, chat only | Ollama directly | They don't accept tools |

One engine of our own for every model was ruled out: it would use the plans outside
their official programs, or need paid API access.

`scripts/build.sh` downloads the Codex engine, at a pinned version, to `vendor/`.
`target/`, `dist/` and `vendor/` can be generated again at any time.

## What a model receives

Kravn delivers only what the model's own program doesn't load:

- **Claude:** extra system text, MCP servers and skills through its public options.
- **GPT:** instructions and MCP servers through the app-server.
- **Antigravity:** instructions and MCP servers when the session opens. It already reads the
  root `AGENTS.md` and `GEMINI.md`.
- **Local:** the context goes in the first request, with the rules at the end.

## Lessons

Each of these cost time. Check them before changing the related code.

- Claude Code didn't send the root `AGENTS.md` when there was also a `CLAUDE.md`.
  Kravn sends both.
- Codex only sent the root `AGENTS.md`: no `CLAUDE.md`, no `.claude/rules` and none of
  the test skills.
- Ollama drops messages with the `developer` role.
- A small local model follows best what is closest to the request. If a skill comes
  after the request, it answers the skill: Kravn puts the request last.
- Codex reorders the `PATH`. To respect the project's Python, it needs
  `allow_login_shell=false` and the variables passed separately.
- Codex receives the MCP servers when the conversation opens. Adding one later means
  connecting again. Claude restarts and resumes when its configuration changes.
- Antigravity asks before each action even if a hook allowed it, so Kravn answers for the
  rule. If a hook fails, Antigravity goes on: Kravn checks the rules again when it asks.
- A second request sent to Antigravity while it works ends the first one and goes on with
  both: the first end is not the end of the answer.
- Restarting the core loses the last request. After a sign-in, it restarts only if
  there is nothing to repeat.
