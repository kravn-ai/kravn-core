# Conversations

They are saved on their own, and each window goes back to its own when you reopen the
editor. The earlier ones are under the clock, or with `/resume`. You can rename, group,
duplicate, archive and delete them, and search what was said inside. Those you don't use
for 14 days are archived (`archiveAfterDays`; 0 turns it off).

They are kept in `~/Library/Application Support/Kravn Code/chats/<project>/`, outside the
project. **That folder depends on the project's path:** if you move the project, its
conversations stop appearing in the list. They are not deleted.

## Importing from Claude Code or Codex

`/import` shows the sessions you had in this project outside Kravn. Each one opens in a
new tab with the whole conversation, and the original doesn't change.

- With the same provider, it continues from a copy of the original session.
- With another model, it receives the last part and the path to the whole conversation.
- Kravn suggests saving to memory what matters and isn't in the markdown files.

What you say later in the original session is not added: import it again.

## While it works

- You can write without waiting. Esc stops it.
- The percentage shows how much of the conversation's memory is used. `/compact`
  summarizes to make room, with any model. The conversation stays visible.
- **Ask on the side** uses everything said so far, leaves no trace and changes no files.
- Claude and GPT suggest the next message. Local models don't: it would slow them down.
- If you close the window, the work goes on in the background. If it needs your permission,
  it waits until you open the conversation, on any screen. The desktop app notifies you.
- The same conversation can be open in the editor, the app and the browser. What you write
  or allow on one shows on the others: [`agent.md`](agent.md).

## Several sessions at once

The open conversations of a project see each other and exchange messages, with any model
except chat-only ones. They use `ListAgents` and `SendMessage`, the same names as in
Claude Code.

- If two change the same file within 30 minutes, Kravn tells both. It doesn't stop them.
- A message from another session never approves permissions.
- A session can be woken by others up to 10 times in a row without you writing.
- Claude Code sessions outside Kravn appear in the list, but only Claude can write to
  them.
