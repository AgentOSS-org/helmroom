# Contributing to Helmroom

**Bug reports and ideas are welcome. We are not taking pull requests from outside yet.** [Open an issue](https://github.com/AgentOSS-org/helmroom/issues/new/choose) and tell us what happened. Report security problems [privately](SECURITY.md).

We will announce when pull requests open. You will need to agree to a [contributor license agreement](CLA.md) first. There is nothing to sign today, so please hold off on writing a patch for us.

The rest of this guide is for maintainers. Changes target the `develop` branch and ship under Apache-2.0.

## Crate and Directory Map

| Path | Responsibility |
|---|---|
| `crates/helmroom-core` | Pure domain model, 7 native provider command specs, state machines, `Principal` scopes, secret redactor, and PoW verifier (zero I/O) |
| `crates/helmroom-store` | SQLite WAL persistence, `workspace_id` scoping, pre-migration `.bak` snapshots, lossless legacy migration, operator auth, scoped tokens, and audit log |
| `crates/helmroom-server` | `helmroomd` daemon: agent supervisor, HTTP `/v1/*`, SSE `/v1/events`, Streamable HTTP `/mcp`, and embedded console serving |
| `crates/helmroom` | Thin `<10 MB` remote CLI, `helmroom demo`, `helmroom mcp` stdio bridge, `doctor`, and default-OFF opt-in `feedback` |
| `web/` | Shared Vite + React 19 + strict TypeScript console used by both `helmroomd` and `desktop/` |
| `desktop/src-tauri` | Native Tauri 2 desktop wrapper bundling `web/dist` and the `helmroomd` sidecar |
| `specs/` | Multi-actor `everystate` TLA+ formal specs (`WorkerLifecycle.tla`, `MissionMessaging.tla`, `ScopedChatTree.tla`, `ScheduledPrompts.tla`) and negative controls |

## 60-Second Local Laptop Workflow

```sh
# 1. Verify Rust toolchain (pinned in rust-toolchain.toml) and run workspace tests
cargo test --workspace --locked

# 2. Run the interactive demo locally
cargo run --bin helmroom -- demo

# 3. Typecheck and build the shared console
(cd web && npm ci && npm run build)

# 4. Run the full verification gate
./tests/gates.sh
```

## Release Notes

Add a line for users under `## [Unreleased]` in [CHANGELOG.md](CHANGELOG.md), in the same pull request as the change. If nobody can notice the change, add the label `no-changelog` to the pull request instead. CI asks for one of the two.

## Commit Hygiene and AI Tools

Install the repository commit hook or verify commits follow our rule:

```sh
git config core.hooksPath .githooks
```

You are welcome to use coding agents, but **only people may appear as commit authors or co-authors**. Remove any AI model `Co-authored-by:` trailers before you push. GitHub refuses commits that have one.
