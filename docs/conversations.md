# Conversations

They are saved on their own, and each window goes back to its own when you reopen the
editor. The earlier ones are under the clock, or with `/resume`. You can rename, group,
duplicate, archive and delete them, and search what was said inside. Those you don't use
for 14 days are archived (`archiveAfterDays`; 0 turns it off).

They are kept in `chats/<project>/`, inside Kravn's folder (see [systems.md](systems.md)), outside
the project. **That folder depends on the project's path:** if you move the project, its
conversations stop appearing in the list. They are not deleted.

## Importing from Claude Code or Codex

`/import` shows the sessions you had in this project outside Kravn. Each one opens in a
new tab with the whole conversation, and the original doesn't change.

- With the same provider, it continues from a copy of the original session.
- With another model, it receives the last part and the path to the whole conversation.
- Kravn suggests saving to memory what matters and isn't in the markdown files.

What you say later in the original session is not added: import it again. Antigravity's sessions
can't be imported yet.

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

## Sharing out the work

For large requests, the model is asked to split what does not depend on another part and
takes several minutes. It decides; you do not have to ask for it.

| Model | Opens agents | Hands work to other sessions |
|---|---|---|
| Claude | Yes, with its own `Agent` tool, in the background | Yes |
| GPT | Yes, with Codex's agents | Yes |
| Google Antigravity | Yes, with its own agents | Yes |
| Local models with tools | No: two at once on the same computer are slower | Yes |

- Each agent has one line in the chat, with its steps inside, while it works.
- The button next to the model shows how many agents are working. Its list has each agent
  of the current request, with its last step and whether it finished, and the other open
  sessions of the project. Choose one to go to it. Claude Code sessions outside Kravn are
  listed too, but cannot be opened from here.
- If Claude's agents are cut because the program that ran them closed, the next message says
  so: the model is told which ones, so it does not wait for them, and the chat and the list
  show them as not done. It can resume them where they were.
- The request is not marked as completed until Claude's agents finish. Those GPT did not
  wait for are stopped, because nobody would read their result.
- Codex opens agents only when asked, unless `multi_agent_mode_hint_text` says otherwise.
  Kravn sets it for its own conversations and does not touch your Codex settings.
- Agents use your plan. For small tasks the model works alone, which is also faster.

## Several sessions at once

The open conversations of a project see each other and exchange messages, with any model
except chat-only ones. They use `ListAgents` and `SendMessage`, the same names as in
Claude Code.

- A saved conversation joins as soon as a screen shows it, for example when you reopen the
  editor. It costs nothing: the model's program starts only when someone writes to it. In
  VS Code, a restored tab joins when you click it, because the editor loads it then.
- With each request, the model is told which other sessions are open, if that changed.
- A session woken by another works with the stricter permissions of the two.
- If two change the same file within 30 minutes, Kravn tells both. It doesn't stop them.
- A message from another session never approves permissions.
- A session can be woken by others up to 10 times in a row without you writing.
- Claude Code sessions outside Kravn appear in the list, but only Claude can write to
  them.
