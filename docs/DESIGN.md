# Helmroom Architecture & Design Specification

**Status:** Locked v0.1.1 Baseline (Nested Crews, Scoped Chatrooms, Lightweight Shared Workspace)
**Product:** Helmroom (`helmroom`)
**Public Repository:** `https://github.com/AgentOSS-org/helmroom`
**Homepage:** `https://helmroom.dev`
**Locked Ports:** `127.0.0.1:7710` (`helmroomd`) / `127.0.0.1:8710` (`helmroom-site`)

---

## 1. Problem Framing & Under-15-Second TTFV Hook

Coordinating multiple AI agents breaks down when every sub-agent spams a single root thread or forces you to juggle disconnected terminals. **Helmroom** focuses purely on hierarchical multi-agent communication and lightweight shared collaboration (zero git worktree/merge/overlap management):
- **Captains (Leaders):** Each Captain has a name, profile picture, provider plan, its own chatroom, and a lightweight shared workspace for notes and drafts.
- **Arbitrarily Nested Workers:** Captains spin up workers on the right rail, and any worker can spin up its own child workers arbitrarily deep (`depth = parent.depth + 1`). Clicking any worker opens its chatroom, with a `Back` button and breadcrumb trail back to the parent or leader.
- **Token-Efficient Scoped Chat:** Agent-to-agent messages flow strictly between direct neighbors (`parent <-> direct child`, `sibling <-> sibling` sharing the same parent, and `Captain <-> Captain` with hop-depth `<= 3` and cycle fences). Deep descendants (e.g., a 13th-deep child) never leak messages into the Captain's chatroom (`NoSkipLevelLeakage` formally verified in `specs/ScopedChatTree.tla`).
- **Lightweight Shared Workspace:** Every Captain crew shares a path-validated collaboration folder (`HELMROOM_SHARED_DIR`, HTTP `/v1/missions/{id}/workspace`, CLI `helmroom workspace`, MCP `workspace_*`) so agents exchange specs, notes, and drafts cleanly.

### Under-15-Second TTFV Budget (Target 5-10s)

1. **Native Desktop App (`helmroom-desktop`):** Download and open Helmroom. It silently spawns its bundled `helmroomd` sidecar on `127.0.0.1:7710`, probes the native provider harnesses on `PATH`, shows green checks for plans the user already has, and offers a 1-click live Demo Mission with zero API keys or config files.
2. **CLI / Terminal (`helmroom`):** The 1-line verified install finishes by printing and running `helmroom demo`, which starts an ephemeral simulated 3-worker mission with real diffs, an overlap warning, and an interactive Inbox question in under 5 seconds.

---

## 2. Design-It-Twice: Selecting the Deepest Seam

We evaluated two radically different architectures before locking the core:

### Candidate A: Passive GUI Multiplexer (No Daemon)
The desktop app embeds PTY terminals, manages git worktrees directly in GUI process memory, and keeps state inside the desktop window.
- **Rejected because:** Closing, updating, or crashing the GUI kills running agents mid-edit and orphans worktrees; spawned Captain/Worker subprocesses have no single-writer local endpoint to call back into; SSH/headless Linux users cannot run it; and connecting a laptop GUI to a remote Linux dev box is impossible.

### Candidate B: Deterministic Single-Writer Engine + Thin Clients (Selected)
One pure Rust core (`helmroom-core`) behind a single-writer daemon (`helmroomd`, auto-started as an invisible local sidecar by the desktop app, or run standalone on a remote Linux dev box), driven over one HTTP JSON + SSE contract (`/v1/*`, `/v1/events`) plus a thin `/mcp` adapter by two thin clients:
1. **Native Desktop App (`desktop/src-tauri/` + shared `web/` React 19 UI):** Stateless viewport with Settings to inspect the local sidecar or switch to a remote `https://` daemon, plus system tray count badge and OS alerts.
2. **Thin `helmroom` CLI (`<10 MB`, `<25ms` cold start):** Used by the Captain agent, Worker agents, human terminal users, and stdio MCP clients (`helmroom mcp`).

**Why Candidate B wins the deletion test:** All persistence, git worktree locking, process supervision, scope enforcement, overlap detection, and state-machine invariants live once inside `helmroomd`. Deleting any wrapper leaves complexity duplicated across desktop, CLI, MCP, and remote hosts; keeping one narrow 14-operation contract hides all concurrency complexity behind four domain nouns.

---

## 3. Locked 6 Provider Plans & Option A Execution Model

