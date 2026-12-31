# Workflows

A workflow is a script that splits a job among several agents. The program decides the
order, not the model. It is for:

- Large, repeated work: reviewing many files, migrating code, translating.
- Cross-checking: one agent finds, another tries to refute.
- Mixing providers in one job: local models for the simple part, Claude or GPT for the
  hard part.
- Small models, which get lost in long tasks and here receive one step at a time.

It works with Claude, GPT and local models that can use tools.

## Using one

Ask for it ("review every file in `src/` with a workflow"), or use a skill that needs it.
Before anything runs, one permission shows what it does, its phases, the models and the
limit of agents. Then one card in the chat shows the progress and has a **Stop** button.
The model that asked gets the result and explains it.

In "No permissions" mode it starts without asking. The limits still apply.

## Rules

- **Limits.** 50 agents for a script the model writes, 500 for a ready-made one, and never
  more than 1,000. The permission shows the number. When it is reached, no more agents
  start and the model is told the job is not complete.
- **At a time.** 4 agents, and 1 if they use a local model, because they share the machine.
  A long workflow with a local model can take hours.
- Each agent keeps the conversation's permission mode, rules and hooks. An agent can't
  start agents or workflows.
- **Leaving the computer.** If a local conversation's workflow uses Claude or GPT, the
  permission says so. A provider that was not in the permission is refused.
- If several agents edit, give each one different files: they share the folder.

## The script

The same format as Claude Code, so existing scripts work: `meta`, `agent`, `parallel`,
`pipeline`, `phase`, `log`, `args` and `setTimeout`. The tool's description has an example
(`host/flow.txt`).

- `model` takes `claude/sonnet`, `openai/terra`, `gemini/helium` or `ollama/qwen3.6`. Without it, the
  conversation's. **A bare `sonnet`, `opus` or `haiku` means the conversation's model if
  that is not Claude**, so a script made for Claude Code runs whole with a local one.
- `agentType` takes the project's and the user's agents, and a plugin's as `plugin:agent`.
  Without it, the agent has only the request.
- `schema`: the agent is asked for JSON and Kravn checks it (`schema.rs`). On a mistake it
  asks again, up to two times. After that the agent failed and its result is `null`.
- `effort` does nothing with local models.
- `isolation` and `workflow()` don't exist yet, and using them stops the script with a clear
  error. `budget` has no limit.

Save one in `.kravn/workflows/name.js` to call it by name. The ones in `.claude/workflows`
and those a plugin brings (`plugin:name`) work too.

## How it is built

- `workflow.rs` and `workflow.js`: run the script in an embedded JavaScript engine
  (QuickJS), with no files, network or programs. It can only call those functions, has a
  memory limit, and is stopped if it runs for 20 seconds without waiting for an agent.
- `host/flow.rs`: the `Workflow` tool, next to `run_agent`. It asks for permission, runs the
  agents, shows the progress and writes the result to a file that lasts as long as the
  conversation is open.
- Claude keeps its own `Workflow`. Kravn's is called `run_workflow` there, for mixing
  providers.

## The security scan

`claude-security` runs with any model: Kravn reads the workflow and the agents its plugin
brings. The real script is tried with simulated agents:

```sh
SCAN_PLUGIN=<the plugin's folder> cargo test -p kravn-core real_scan -- --ignored --nocapture
```

Tried for real on 2026-12-28 with `qwen3.6` (35B) on a three-file project at `low` effort:
6 agents, both planted flaws confirmed 2 of 2, and the report written in about 6 minutes.
The last step, which hides keys in the report, took several more and also hid the commit
number: that is the model's judgement, not Kravn's. With "Ask for permission" it asks for
each command an agent runs, so a real scan is more comfortable in another mode.

A small model often forgets an `await`. Kravn waits for what the script returns and for the
agents it started anyway, and says so in the error when the script breaks for that reason.

## Not yet

- Going on with a workflow that was stopped.
- A limit in money or tokens.
- Agents that edit the same files at once in separate copies.
