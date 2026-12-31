# Permissions and hooks

You choose the mode at the bottom right:

| Mode | What it does |
|---|---|
| Ask | Asks before editing and running commands |
| Accept edits | Edits without asking; asks for the rest |
| Plan | Doesn't change anything: it proposes |
| Automatic | Does what is safe and asks about the rest. With a local model it works like "Accept edits" |
| No permissions | Doesn't ask. Only if you choose it |

A change applies at once, even in the middle of a response: Kravn approves what was waiting
and no longer needs a question. The exception is choosing a stricter mode while GPT or a
local model is responding: Codex can't change that, so it applies from your next message and
the chat says so.

## Claude Code's rules, for every model

The permissions (`allow`, `ask`, `deny`) and the hooks in `.claude/settings.json` also
apply to GPT, Antigravity and local models. From `~/.claude/settings.json` Kravn takes the permissions,
not the hooks.

They help, but they are not a complete barrier: a command can reach a file in a way the
rule doesn't recognize. If the rules can't be read, the action is refused.

Only `command` hooks are supported. The text a hook adds may not reach some local models.
With Antigravity, the hooks for the end of the answer (`Stop`), of an agent (`SubagentStop`)
and for a summary (`PreCompact`) don't run.

## Commands in a terminal the user sees

With **Use the computer**, a command that Kravn types in the Terminal follows the same rules
and hooks. What no rule allows is asked, except in "No permissions". In a chat without a
project, which forbids every command, only the user's own rules count and each command is
asked. The other permissions are in `../../kravn-computer/README.md`.

## How it works inside

`Request::Mode` carries the change. Claude Code switches live, except to "No permissions",
which it only accepts at start: until the next message, Kravn answers its requests. Codex
keeps the policy the response started with, so Kravn answers for it too. Neither skips the
user's `ask` and `deny` rules.

`guard.rs` translates the rules. Codex, Antigravity and the local engine call `kravn-core hook` at each
step. Kravn adds that hook only to the process it starts and confirms only that hook to
Codex: it never turns on hooks the user hasn't reviewed. Antigravity receives it in a temporary
folder, so the user's own configuration is not touched.
