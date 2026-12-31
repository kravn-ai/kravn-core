# Security model

- **Your credentials stay with each official program.** Kravn never reads, copies or
  stores them.
- **Keys in MCP configurations are not shown.** They are passed through a private
  temporary file.
- **Your conversations stay on your computer,** readable only by you. What you send to a
  model reaches its provider, unless it is local.
- **Nothing skips your permissions** unless you choose "No permissions". Another session's
  message never approves anything: [`permissions.md`](permissions.md).
- **The journal stays out of git** by default: [`memory.md`](memory.md).

## What Kravn doesn't do

- Copy code from the Anthropic, OpenAI or Google extensions, or decompile Claude Code.
- Pretend to be another client to unlock models.
- Turn an official program into a proxy for its models.

## Before selling or listing it in a store

The source code is public. This legal review is still pending, and comes before selling Kravn
or listing it in a store:

- Confirm with Anthropic that this use of Claude Code is allowed, and review the clause
  about competing products.
- Review the terms of the ChatGPT and Google Antigravity accounts.
- Keep the license and notices of the Codex engine (Apache 2.0).
