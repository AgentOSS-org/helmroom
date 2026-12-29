<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://helmroom.dev/brand/banner-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://helmroom.dev/brand/banner-light.svg">
    <img alt="Helmroom: Local multi-agent command room for Captains and nested crewmates" src="https://helmroom.dev/brand/banner-light.svg" width="100%">
  </picture>
  <p>
    <a href="./LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-blue.svg"></a>
    <a href="https://helmroom.dev"><img alt="Website" src="https://img.shields.io/badge/website-helmroom.dev-14181f"></a>
    <a href="https://get.helmroom.dev"><img alt="Signed Releases" src="https://img.shields.io/badge/downloads-get.helmroom.dev-e85422"></a>
  </p>
</div>

# Helmroom

**Give one job to a Captain. It brings in a crew.**

Helmroom is a local app for running a team of AI coding agents. You talk to a **Captain**, and the Captain brings in **crewmates** that work side by side, each in its own chatroom, with one shared workspace for the whole crew.

It runs on the coding agent plans you already have: Claude, Codex, Gemini, Grok, OpenCode, OpenCode Go, and OpenRouter. No API proxy, no vendor lock-in, no telemetry.

[Quickstart](#quickstart) | [Features](#why-people-use-helmroom) | [Providers](#bring-your-own-plans) | [CLI and MCP](#cli-and-mcp-quick-reference) | [Security](#security) | [Build from source](#build-from-source) | [Website](https://helmroom.dev) | [Docs](https://helmroom.dev/docs) | [Changelog](CHANGELOG.md) | [Releases](https://get.helmroom.dev)

<p align="center">
  <img alt="Helmroom light-mode walkthrough: Captain chat, nested crewmate rooms, and 2D Fleet Map (Orbit and Tree views)" src="docs/assets/helmroom-walkthrough-light.gif" width="100%">
  <br>
  <sub><em>Clicking through a Captain chatroom, nested crewmate rooms (depths 1-3), and the 2D Fleet Map in Orbit and Tree views.</em></sub>
</p>

## Quickstart

### 1. Install

macOS and Linux:

```bash
curl -fsSL https://get.helmroom.dev/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://get.helmroom.dev/install.ps1 | iex
```

The installer checks every download before installing it: an OpenSSH signature from our YubiKey-held release key, then a SHA-256 checksum.

### 2. Open

```bash
helmroom open
```

This starts Helmroom on `http://127.0.0.1:7710` and opens it in the desktop app if you have it, or in your browser if you don't. On a headless machine, use `helmroom open --no-browser` to start it and print the URL.

To put a crew to work, install and sign in to at least one [provider CLI](#bring-your-own-plans).

### Just looking? Try the demo

See a simulated crew at work in about 5 seconds, with no accounts or API keys:

```bash
helmroom demo          # explore it at http://127.0.0.1:7710, Ctrl-C to stop
helmroom demo --once   # print a summary and exit
```

Already have Helmroom open? Add `--port 7711` so the demo gets its own port.

## Why People Use Helmroom

- **Delegate in one chat.** Tell a Captain what you need and it splits up the work. Crewmates can bring in their own crewmates when a task splits further. Step into any room to read along or give direction, then use the breadcrumbs to step back out.
- **Spend fewer tokens on chatter.** Agents only message their direct neighbors: parent and child, siblings, and Captain to Captain. Context windows stay small and focused, however big the crew gets.
- **Work from the same files.** Each crew has a shared workspace for briefs, specs, and drafts.
- **Keep what matters close.** Pin key notes per room, project, or globally; schedule one-time or recurring timers; and save reusable instructions as folder-based skills. Captains and crewmates can also propose new skills or updates for your one-click review and approval.
- **Pool your accounts.** Connect several accounts per provider and see how much quota each has left. New work goes to the account with the most headroom unless you choose one.
- **Run it here or there.** Use Helmroom on your laptop, or connect over HTTPS to one running on a remote Linux devbox.
- **Isolate crews in MicroVMs.** Optionally run Captains and crewmates inside MicroVM sandboxes on Rackbay, boxd.sh, boat.dev, E2B, Daytona, Fly Sprites, or your own `custom_cli` driver, with per-Captain or fork-per-crewmate VMs and live Pause/Fork/Snapshot/Preview controls ([`docs/SANDBOXES.md`](docs/SANDBOXES.md)).
- **Update without reinstalling.** The bottom-left status bar shows when a new release is ready. Click it, then choose **Update & Restart**, or run `helmroom update`. Every update is signature-checked, and downgrades are refused.

## Bring Your Own Plans

Helmroom runs each provider's own command-line tool on your machine, using your existing sign-in. Install the ones you want to use:

| Provider | Command it runs |
|---|---|
| Claude | `claude` |
| Codex | `codex` |
| Gemini | `agy` |
| Grok | `grok` |
| OpenCode | `opencode` |
| OpenCode Go | `opencode` |
| OpenRouter | `pi` |

Mix them freely: a Claude Captain can lead Codex and Gemini crewmates. Run `helmroom providers` to see which ones are ready, and `helmroom usage` to see the quota left on each account.

## CLI and MCP Quick Reference

Everyday actions in the app also work from the terminal. Replace `<mission_id>` and `<crewmate_id>` with the IDs Helmroom prints; a mission is a Captain and its crew.

**Build a crew**

```bash
helmroom mission create --name Nova --title "Launch Crew" --goal "Coordinate launch notes" --provider claude
helmroom crewmate spawn --mission <mission_id> --name Scout --title "API research" --prompt "Draft the API contract" --provider codex

# Nest a crewmate under another crewmate
helmroom crewmate spawn --mission <mission_id> --parent <crewmate_id> --name Cipher --title "Session spec" --prompt "Draft the rotation rules" --provider grok
```

**Chat and share files**

```bash
helmroom chat send --mission <mission_id> "Let's finalize brief.md"
helmroom chat list --mission <mission_id>
helmroom workspace write --mission <mission_id> brief.md "# Launch Brief"
helmroom workspace list --mission <mission_id>
```

**Pins, timers, and skills**

```bash
helmroom pin add --mission <mission_id> --title "Test command" --body "cargo test --workspace"
helmroom pin add --mission <mission_id> --captain-only --title "Release notes" --body "Hold the announcement until Friday"
helmroom schedule create --mission <mission_id> --name "Morning check-in" --cron "0 9 * * 1-5" --prompt "Summarize open work"
helmroom schedule create --mission <mission_id> --name "Follow up" --in 30m --prompt "Check on the API draft"
helmroom skill create --name "Release QA" --description "Steps to check a release"
helmroom skill attach release-qa --mission <mission_id>
helmroom skill propose --name "API Lint" --description "Validate OpenAPI specs" --rationale "Catch schema drift early"
```

**MicroVM sandboxes**

```bash
helmroom sandbox profile add --name "Rackbay" --kind rackbay --endpoint https://rack.example.com --secret-stdin
helmroom sandbox profile probe <profile_id>
helmroom mission create --name Nova --title "Sandboxed Crew" --goal "Run tests" --sandbox <profile_id>
helmroom sandbox list --mission <mission_id>
```

**Update, restart, or connect to a remote machine**

```bash
helmroom update --check
helmroom update
helmroom restart
helmroom config set-url https://devbox.example.com
```

**Connect another agent over MCP**

```bash
helmroom mcp config --client claude-code           # preview the config
helmroom mcp config --client claude-code --write   # add it to your Claude Code config
```

Configs are also available for `codex`, `cursor`, `opencode`, and `antigravity`. Add `--help` to any command for all its options, or `--json` for output your scripts can read. For more on driving Helmroom from an agent, see the [Agent Guide](AGENT_GUIDE.md).

## Security

- **Local by default.** Helmroom listens only on your own machine unless you set it up otherwise, and stores its data there. Your provider CLIs still talk to their own services.
- **No telemetry.** Helmroom doesn't collect usage data. The app does contact `get.helmroom.dev` to check for new releases. Feedback reports are off by default, and secrets are redacted from any you choose to send.
- **Signed releases.** Installs and updates are verified against release keys pinned in the installer and app.
- **Encrypted remote access.** Connections to another machine must use HTTPS.
- **No unsafe Rust.** Every crate in this repository forbids it.
- **Formally modeled.** The rules for crewmate lifecycles, messaging, scoped chat, and scheduling are written in TLA+ and model-checked.

Found a vulnerability? Please report it privately by following [SECURITY.md](SECURITY.md).

## Architecture

A background service, `helmroomd`, runs the agents and stores everything in a local SQLite database (in WAL mode). The desktop app, browser, CLI, and MCP clients all connect to it.

| Path | What's inside |
|---|---|
| [`crates/helmroom-core`](crates/helmroom-core) | Shared rules and types: crews, chat scope, providers, and update verification |
| [`crates/helmroom-store`](crates/helmroom-store) | SQLite storage, migrations, sign-in, and the audit log |
| [`crates/helmroom-server`](crates/helmroom-server) | `helmroomd`: the HTTP API, live events, MCP endpoint, and agent runner |
| [`crates/helmroom`](crates/helmroom) | The `helmroom` command-line tool |
| [`web`](web) | The React interface used by both the browser and the desktop app |
| [`desktop/src-tauri`](desktop/src-tauri) | The native desktop app, built with Tauri |
| [`specs`](specs) | The TLA+ models |

The [design document](docs/DESIGN.md) covers the reasoning behind these choices.

## Build From Source

You need [Rust](https://rustup.rs) (the right version is picked up from `rust-toolchain.toml`) and Node.js with npm. From a clone of this repository:

```bash
# Build the interface first, so it gets bundled into helmroomd
(cd web && npm ci && npm run build)

# Download Rust dependencies once, then build offline
cargo fetch --locked
cargo build --release --locked --offline --bin helmroom --bin helmroomd

./target/release/helmroom demo --once
```

Run the Rust tests with `cargo test --workspace --locked`. Before opening a pull request, run the full set of checks:

```bash
./tests/gates.sh
```

The full run also needs `everystate` for the TLA+ models and Chromium for the website tests. See [CONTRIBUTING.md](CONTRIBUTING.md) for the contributor workflow.

## License

Apache License 2.0. See [LICENSE](LICENSE), [NOTICE](NOTICE), and [CLA.md](CLA.md).

Built and maintained by [agentoss.org](https://agentoss.org).
