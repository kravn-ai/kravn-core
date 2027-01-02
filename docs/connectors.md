# Connectors

`crates/kravn-connectors` has Kravn's own integrations: Jira, Confluence, Tempo, Testmo, SharePoint, Teams, Outlook,
Gmail, Azure, AWS, Google Cloud, Kubernetes, Argo CD, Odoo, Zoho CRM, LinkedIn and plain HTTP. The gateway
([`kravn-mcp`](https://github.com/kravn-ai/kravn-mcp)) uses them, and any program here can.

A connector does not store anything and does not decide who can use it. It receives its configuration in every call and
reaches the network through the `Host` it was given. Saving the keys, asking for permission and choosing which tools to
offer belong to each program.

## Three ways to use one

**From Rust.** `servers::servers(&host)` gives them all. Each one is a `sdk::Server`: `definition()` says what to ask the
user for (`manifest.config_schema`, with `secret: true` on the keys), and `call()` runs a tool.

```rust
worker::serve_if_asked(); // first thing in main: SharePoint and Teams read documents in a separate process
let host: Arc<dyn Host> = Arc::new(Live::desktop());
let all = servers::servers(&host);
```

**As an MCP server**, which is what Claude Code, Codex and the local models take. `stdio::serve` does it inside a
program, and `kravn-connector` is that program ready to run. Without arguments it lists the connectors.

```json
{ "mcpServers": { "jira": { "command": "kravn-connector", "args": ["kravn-jira", "/private/path/jira.json"] } } }
```

The configuration goes in a private file, never on the command line: it has keys.

**From the gateway**, with teams, approvals, policies and audit on top. A person whose company has a gateway connects to
it instead of configuring each connector.

## The network

Every request goes through `outbound.rs`, which checks the address it connects to, redirects included. The metadata
service of a cloud is always refused. The rest is up to the program, with `outbound::Network`: `Desktop` allows whatever
the computer reaches, and the gateway follows its settings.

## Adding or changing one

- One file of code and one `.json` with its description and tools, in `src/servers/`, and a line in `servers/mod.rs`.
- What another system answers is not trusted: names go through `api::segment`, and sizes have a limit.
- `tests/fixtures/plugins/` has what each connector asked and answered, recorded. A change of behavior changes its file.
  No test goes out to the network.
- A new version reaches the gateway when `kravn-mcp` updates the commit it points to, in `crates/Cargo.toml`.
