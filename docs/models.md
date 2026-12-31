# Models and sign-in

You choose the model next to `+`. Kravn lists only what you have installed.

| Models | What they need |
|---|---|
| Local | Ollama with a downloaded model |
| Claude | Claude Code |
| GPT | Codex, on its own or inside OpenAI's extension |
| Gemini and the others of Google Antigravity | Its terminal program, `agy`. The desktop app alone isn't enough |

Models that can't use tools appear as chat only.

The local list keeps itself up to date: every 5 seconds Kravn asks Ollama what it has, and
if something was downloaded or removed, or Ollama was started or quit, the menu changes.

## Changing models in a conversation

You can change at any time, also to another provider: the conversation goes on. The new
model gets what you and the previous one wrote, the latest part if it is very long. It
does not get the output of the actions. **If you go from a local model to one of a company,
that text leaves your computer** with your next request.

## Skills that split the work

Some skills split the work among agents with a tool called Workflow. Kravn has its own, so
they run with any model that can use tools ([workflows.md](workflows.md)). For a model that
can only chat, Kravn says so before sending it. It looks for "Workflow tool" in the skill's
files: it is a guess from the text, so you can use it anyway.

## Names

In agent files a model is written with its provider and no version:

```yaml
model: claude/sonnet
model: openai/terra
model: gemini/helium
model: ollama/huihui_ai/qwen3.5-abliterated:9b
```

`claude/…`, `openai/…` and `gemini/…` always mean the newest of that family. A fixed version would
stop working when the company retires it. Ollama models use their full name; if one is
missing, Kravn downloads it the first time.

## Signing in

If the chosen model needs an account and there is no session, the chat shows a **Sign
in** button. It covers Claude, ChatGPT, Google Antigravity and Ollama's cloud models; local models need no
account.

1. The company's official program opens its page in the browser. Kravn doesn't see
   your password.
2. When you finish, Kravn repeats the request that didn't reach the model, and every
   open window finds out.

For Claude you can also paste the code the page gives you, or use Anthropic Console and
pay for usage. Kravn warns you three days before the Claude session expires. To change
accounts, use the link next to each provider in the model list.

## Usage of your plans

The `$` button next to the agents button shows what you have used of each paid account
you can use, whichever one the conversation is using: Claude, ChatGPT, Google Antigravity and
Ollama's cloud. Each one has every limit of the plan, when it renews and, if the account has
it, the extra usage or the credits left. Models that run on your computer cost nothing, so
they aren't listed; without a paid account there is no button.

The figures come from each company's own program (`get_usage` in Claude Code,
`account/rateLimits/read` in Codex, `agy usage`, and Ollama's `/api/me` and `/api/usage`)
every time you open the list. Asking doesn't use up the plan or open a conversation, and Kravn
never sees your credentials. Ollama gives what was used in the last 7 days, not a limit.

## How it works inside

- `login.rs` runs `claude auth login`, `codex login` or `agy login`, or asks Ollama for the address,
  and reports each step with the `sign_in` event. It gives up after 15 minutes.
- `signed_out` marks a request that didn't reach the model. `again` repeats it without
  writing it twice in the conversation.
