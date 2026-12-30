# Kravn core: guide for agents

The code shared by the desktop app, the editor extension and the browser extension. The
rules in `../kravn-code/AGENTS.md` (limits, languages, shared files, testing with care)
apply here too.

## Structure

- `crates/kravn-core`: the agent and the program that talks to Claude Code, Codex and
  Ollama. The first line of each file says what it is for.
- `crates/kravn-panel`: the chat panel (Leptos, WebAssembly), the same on every screen.
- `crates/kravn-protocol`: the messages between them, one JSON per line.
- `crates/kravn-say`: translations for the Rust code.
- `crates/kravn-connectors`: Jira, Google Cloud, Teams and the other integrations, shared with
  the gateway (`../kravn-mcp`). Read `docs/connectors.md` before changing one.
- `web/`: the panel's styles and startup. `theme.css` gives the editor's colors to the
  screens that are not an editor.
- `locales/`: the thirteen languages of the three screens.
- `docs/`: one file per topic. Start with `architecture.md` and `agent.md`.

## Rules

- A change here reaches the three screens. Build and test all of them.
- A change in a connector also reaches the gateway, which takes a fixed commit of this
  repository.
- Nothing specific to one screen goes here. The panel asks for it with a message, and each
  screen answers in its own way.
- Two screens can show the same conversation: whatever one of them changes has to reach
  the others as an event.

## Commands

- Tests: `cargo test --workspace`
- Languages: `python3 scripts/i18n/check.py`
- Build: `scripts/build.sh`. Then build each screen with its own `scripts/build.sh`.
