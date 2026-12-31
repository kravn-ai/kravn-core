# Workflows: design of the first version

Status: **approved on 2026-12-28 and built**, with the security skill included. This is the
original design; how it works today is in [workflows.md](workflows.md).

## What it is for

A workflow is a script that splits a job among several agents. The program decides the
order, not the model. It is for:

- Large, repeated work: reviewing many files, migrating code, translating.
- Cross-checking: one model finds, another tries to refute.
- Mixing providers in one job: local models for the simple part, Claude or GPT for the
  hard part.
- Small models, which get lost in long tasks and here receive one step at a time.

## What the user sees

1. They ask for it ("review every file in `src/` with a workflow"), or use a skill that
   needs it.
2. Before anything runs, one permission shows the name, what it does, the phases, the
   models it names, and the limits. **Allow** or **Reject**.
3. One card in the chat shows the progress, with a **Stop** button:

   ```
   Review the routes                         12 of 30 · 3 working
     Find     done      10 agents   ollama/qwen3.6
     Verify   working    2 of 20    claude/sonnet
   ```

4. The result goes back to the model that asked, which explains it.

## Rules

- **It only starts if the user asks**, directly or through a skill. The model is told so,
  and the permission enforces it. In "No permissions" mode it starts without asking, but
  the limits still apply.
- **Limits, per workflow:** 50 agents in total; 4 at a time, and 1 at a time for local
  models, which share the same machine. They can be changed in the settings. When the
  total is reached, no more agents start and the result says what was left out.
- Each agent keeps the conversation's permission mode, rules and hooks, as today.
- An agent can't start agents or workflows.
- If a local model's workflow names Claude or GPT, the permission says that the text
  leaves the computer.

## The script

The same format as Claude Code, so existing scripts work: `meta`, `agent`, `parallel`,
`pipeline`, `phase`, `log` and `args`.

- `model` also takes Kravn's names: `claude/sonnet`, `openai/terra`, `gemini/helium`, `ollama/qwen3.6`.
  Without a provider, `sonnet`, `opus` and `haiku` are Claude's. Without `model`, the
  conversation's.
- `agentType` uses the project's and the user's agents. Without it, the agent has only
  the request.
- `schema`: the agent is asked for JSON, Kravn checks it, and on a mistake it asks again up
  to two times. After that the agent counts as failed, and its result is `null`.
- `isolation`, `budget` and `workflow()` are not in this version. Using them gives a clear
  error before any agent starts, instead of ignoring them.

The script runs in an embedded JavaScript engine, with no files, network or programs: it
can only call those functions. It has a memory limit, and one that never ends is stopped.

## How it is built

- `workflow.rs` (new, in `kravn-core`): runs the script and applies the limits.
- `host.rs`: a `Workflow` tool next to `run_agent`. The work of one agent is the same code,
  taking a request without an agent file.
- The panel: the progress card. It arrives as an event, so every open screen shows it.
- Claude keeps its own `Workflow`. Kravn's has another name there, `run_workflow`, for when
  the user wants to mix providers.
- The "this command needs Claude" notice changes: it offers Kravn's workflow too.

New dependency: `rquickjs` (the QuickJS engine).

## Approaches considered

| Approach | For | Against |
|---|---|---|
| **Embedded engine, Claude Code's format** (chosen) | Existing scripts work. No access to the computer | One dependency more |
| Node with the script | No new engine to embed | Needs Node installed, and a script could read files or use the network |
| A list of steps in YAML or JSON | Simple and safe | No loops or conditions, and no existing script works |

## Not in this version

- Resuming a stopped workflow, and saving your own.
- A limit in money or tokens. The first version limits the number of agents.
- Agents that edit the same files at once in separate copies. Until then, workflows that
  edit should give each agent different files.
- The security skill, complete. Its script also uses agents that come inside its plugin,
  which Kravn doesn't read yet, and its instructions assume Claude Code. It is the goal of
  the second version.

## How we know it works

- With simulated programs: order, `parallel`, `pipeline`, limits, stop in the middle, an
  agent that fails, a wrong `schema`, and a script that never ends.
- A script tries to read a file and to use the network, and can't.
- By hand: ten files reviewed by a local model and checked by Claude.
