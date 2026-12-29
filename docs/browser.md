# Browser (proposal)

**Status: first version built** in the sibling folder `kravn-extension`, as a separate MCP
server. Kravn Code uses the browser through it, and the browser's side panel has a chat about
the page, without a project. Its `docs/design.md` says how it works. Not done yet from this proposal: `@browser`,
loading the tools only when needed, and permissions in the chat.

A Kravn conversation could use the browser, as Claude Code does with Claude in Chrome, but
with any model and with the sessions you already have open.

## Why our own extension

| Option | Result |
|---|---|
| Claude in Chrome (`claude --chrome`) | Tried: it connects to Brave when Claude is launched the way Kravn does. Only for Claude, and needs an Anthropic plan |
| ChatGPT's extension | Tried: GPT didn't receive its tools from Kravn. We found no documented way to use it outside the app |
| Playwright MCP (Microsoft, Apache 2.0) | Any model. Needs its own extension to use your browser; without it, it opens a separate window. Its code accepts Brave, but we didn't try it |
| **Our own** | One for every model, with no other company in between. More work |

## How it would work

```
"Kravn" extension (Chrome, Brave, Edge…)
        │ the browser's native messaging
        ▼
kravn-core, on the same computer
        │ the conversation's MCP server
        ▼
Claude, GPT or a local model
```

- **In the chat:** `@browser go to localhost:3000 and check for errors`. You could also
  choose a tab that is already open.
- **It can** open tabs, read the page, click, type, take screenshots, and see the console
  and the network.
- **Tabs:** one "Kravn" group per conversation. It doesn't touch the others, except the
  one you choose.
- **Tools only when needed:** they are added when you use `@browser`, because they take
  room in the model's memory.
- **Code:** Rust in the core and JavaScript in the extension, in `browser/`.

## Permissions

- It asks the first time on each site. "No permissions" skips that.
- It stops at passwords and captchas, and you continue.
- The page's text is delivered as content, not as orders. That lowers the risk of a page
  tricking the model; it doesn't remove it.
- What the model reads reaches its provider, unless it is local.

## Limits

- It is installed by hand, in developer mode, until it is in the store.
- The browser shows a debugging bar while Kravn controls a tab.
- Chat-only models can't use it, and small local ones can get lost in complex pages.

## Notes for building it

- The extension needs a fixed identifier (`key` in its manifest): the browser only lets in
  the identifiers listed in the native messaging file.
- That file goes in each browser's folder. In Brave:
  `~/Library/Application Support/BraveSoftware/Brave-Browser/NativeMessagingHosts/`.
- The owner's main browser is Brave.

## To decide

1. Whether to build it with this design.
2. Whether Claude also uses it or keeps its own.
3. Whether it goes to the store.