Helmroom does not proxy API billing or re-implement an LLM harness. Users bring their own subscriptions and native harnesses:

| Provider Plan ID | Display Name | Native Binary | Structured Stream Invocation | Resume Invocation |
|---|---|---|---|---|
| `claude` | Claude | `claude` | `claude -p <prompt> --output-format stream-json --verbose` | `claude -p <msg> --resume <sid> --output-format stream-json --verbose` |
| `codex` | Codex | `codex` | `codex exec --json <prompt>` | `codex exec resume <sid> --json <msg>` |
| `gemini` | Gemini | `gemini` | `gemini -p <prompt> --output-format stream-json` | `gemini -p <msg> --resume <sid> --output-format stream-json` |
| `opencode` | OpenCode | `opencode` | `opencode run --format json <prompt>` | `opencode run --session <sid> --format json <msg>` |
| `opencode-go` | OpenCode Go | `opencode` | `opencode run --format json --provider opencode-go <prompt>` | `opencode run --session <sid> --format json --provider opencode-go <msg>` |
| `openrouter` | OpenRouter | `pi` | `pi -p --mode json --provider openrouter <prompt>` | `pi -p --mode json --provider openrouter --session <sid> <msg>` |

**Option A Structured Headless Streaming:**
- `helmroomd` parses each harness's line-delimited JSON stream into normalized domain events (`SessionStarted`, `Progress`, `ToolCall`, `Completed`, `Failed`), capturing `session_id` into SQLite immediately on turn 1.
- Steering a worker or answering a blocking question resumes that exact harness `session_id` cleanly in the same worktree, surviving daemon restarts with zero ANSI terminal scraping.
- Every worker card includes a 1-click escape hatch to open its worktree in the user's own terminal or editor.
- Production `helmroomd serve` fails closed (`E_PROVIDER_UNAVAILABLE`) if a requested provider binary is absent or unauthenticated; `helmroomd demo` uses an explicit, clearly labeled simulated provider backend so first-time users on any OS experience the full workflow in `<5s`.

---

## 4. Domain Model: 4 Core Nouns & 14 Operations

### Core Nouns (`helmroom-core`)
1. **`Mission`:** Top-level goal bound to a workspace and local repository path, with a chosen Captain provider plan, optional Captain `session_id`, status (`Active`, `Completed`, `Archived`), and message hop counter.
2. **`Worker`:** An isolated git worktree (`helmroom/<mission_id>/<worker_id>`) plus provider plan, captured harness `session_id`, diff stats, touched file paths, overlap flags, and explicit lifecycle state.
3. **`InboxItem`:** Filtered human-attention record (`Question`, `ReviewDiff`, `OverlapAlert`, `CaptainEscalation`) with status (`Open`, `Answered`, `Dismissed`) and optional reply text.
4. **`Event`:** Append-only monotonic sequence per workspace recording spawns, status transitions, diffs, Captain/Agent messages, inbox answers, merges, and auth audits.

### Unified Messaging Primitive (`mission_message`)
One operation handles three messaging flows over CLI (`helmroom mission message`), MCP (`mission_message`), and HTTP (`POST /v1/missions/{id}/messages`):
1. **Human -> Captain:** Top-level directives from the Desktop App or CLI.
2. **External Agent (Cursor, Claude Desktop, Antigravity) -> Captain:** Delegating work or querying mission status over `/mcp` or CLI.
3. **Captain <-> Captain:** Mission A's Captain querying or handing off context to Mission B's Captain.

**Anti-Loop Fence:** Every cross-mission message carries a monotonic `hop_depth` (`0..=MAX_MESSAGE_HOPS`, default `3`) and `correlation_id`. Messages exceeding `MAX_MESSAGE_HOPS` or forming a direct cycle within the same `correlation_id` fail closed with `E_MESSAGE_LOOP_BLOCKED`, preventing infinite agent-to-agent ping-pong.

### Narrow Contract (14 Operations Across CLI + MCP + HTTP `/v1/*`)
- **System (2):** `providers.list`, `health.doctor`
- **Missions (5):** `mission.create`, `mission.list`, `mission.get`, `mission.message`, `mission.archive`
- **Workers (6):** `worker.spawn`, `worker.list`, `worker.diff`, `worker.steer`, `worker.stop`, `worker.merge` *(strictly human Operator scope)*
- **Inbox (2):** `inbox.ask`, `inbox.reply`
- **Live Stream (1 HTTP SSE):** `GET /v1/events` (authenticated, `<=1s` revocation check, `<1s` `SIGTERM` drain)

---

