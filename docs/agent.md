# The agent

One background program that every screen connects to: the desktop app, each editor window
and the browser panel. It is what lets two screens show the same conversation, and what
keeps the work going when a screen closes.

```
Kravn.app ─┐                                ┌─ worker of the app
VS Code   ─┼─ kravn-core ── agent.sock ── agent ─┼─ worker of the editor
Chrome    ─┘   (relay)                      └─ worker of the browser
```

## Who does what

| Program | What it does |
|---|---|
| `kravn-core` with no arguments | The screen's side: passes its messages to the agent. Starts the agent if it is not running |
| `kravn-core agent` | Routes messages. It does not talk to models or read projects |
| `kravn-core work` | The worker: hub, models, tools and history. One for each screen, with that screen's own environment |
| `kravn-core version` | Prints the build number, for the app, which is compiled separately |

The agent is small on purpose. A failure in a model's program stays in its worker, and each
project keeps its own `PATH` and Python.

## Rules it follows

- **A conversation has one owner.** The first screen that opens it lends its worker. The
  others get the same events, and their messages go to that worker.
- **What is on a screen can be found.** After showing a saved conversation, the screen sends
  `ready`, and the other sessions of the project see it. If the agent is replaced, it is
  sent again.
- **Whoever arrives late sees everything.** The owner answers `open_chat` with the whole
  conversation, the steps in progress and the pending permissions.
- **A permission waits.** With no screen open nobody refuses it: it is there when you come
  back. The desktop app also notifies. Answering on one screen removes it from the others.
- **An idle conversation closes** 60 seconds after the last screen leaves it. Its history
  stays on disk.
- **The newest one serves.** Each build has a number. If a newer screen connects, the old
  agent stops accepting, lets the current work finish and leaves. A screen must introduce
  itself with the number of the `kravn-core` it would start, never with its own: with a
  higher number it would replace the agent forever.

## When something fails

- **The agent dies:** the screens start another one and connect again. Workers finish what
  they were doing and save it. The agent confirms each line (`got`), so a message sent at
  that moment is sent again.
- **The agent can't start:** the screen works on its own, as before the agent existed.
  Conversations are not shared, but nothing stops working.
- **The computer turns off:** the history is on disk; the response in progress is cut.

## Files

In Kravn's folder (see [systems.md](systems.md)): `agent.sock` (only the user can connect),
`agent.lock` (so there is only one), `agent.pid` and `agent.log`. On Windows, `agent.sock` is a
text file with the name of a pipe. A socket's path can't be longer than
104 characters: tests use a short temporary `HOME` in `/tmp`.
