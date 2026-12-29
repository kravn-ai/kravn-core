# Kravn core

What the three Kravn screens share: the agent, the models, permissions, history, the chat
panel and the languages. Nobody installs it on its own: it comes inside each one.

| Folder | What it is |
|---|---|
| [`kravn-local`](https://github.com/kravn-ai/kravn-local) | The desktop app, base of the platform |
| [`kravn-code`](https://github.com/kravn-ai/kravn-code) | The VS Code and RSCode extension |
| [`kravn-extension`](https://github.com/kravn-ai/kravn-extension) | The Chrome extension |

```sh
cargo test --workspace
scripts/build.sh   # leaves dist/, which the other three take
```

How it works: [`docs/architecture.md`](docs/architecture.md) and
[`docs/agent.md`](docs/agent.md). Rules for working on it: [`AGENTS.md`](AGENTS.md).

## License

Apache 2.0: [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).
