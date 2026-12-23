# Contributing to Helmroom

Thank you for helping improve **Helmroom**. Contributions target the `develop` branch and ship under Apache-2.0.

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

## Commit Hygiene and AI Tools

Install the repository commit hook or verify commits follow our rule:

```sh
git config core.hooksPath .githooks
```

You are welcome to use coding agents to help author patches, but **only legal humans or corporate CLA signatories may appear as commit authors or co-authors**. Sign off every commit (`git commit -s` to add a `Signed-off-by:` trailer matching the commit author) and remove any AI model `Co-authored-by:` trailers before opening a pull request.

## Contributor License Agreement (Plain-English Summary)

Contributions are covered by the Harmony Individual CLA ([CLA.md](./CLA.md)):
1. You keep copyright in your contribution and grant a broad Apache-2.0 / OSI-approved open-source license plus patent license so Helmroom stays permanently open source.
2. Only people (or companies under the Entity agreement) sign; AI tools are never listed as authors.
3. On your first pull request, the CLA check walks you through signing once in seconds. Corporate inquiries: `licensing@agentoss.org`.