## 5. Explicit State Machines & TLA+ Formal Verification (`specs/`)

1. **Worker Lifecycle (`specs/WorkerLifecycle.tla`):**
   - States: `Queued -> Running -> NeedsHuman | ReadyForReview -> Merged | Aborted | Failed` (with `NeedsHuman -> Running` on `inbox.reply` / `worker.steer` and `ReadyForReview -> Running` on `worker.steer`).
   - Safety invariants verified via `everystate`:
     - Only an active, non-revoked human `Operator` can transition a worker to `Merged`, and only from `ReadyForReview`.
     - A revoked token/session racing an in-flight `spawn`, `steer`, or `merge` is fenced inside the SQLite `BEGIN IMMEDIATE` write transaction.
     - No two active workers hold the same worktree path; terminal workers (`Merged`, `Aborted`, `Failed`) release their worktree slot.
   - Paired with failing negative control `WorkerLifecycle_Broken.cfg` (`exit 12`), live Rust execution traces checked by `everystate conform`, and forged trace control (`exit 20`).

2. **Mission Messaging Loop Fence (`specs/MissionMessaging.tla`):**
   - Models multi-mission Captain <-> Captain and External Agent -> Captain messaging with concurrent delivery, revocation, and `correlation_id` tracking.
   - Safety invariants verified via `everystate`:
     - `hop_depth` never exceeds `MAX_MESSAGE_HOPS`.
     - No cyclic route (`A -> B -> A`) commits under the same `correlation_id`.
     - Archived missions reject new messages atomically inside the write transaction.
   - Paired with failing negative control `MissionMessaging_Broken.cfg` (`exit 12`), live `everystate conform` trace, and forged trace control (`exit 20`).

---

## 6. Auth Seam, Multi-Tenant Seams & Upgrade Contract

- **Normalized `Principal` Seam:** Every request (human cookie session, scoped bearer token, or future enterprise OIDC/SAML SSO adapter) resolves to `Principal { workspace_id, actor_type, actor_id, mission_scope, worker_scope, scopes }`.
  - **Operator (Human):** `handle + password` (off-async Argon2id, per-IP + per-handle rate limits and lockouts, `HttpOnly` cookies, CSRF origin check, SSH `helmroomd reset-password`). Sole role granted `worker:merge`.
  - **Captain Token (Subprocess):** Short-lived token minted per mission (`HELMROOM_TOKEN`), granted `mission:read`, `mission:message`, `worker:spawn`, `worker:read`, `worker:steer`, `worker:stop`, `inbox:ask`. Explicitly barred from `worker:merge`.
  - **Worker Token (Subprocess):** Short-lived token minted per worker, granted ONLY `inbox:ask` and `worker:note`. Explicitly barred from `worker:spawn` (prevents recursive fork bombs) and `worker:merge`.
  - **External Agent Token (MCP / CLI):** Scoped by human operator to specific workspaces/actions (`mission:create`, `mission:read`, `mission:message`, `inbox:read`). Explicitly barred from `worker:merge` unless human approves.
- **Day-1 `workspace_id` Tenancy:** Every domain table carries `workspace_id TEXT NOT NULL DEFAULT 'default'` and scopes primary queries and uniqueness constraints by `workspace_id`.
- **SQLite WAL + Automatic Pre-Migration Backups:** `synchronous=FULL`, `BEGIN IMMEDIATE` on writes, `busy_timeout=5000`, mode `0600`, automatic `VACUUM INTO '<db>.pre-v<target>.bak'` before forward schema migrations, plus `helmroomd backup` / `helmroomd restore`.
- **Protocol Versioning:** `X-Helmroom-Protocol: 1` exchanged on `/v1/*` and `/mcp` (with legacy `X-Captain-Protocol: 1` accepted for backward compatibility). Additive fields ignored within major v1; mismatched major versions fail closed with `E_PROTOCOL_MISMATCH`.
- **Explicit Config Over Ambient Env Vars:** Every non-secret setting is a typed `clap` flag or `config.toml` field (`helmroom config show` and `helmroomd doctor` print exact effective non-secret settings). Only `HELMROOM_TOKEN` (or legacy `CAPTAIN_TOKEN`) and OS defaults (`XDG_CONFIG_HOME` / `XDG_STATE_HOME`) are read from the environment.

---

## 7. Native Desktop App (`desktop/`) & Workspace Layout

