# Helmroom Agent Guide

Machine-oriented quick reference for AI coding agents and MCP clients operating Helmroom.

## Install, Launch & Lifecycle

```sh
# 1. Install (macOS and Linux)
curl -fsSL https://get.helmroom.dev/install.sh | sh

# 2. Start local helmroomd (127.0.0.1:7710) and open native desktop window or browser
helmroom open

# Headless / agent automation launch (starts daemon, prints URL/JSON, opens no window)
helmroom open --no-browser --json

# Check for signed releases, apply atomic self-update, or restart daemon cleanly
helmroom update --check --json
helmroom update
helmroom restart
```

Windows PowerShell install: `irm https://get.helmroom.dev/install.ps1 | iex`.
`helmroom open` (alias `helmroom up`) probes `http://127.0.0.1:7710/healthz`, spawns `helmroomd serve` detached if not running, and launches `helmroom-desktop` if installed or the default browser (pass `--browser` to force browser, `--no-browser` for headless environments). Self-updates verify pinned YubiKey OpenSSH signatures offline and strictly refuse downgrades.

## Surfaces & Parity

Helmroom exposes identical semantics over:
1. **HTTP API** (`http://127.0.0.1:7710/v1/*`, header `X-Helmroom-Protocol: 1`; legacy `X-Captain-Protocol: 1` also accepted)
2. **CLI** (`helmroom ... --json`, reads `HELMROOM_TOKEN` or legacy `CAPTAIN_TOKEN`, `--token-file`, or `--token-stdin`)
3. **MCP** (Streamable HTTP `POST /mcp` with MAC-bound `Mcp-Session-Id`, or stdio bridge `helmroom mcp`)

## Supported Providers (7 User Plans)

`claude` | `codex` | `gemini` | `grok` | `opencode` | `opencode-go` | `openrouter`

## Core Workflows

### 1. Create a Captain or Nested Crewmate
- `mission_create`: `{ "captain_name": "Nova", "title": "Launch Crew", "goal": "...", "captain_provider": "claude" }`
- `crewmate_spawn` (alias `worker_spawn`): `{ "mission_id": "<mid>", "parent_worker_id": "<optional_parent_id>", "name": "Cipher", "title": "...", "prompt": "...", "provider": "grok" }`
- Crewmates authenticated with a scoped token may spawn direct sub-crewmates by setting `parent_worker_id` to their own ID. Spoofing another parent or mission returns `403 E_FORBIDDEN`.

### 2. Scoped Local-Neighborhood Chat (`chat_send` / `chat_list`)
To protect leader context windows and token costs, agent chat follows strict tree adjacency:
- **Allowed:** `Human -> Any Node`, `Captain <-> Direct depth-1 Crewmate`, `Crewmate(d) <-> Direct Sub-Crewmate(d+1)`, `Sibling Crewmate <-> Sibling Crewmate` (same parent), and `Captain <-> Captain` (with hop-depth `<= 3` and cycle fence).
- **Blocked (`403 E_FORBIDDEN`):** Any skip-level or cross-branch message (for example, a depth-13 crewmate attempting to message the Captain directly, or cousins under different parents).

### 3. Lightweight Shared Workspace (`workspace_list`, `workspace_read`, `workspace_write`)
- Every Captain crew shares a flat/nested relative file workspace (`HELMROOM_SHARED_DIR` in crewmate subprocess environments).
- Paths containing `..`, leading `/`, `\`, or control characters fail closed with `400 E_WORKTREE_ESCAPE`.

### 4. Telemetry & Opt-in Feedback
- Zero unsolicited outbound network calls.
- `send_feedback` / `helmroom feedback send` is strictly OFF by default (`E_FEEDBACK_DISABLED`, CLI exit 3) until explicitly enabled by a human.
