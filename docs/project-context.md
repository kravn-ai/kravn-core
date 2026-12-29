# Project context

Everything lives in `.kravn/` and works with any model. A project is complete without
ever having used Claude Code or Codex.

| File | What it is for |
|---|---|
| `AGENTS.md` | General rules. The recommended place: almost every tool reads it |
| `.kravn/rules/*.md` | More rules. With `paths:` in the header, only for those files |
| `.kravn/skills/<name>/SKILL.md` | Skills |
| `.kravn/commands/<name>.md` | `/` commands |
| `.kravn/agents/<name>.md` | Agents, each with its own model |
| `.kravn/mcp.json` | MCP servers, with `${VARIABLE}` for the keys |
| `.kravn/memory/` | Memory: [`memory.md`](memory.md) |

The same folders in `~/.kravn/` apply to all your projects, except the memory.

`/init`, `/add-mcp`, `/new-skill`, `/new-command`, `/new-agent` and `/remember` create
these files for you.

## Files for reading

What is in `.kravn/files/` is material for the conversations of that folder. Every model
gets the `ReadProjectFile` tool, from the `kravn_agents` server, while there is something
in it. It reads text, PDF and Word, in pages, and only from there. The projects in Chat of
the desktop app use it, since the terminal is forbidden in them.

## What other tools left

Kravn also reads the rules, skills and MCP servers of the other tools and gives them to
every model, including local ones.

When it opens a project, it copies to `.kravn/` the agents, skills, commands, rules and
MCP servers found in the **project's** `.claude`, `.codex` and similar folders:

- The originals are not touched. Personal folders such as `~/.claude` are read, not
  copied.
- `model: sonnet` becomes `model: claude/sonnet`.
- A copy you edit wins. One you don't edit follows the original.
- What git ignores stays ignored. An ignored MCP file is not copied, because it can
  hold keys. Permissions and hooks are not copied.

If two MCP servers have the same name, Kravn's wins. One rejected in Claude Code is not
turned on elsewhere.

## Agents

Any model can call an agent that uses another provider's model. Each agent works apart,
with the conversation's permission mode, and returns its result. An agent can't call
other agents through Kravn.