```text
helmroom/
├── crates/
│   ├── helmroom-core/        # Pure domain types, state machine, 6 provider command specs, redactor, PoW
│   ├── helmroom-store/       # SQLite WAL store, migrations, pre-migration backups, auth, audit log
│   ├── helmroom-server/      # `helmroomd` daemon: /v1/*, /v1/events, /mcp, supervisor, web/ console
│   ├── helmroom/             # `helmroom` thin CLI (<10 MB, <25ms cold start, zero SQLite/axum)
│   └── helmroom-site/        # `helmroom-site` static site + --interest-db leads + /api/feedback PoW intake
├── web/                     # Vite + React 19 + strict TS + tokens.css console (shared with desktop)
├── desktop/src-tauri/       # Tauri 2 native wrapper (bundles web/dist + helmroomd sidecar, tray, alerts)
├── site/                    # Vite + React 19 + strict TS SSR multi-page site + site/public/brand/
├── specs/                   # Multi-actor everystate TLA+ specs + negative controls
└── tests/                   # gates.sh, formal.sh, site-qa.sh, deploy-e2e.sh, ttfv-check.sh
```

`desktop/src-tauri/` is excluded from the root Linux Cargo workspace so offline Linux CI runners build and verify all backend, CLI, web, and site gates without GTK/WebKit system packages, while macOS/Windows tag builds package native `.dmg` and `.msi` installers via `.github/workflows/release-desktop.yml`.

---

## 8. Performance & Footprint Budgets

| Surface | Metric | Hard Budget | Verification |
|---|---|---|---|
| `helmroom` CLI | Stripped release binary size | `< 10 MB` (target `2-5 MB`) | `tests/gates.sh` |
| `helmroom` CLI | `--help` median cold start | `< 25 ms` | `tests/gates.sh` |
| `helmroomd` daemon | Idle RSS (SQLite WAL) | `< 32 MB` | `scripts/bench.sh` + soak test |
| `helmroomd` daemon | Graceful `SIGTERM` SSE drain | `< 1 s` | integration test |
| `helmroom-site` | Homepage `/` gzipped JS | `< 50 KB` | `tests/gates.sh` |
| `helmroom-site` | Cumulative Layout Shift | `CLS = 0` | `tests/site-qa.sh` Chromium |
| `helmroom-site` | Local `/` TTFB | `< 50 ms` | `tests/site-qa.sh` |

---

## 9. Threat Model & Blue-Team Controls

1. **Fork-Bomb & Rogue-Merge Prevention:** Worker tokens cannot call `worker.spawn`; Captain and External Agent tokens cannot call `worker.merge`. Enforced inside `BEGIN IMMEDIATE` write transactions.
2. **Worktree Path Traversal & Repo Escapes:** Mission repo paths and worktree names are strictly validated against allowlists (`[a-z0-9._-]`); git worktrees stay strictly inside `<repo>/.helmroom/worktrees/<worker_id>` with symlink rejection (`O_NOFOLLOW` / canonical root containment checks).
3. **MCP Session Hijacking:** `Mcp-Session-Id` is HMAC-BLAKE3 bound to the issuing `token_id` with a daemon-generated CSPRNG key; mismatched tokens fail closed (`403`).
4. **Loopback vs. Remote Transport:** Thin CLI and Desktop App allow plain `http://` strictly on loopback (`127.0.0.1`, `[::1]`, `localhost` resolved strictly to loopback) and fail closed unless `https://` is used off loopback; redirects disabled on API calls.
5. **Zero Telemetry & Opt-In Feedback (`E_FEEDBACK_DISABLED`):** `helmroomd` makes zero outbound network calls. Client-side `helmroom feedback` and MCP `send_feedback` default strictly to OFF; agents cannot flip opt-in on. Opted-in payloads pass fail-closed secret redaction and hit `helmroom-site` `POST /api/feedback` defended by 16-bit SHA-256 PoW, daily-rotating salted IP/subnet hashes, fingerprint dedupe, and quarantine storage.

---

## 10. Explicit Non-Goals (Scope Creep Firewall)

- **No built-in code editor or IDE.** Helmroom renders clean diffs and hands off to the user's editor or terminal.
- **No custom LLM provider SDK or API-key billing proxy.** Users run their own Claude, Codex, Gemini, OpenCode, OpenCode Go, and OpenRouter (via Pi) plans through native harnesses.
- **No cloud VM orchestration or Docker sandbox hosting.** Local worktrees or a user's own remote `helmroomd` box only.
- **No Linear, Jira, Slack, or GitHub webhook sync jungle** in v0.1.
- **No unattended auto-merging to target branches.** Only a human operator clicks or runs Merge.
