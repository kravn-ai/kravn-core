# Mac, Linux and Windows

What changes from one system to another is in `crates/kravn-core/src/os.rs`. The rest of the
code doesn't ask which one it is on.

| | Mac | Linux | Windows |
|---|---|---|---|
| Kravn's folder | `~/Library/Application Support/Kravn Code` | `~/.local/share/kravn-code` | `%LOCALAPPDATA%\Kravn Code` |
| Between processes | Unix socket | Unix socket | Named pipe, only for the user |
| Shell of GPT and local models | the user's | the user's | PowerShell |
| Project hooks | `sh` | `sh` | Git Bash or, without it, PowerShell |
| How Codex isolates commands | Seatbelt | bubblewrap | its `unelevated` sandbox |
| Using the computer's programs | with the desktop app | no | no |

## Isolation

- **Windows:** without a choice, Codex isolates nothing and asks before every command. Kravn
  chooses `unelevated`, which needs no administrator, for local models, and for GPT only if the
  user's Codex has nothing chosen. It doesn't prevent reading files outside the project.
- **Linux:** if the system doesn't let bubblewrap work, as Ubuntu 24.04 does until its AppArmor
  profile is installed, the conversation says so once. Commands fail or ask to run without
  isolation: they never do it on their own. On Ubuntu 24.04 it is fixed with:

  ```
  sudo apt install bubblewrap apparmor-profiles apparmor-utils
  sudo install -m 0644 /usr/share/apparmor/extra-profiles/bwrap-userns-restrict /etc/apparmor.d/
  sudo apparmor_parser -r /etc/apparmor.d/bwrap-userns-restrict
  ```

## Permission rules on Windows

- `Bash(…)` and `PowerShell(…)` rules both apply to GPT and local models. To forbid or ask, the
  aliases of PowerShell count as the same command: `rm`, `del` and `Remove-Item`.
- Paths are compared like Claude Code does: `C:\Users\Ana` is `//c/Users/Ana`. Case doesn't matter.
- `\` can be part of a path or protect what follows, so a line is read both ways: to allow it, every
  part has to be allowed in both; to forbid it, one is enough.

## Tests

`cargo test --workspace` runs on the three systems, in GitHub and on each computer. The simulated
programs in `tests/support` are Python scripts, so Python has to be installed.
