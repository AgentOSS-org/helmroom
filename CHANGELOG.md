# Changelog

All notable changes to Helmroom will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.4.2] - 2026-12-31

### Fixed
- Long figures in the bar at the top of a Hillclimb room are no longer written over each other. Each one has its own place, with the change under the value when they do not all fit on one line. In a narrow window the bar scrolls sideways, and pointing at a figure shows it in full.
- Names in the Hillclimb charts and in the timeline of ideas are no longer cut off at the edge or drawn on top of each other, also with every benchmark ticked. The benchmark table, its graph popup and the list of ideas stay readable in a narrow window.

## [1.4.1] - 2026-12-31

### New
- **Read what a hillclimb is learning.** The Brief now shows every insight, disproven myth and piece of research with its full title. Click one to read the whole write-up, the idea it came from, the research behind it and the benchmarks that measured it.
- **One set of Hillclimb roles for all your Captains.** Choose default models for each specialist role once in Settings (or with `helmroom progress roles --global`). Every Hillclimb Captain inherits them until you customize that Captain's Crew menu, and **Reset to global** restores the defaults at any time.

### Changed
- Switching Captains loads less data and opens large workspaces one folder at a time. When you return to a busy room, the Captain and crew show what they’re doing right away.
- Going back to a Captain or crewmate shows the room from what Helmroom already has, instead of loading it again. More rooms stay ready, and pointing at a Captain gets its room ready before you click.
- Text in the Hillclimb sheet is one comfortable size, long names wrap instead of being cut off, and briefs have more room to explain how the system works and link each learning to who found it, the benchmarks and the full report. Charts have round numbers on their axis and never mix two units.

### Fixed
- Benchmark groups in the Hillclimb sheet no longer come up empty with "No benchmarks match". A group with no results yet, or one that stays sealed until the final test, now says so.
- In a Hillclimb room, the bar at the top now says how many crew roles you have set, instead of always asking you to configure them. Role settings that arrive late show up in the open Crew menu without replacing your edits, and its Save button stays in view.

## [1.4.0] - 2026-12-31

Helmroom can now run a room that improves something step by step against a benchmark, and you decide where each Captain's crew runs.

### New
- **Hillclimb rooms.** Turn on Hillclimb in a Captain's header for work that is measured and repeated. A sheet at the top shows the benchmarks, the ideas tried and the brief. It cannot be turned off again for that room. The Crew menu there sets which models agents may start as scout, researcher, implementer, reviewer or evaluator, and whether every free model is allowed.
- **Cards in the chat.** Captains and crew can post decisions, notices, media comparisons and A/B picks. Your click is saved and wakes the room.
- **Choose where a Captain's crew runs.** The new Switchboard turns sandbox VMs on or off for each Captain, sets which VM providers to use and in what order, spreads work across them or moves on when one fails, and limits how many VMs there are. On the command line: `helmroom sandbox policy show` and `helmroom sandbox policy set`.
- **A guided setup on one screen.** Installing Helmroom in a terminal now goes straight into its setup. One screen shows the AI coding tools it found, the address, your project folder and where Helmroom opens. Enter saves that and starts Helmroom, and any row can be changed first. After that you can add Helmroom to Claude Code, Codex and Cursor. Run `helmroom setup` again whenever you like, or `helmroom setup --non-interactive` in a script.
- **Updates tell you what is new.** `helmroom update` now shows a "What's new" link to the release notes before and after it installs, and says when a running Helmroom still needs a restart. If a package manager installed Helmroom, it shows the command to upgrade with instead of replacing the files. `helmroomd update` does the same on a computer that only has `helmroomd`.
- **Use this machine's CLI logins inside sandbox VMs.** Turn on **Sync local CLI logins into VMs** on a sandbox profile, and the login file of an agent's Codex, Claude, Grok or Gemini CLI account is copied into that profile's VMs before its turn, so a subscription that is signed in here works there without a second sign-in. It is off until you turn it on and then holds for every Captain and crewmate on the profile. Only that one file is copied, one way, and never into the synced workspace. Antigravity (`agy`) keeps its login in a local daemon, so it cannot be copied. What is copied, the checks and the limits are in `docs/SANDBOXES.md`.

### Changed
- The Linux desktop app tries smoother scrolling and falls back to the previous display mode on the next launch if it crashes. On all desktops, you can keep working while links open and downloads save.
- Large rooms open faster and use less memory. When you reconnect, Helmroom can catch up on missed updates and show smaller previews of shared images.
- Opening a crewmate’s room uses less data. Busy crews also send fewer updates while you’re reading another room.
- **Smoother and quicker to use with a busy crew:** Scrolling and typing stay smooth while many agents are working, and switching between Captains and crewmates shows the room right away without anything jumping around. Going back to a room also brings you back to where you were reading.
- **Rooms and messages appear right away:** A message you send is in the chat the moment you press Enter, and the rooms you use most open without waiting. Long crew lists also scroll smoothly.
- **Help and status that fit on one screen.** `helmroom --help` now shows the commands most people need in two groups, and `helmroom help --all` lists every command. The new `helmroom status` says whether Helmroom is running and which AI tools are ready. Typing only `helmroom` opens the setup the first time and your command room after that. You can type `helmroom captain` where you used to type `helmroom mission`, and everything you already use keeps working.
- `helmroom open` now opens the desktop app only for the usual address, `http://127.0.0.1:7710`. Any other address opens in your browser, because the app would show a different Helmroom.

## [1.3.0] - 2026-12-30

### Added
- **Integrated VSCode-Style Bottom Terminal (``Ctrl+` ``):** Pop up a collapsible, resizable, multi-tab host terminal directly beneath any Captain or peer chat room while keeping the Captain sidebar and right Crew/Workspace rail visible:
  - **Local operator PTY daemon (`helmroomd`):** Cross-platform `portable-pty` backend (Linux/macOS `openpty` + Windows ConPTY) behind `axum` WebSockets (`helmroom.pty.v1`) with 1 MiB VT-boundary-safe scrollback replay across hide/reopen/reloads, bounded flow control, process-group / Windows Job Object cleanup on kill, mission teardown, and daemon shutdown, plus `--no-terminal` off switch.
  - **Fail-closed operator security:** Categorically denies any `Authorization` header (Captain, crewmate, worker, or operator bearer tokens), proxy headers, non-loopback binds, demo mode, and MCP/CLI access (`403`). Enforces strict loopback `ConnectInfo`, exact `Host` + same-origin `Origin`, custom `X-Helmroom-Terminal: 1` header, single-use 10 s `Sec-WebSocket-Protocol` upgrade tickets, scrubbed shell environments, and verified `helmroom_session` operator cookies on bootstrapped installs.
  - **Zero-cost-when-closed web drawer:** Lazy-loaded `@xterm/xterm` + `@xterm/addon-fit` chunk (`~98 kB` gzipped) that fetches zero bytes and mounts zero DOM nodes/sockets/timers while closed; imperative `ArrayBuffer` rendering paused while typing (`typingPause.ts`), drag/keyboard resize splitter, maximize/restore preserving drafts and chat scroll anchors, `×` Hide (keeps running shells alive) vs confirmed Kill, multiline paste confirmation, and WCAG AA verified dark/light 16-color ANSI palettes (32/32 pairings).
- **Hub Plate Captain Icons (80 Icons × 10 Enamel Colors):** Replaced generic Captain icons with an 80-icon cohesive Hub Plate system across 8 categories where every icon carries Helmroom's wheel hub and pairs with any of 10 maritime enamel colors (`<id>` or `<id>@<color>`), backed by a searchable keyboard-accessible picker with live color preview and backwards compatibility for all 16 legacy IDs and `emoji:` avatars.
- **Pin Human Ownership Guard & Anti-Junk Hygiene:** Protects human-created Pins (`local`, `operator:`, `system:`, or unrecognized creators) fail-closed with `403 Forbidden` against agent edits or deletions across HTTP, CLI, and MCP, while allowing crewmates to manage their own pins and Captains to manage their own and verified crew pins. Added anti-junk Pin hygiene guidance to Captain prompts and author provenance badges + author filtering in the Pins panel.

### Changed
- **MicroVM Sandbox UX Craft Pass — Honest Status, Plain Errors, Keyboard-Safe Dialogs:**
  - **The room follows a sandboxed turn.** Run statuses carry an additive `sandbox` note (`starting_vm` → `copying` → `running`, or `failed`), and VM rows are published while the turn still runs, so the room pill reads **Starting** and **Running** live instead of **Ready** until the turn ends. A VM that could not be made ready is reported as that (`boat could not start Atlas's VM (temporarily unavailable, HTTP 502).`), never as `Claude (claude, exit code 70) returned an error`, and the pill reads **VM start failed** next to the failed turn.
  - **Provider errors in plain words.** Hosted-provider failures are two lines: what happened (`boat rejected this API key.`, `boat is temporarily unavailable (HTTP 502). Try again in a moment.`, `Could not reach Daytona.`, `Daytona did not respond in time.`), then the call, the status and the provider's own words as plain text. HTML status pages and raw JSON bodies are never shown, hints follow the cause (an outage no longer suggests a new key), and the console marks the refused field (`aria-invalid` + `aria-describedby`), keeps **Nothing was saved.** visible and puts the technical line behind **Show details**. Profile cards say **Key rejected** for `401`/`403` instead of **Unreachable**.
  - **Which accounts work in a VM, per provider.** The readiness notice lists each provider the profile's agents use (`Claude ✓ ready for MicroVMs`, `Codex ✗ signed in on this machine only`, a token stored under a variable a VM is not given, or **No agent accounts connected yet**), tells Claude users to add a setup token (`claude setup-token`) and never an API key, and opens that provider's connect dialog in place. Codex, Gemini and Grok, which the console can only sign in on this machine, get advice that works (run the agent on this machine, or use a VM image where the CLI is already signed in) and no button that leads back to the same sign-in. A sandboxed room flags an account that cannot sign in before the first message, and a failed turn on such an account explains it instead of asking to reconnect the seat.
  - **Solo mode is said out loud.** A profile with no callback URL shows `Solo mode — agents in this VM can work and reply, but cannot spawn crewmates or message others until a Callback URL is set.` on the step after connecting, on its card, in the sandbox controls and in the room, with a link straight to the field; a Captain created in Solo mode no longer promises a crew.
  - **Connecting leads somewhere.** Picking a project or Captain turns the main button into **Use for <name>** with an **Open <Captain>'s room** follow-up; **Not now** says agents keep running on this machine until assigned. `boxd.sh` without the `boxd` CLI shows the install command, **Check again**, and keeps **Test & Connect** off until the program is found. The create form is locked while a test runs with a live status line, and a **Test connection** result is withdrawn the moment any field changes, so a stale green banner can never sit next to a field error.
  - **Live VM controls.** VMs are listed above profile assignment; exposed ports are rows (`Port 3000 · Private link · Copy · Open`) with the token masked, and the VM's own preview address is no longer replaced by the last exposed port; a copy keeps the name it was given; a disabled profile with a running VM says it may still cost money and offers **Enable profile** / **Pause VM**; **Paused** is one word everywhere, with the preview shown as **Available when resumed**.
  - **Profile cards and pickers.** A profile in use no longer shows a Delete button that is bound to fail: the card names what uses it and offers **Move and delete**, and the daemon's refusal names only real users (`still in use by 1 project and 2 VMs`). An inherited sandbox reads `boat.dev (from Atlas API)` so the provider name is never cut off, and long profile names no longer push card buttons around. One name per place: a card, a pill and a picker say `boat.dev` or `boxd.sh`, with the profile's name only when it was changed, and running without a sandbox is **This machine** (was `Helmroom host`, `Host (opt-out)` and `Local host opt-out`).
  - **Every dialog keeps the keyboard.** `Modal` traps `Tab` / `Shift+Tab`, makes the page behind it inert, moves focus in on open and back to the opener on close, lets an inner confirmation take `Escape` first, and takes a `closeDisabled` prop for work in flight, which shows the close button switched off. Destroy confirmations focus **Cancel**, and Pause ↔ Resume hands focus to its replacement.
  - **Contrast, text scale and narrow windows.** Primary buttons, helper text, field borders and the close button and labels of a dialog meet WCAG AA in both themes; machine size cards wrap instead of colliding at 125% and 150% text size; below 900 px the Settings navigation is one row of tabs, so the provider gallery is above the fold at 760×720. No new continuous animations.
  - **Fewer reads.** The connect flow reuses one `GET /v1/sandboxes/detect` reading and the daemon's own answer to a save, instead of reading detection and the profile list again.

### Fixed
- **Closable Dead Chat File Notice & Workspace Folder Links:** Clicking a missing shared-file link in chat now displays a calm, immediately dismissible notice (`×`, `Escape`, room switch, or opening another file) with a **Browse workspace** action instead of a stuck error bar. Clicking a shared workspace **folder** path (such as `flagship/v2-console`) now reveals, expands, scrolls to, and highlights that folder in the right-hand Workspace rail instead of reporting "not found"; the daemon also returns `400 E_INVALID_INPUT` for folder reads while keeping workspace-escape links reported as not found. Placed the chat file inspector inside the columns so it no longer overlaps top bars, and made file-pane error banners and in-flight loads cleanly dismissible via `×` and `Escape`.

## [1.2.0] - 2026-12-30

### Added
- **Provider-Native MicroVM Sandbox Onboarding:** **Settings → Sandboxes** now opens on a visual gallery of provider cards (**boat.dev**, **boxd.sh**, **E2B**, **Daytona**, **Fly Sprites**, **Rackbay**, plus **Custom CLI driver** and **Local host opt-out**) instead of a single generic form with a raw JSON box:
  - Each provider renders a bespoke, minimal quick-connect form that asks only for what is missing (`boat.dev` picks from native `Small`/`Default`/`Large`/`XLarge` machine size cards and auto-stop presets with zero JSON; credentials already present in the daemon environment or a local `boxd` CLI / `helmroom-sandbox-*` driver on `PATH` are auto-detected and usable with nothing typed).
  - **Test & Connect** probes the provider before saving (`verify_on_create: true`), keeping the form open with the redacted provider answer and hint on failure, and transitioning directly into a **Connected!** step with optional 1-click Project/Captain assignment and an account-auth readiness notice when connected accounts are host-OAuth-only.
  - Editing a profile uses the same provider-native form with **Test connection** (`probe-preview`) and opt-in **Advanced JSON overrides**, preserving unrecognized keys (`workspace_dir`, `state_dir`, `upload_cli`, etc.).
  - Added human-administrator endpoints `GET /v1/sandboxes/detect` (read-only env/CLI presence checks, zero secret values or subprocesses), `POST /v1/sandboxes/profiles/probe-preview` (ephemeral connection check against unsaved or stored credentials), and additive `verify_on_create` on `POST /v1/sandboxes/profiles`.

### Fixed
- **Accurate Official MCP Registry Description:** Updated `[channels.mcp_config].description` in `release.toml` so `dev.helmroom/helmroom` accurately describes `https://mcp.helmroom.dev/mcp` as a hosted Helmroom Q&A/docs desk that logs questions and does not run agents.
- **Bounded Web Test Object Assertion Errors:** Preloaded `web/test/short-assert.mjs` in `npm test` so failing object/DOM-element comparisons report a concise one-line `AssertionError` instead of serializing full React fiber trees.

## [1.1.1] - 2026-12-29

### Added
- **Skill Proposal Conflict Guard & CLI/MCP Review Commands:** Prevents outdated pending skill proposals from silently overwriting newer approved edits:
  - Migration `030` records each `update_skill` proposal's base revision (`base_fingerprint` SHA-256 over metadata and every file's path, executable bit, and content hash, plus `base_updated_at`, `superseded_by_proposal_id`, and `outdated_by_proposal_id`) and adds the `'superseded'` status.
  - A newer update proposal from the same agent for the same skill atomically supersedes that agent's older pending proposal, while proposals from different agents are surfaced as competing and marked outdated when one is approved.
  - Approval fails closed with `409 E_CONFLICT` when the skill on disk has changed since the proposal was filed, naming the winning proposal and differing paths; explicit `force=true` / `--force` performs an audited overwrite.
  - Added `helmroom skill proposal show|approve|reject` CLI commands (with `--force`) and `skill_proposal_approve` / `skill_proposal_reject` MCP tools.
  - Updated the Skills panel to badge competing and outdated proposals above live diffs against the current skill files, require confirmed **Overwrite anyway** for outdated proposals, and link superseded history entries to their replacement.
- **MCP Registry Endpoint Configuration:** Declared the live remote MCP server endpoint (`https://mcp.helmroom.dev/mcp`) in `release.toml` for automated MCP Registry publishing.

### Changed
- **Wave 3.5 Web & Desktop (WebKitGTK) Performance — Per-Row Status Store, Lighter Room Sync & Shared Live Beat:**
  - Moved live agent run statuses out of `App` into `lib/runStateStore.ts` (`useSyncExternalStore`) so each status report redraws only the affected Captain or crewmate row (`CaptainSidebar` draws `205 → 18`, `CrewRail` `190 → 16`, crew-row draws `19,367 → 1,271`, `0` `App` draws per status report).
  - Reduced redundant active room detail fetches on routine crewmate status events (`69 → 1` reads, `20.2 MB → 0.29 MB`) and wired fleet-wide crew reads to `terminal_limit=48` while keeping accurate `"Past crew"` counts (showing `"…"` until a Captain's full crew is loaded, degrading cleanly on older daemons).
  - Replaced dozens of independent 60 fps CSS animations on busy indicators (wave bars, status dots, model-state dots, thinking dots, header progress bar, avatar halo) with a single shared 0.8 s beat (`lib/liveBeat.ts`, `opacity`/`transform` only, pausing while typing and on hidden pages).
  - Measured on Linux WebKitGTK 2.50.4 (32 Captains / 956 crewmates): main-thread CPU idle `11.6% → 1.4%`, busy fleet at rest `85.9% → 11.2%`, and watching a 300 events/s storm `81.3% → 33.5%`; Chrome `busyCaptains` bytes fetched `27.08 MB → 6.71 MB` and keystroke p95 `23.0 ms → 17.8 ms`.

## [1.1.0] - 2026-12-29

### Added
- **Compact Silent Turn Read Receipts:** Silent agent turns (`[SILENT]`, backtick/fenced variants, and multi-block `[SILENT]\n\n[SILENT]` outputs) now render as a slim, muted inline receipt (`✓ <name> read and decided not to reply · <time>`) in chatrooms, chatter drawers, peer conversations, and Fleet Map popups instead of full raw `[SILENT]` bubbles.
- **Additive Slim Crewmate Query Parameters:** `GET /v1/workers` now accepts optional `active_only=1` and `terminal_limit=N` parameters while preserving full backward compatibility when omitted.

### Changed
- **Wave 3 Daemon Performance — Bounded Run Memory/CPU & Instant `POST /v1/chat` Under Write Load:**
  - Replaced the `O(lines × workspace_files)` linear `pre_paths` scan on async Tokio threads with O(1)-per-line structured tool-call path extraction (`ObservedPaths`, bounded per line and per run) and compact 24 B/file `RunDiskSnapshot` snapshots with file/folder/time budgets and expanded artifact-tree pruning (`dist-server`, `pyenv`, `toolchain`, `cache`, `chunks`, `ranges`, `bloodshot`, etc.).
  - Moved blocking harness stdout/stderr/exit tailing, post-run disk bookkeeping, streaming `models.dev` parsing, and interactive HTTP write handlers (`POST /v1/chat`, broadcast, spawn, steer, stop, cancel, mission/profile updates) onto the blocking pool, with 30 s positive CLI path caching, 200-row fair chunked bulk-writer transactions, 15 s background passive WAL checkpointing, and automated upkeep pruning legacy `>2,000`-row `shared_files` missions.
  - Omitted idle terminal entries from `/v1/topology` `worker_run_states` and bounded full workspace listings at 50,000 files (`truncated: true`).
  - Measured on a 32-Captain / 956-crewmate / 50,000-file fixture: daemon CPU with 17 live runs `572% → 7%` of a core, `RssAnon` `200 MiB → 43 MiB`, `POST /v1/chat` p50 under write load `2,123 ms → 5.8 ms`, `/v1/topology` `1,413 KiB → 967 KiB`.
- **Wave 3 Web & Desktop (WebKitGTK) Typing Responsiveness & Mission-Scoped Crew Sync:**
  - Replaced `ChatComposer`'s `height: auto` + `scrollHeight` layout-effect thrash with a zero-reflow CSS grid `AutoGrowTextarea` across main chat, peer conversations, and Fleet Map popups (`377` `scrollHeight` reads / `427` inline style writes → `0 / 0`), with referentially stable props so live SSE bursts never re-render the composer.
  - Switched `worker.*` SSE refreshes from global fleet-wide `GET /v1/workers?lite=1` fetches to coalesced per-Captain `GET /v1/workers?mission_id=<id>&lite=1` syncs with structural sharing (`21.0 MB → 6.5 MB` crew bytes, Captain list reads `18 → 1`), decoupled `ChatRoom` from global fleet arrays, bounded the bottom message tail to 75 rows, and paused non-spinner main-thread busy animations while typing (`data-typing`) with 320 ms status coalescing for WebKitGTK.
  - Measured under 300 events/s on 32 Captains / 977 crewmates (6 busy): Linux WebKitGTK 2.50.4 main-thread CPU `29.6 s → 14.1 s`, keystroke p50/p95 `23 / 50 ms → 13 / 30.5 ms`, backspace p50/p95 `21.5 / 44.5 ms → 13 / 27.5 ms`; Chrome style recalc `2,335 ms → 387 ms`.

### Fixed
- **Stop Mangling Local Chat Replies with `[REDACTED]` / `[REDACTED_EMAIL]`:** Removed outbound telemetry `redact_secrets()` from local Captain/crewmate chat replies, live tool/progress previews, and local process-start errors so normal words (`task-`, `desktop`, `disk-`), filenames/versions (`@2x.png`, `lyot@0.1.5`), and local `file://` paths render verbatim. Outbound `helmroom doctor`, `helmroomd doctor`, opt-in `feedback`, and sandbox driver error redaction remain intact.
- **Multi-Block `[SILENT]` Suppression & Normalization:** Extended `is_silent_turn_reply` to recognize repeated multi-line `[SILENT]` blocks (`[SILENT]\n\n[SILENT]`) and fenced/backtick forms, preventing leaked double-`[SILENT]` chat bubbles on quiet internal wakes and normalizing human-turn silent replies to canonical `[SILENT]`.

## [1.0.11] - 2026-12-29

### Added
- **Automatic Desktop App Relaunch on Update & Restart:** `helmroom-desktop` now tracks its startup binary fingerprint (`dev`/`ino`/`len`/`mtime` on Unix, `.old` / `len`/`mtime` on Windows, `" (deleted)"` on Linux) and exposes `desktop_shell_info` and `relaunch_desktop_app` Tauri lifecycle commands. Clicking **Update & Restart** inside the desktop app automatically relaunches the newly installed `helmroom-desktop` executable once the updated daemon and console verify online, and updating externally via CLI (`helmroom update`) displays a 1-click **Relaunch Desktop** banner in any open window.

## [1.0.10] - 2026-12-28

### Added
- **MicroVM Agent Sandboxes (Backend, 7 Drivers & Web Console):** Captains and crewmates can now run their provider CLIs inside isolated MicroVMs instead of on the Helmroom host (agents without a sandbox profile continue running on the host unchanged):
  - Built-in drivers for **Rackbay**, **boxd.sh**, **boat.dev**, **E2B**, **Daytona**, **Fly Sprites**, and extensible **`custom_cli`** drivers, supporting `shared_captain` (one VM per Captain) and `isolated_per_agent` (fork-per-crewmate) topologies.
  - Migration `029_microvm_sandboxes.sql` with ChaCha20-Poly1305 encrypted write-only credentials (`aws-lc-rs`, key stored outside SQLite with `0600` permissions), strict zero-host-fallback enforcement, `helmroom sandbox` CLI commands and `--sandbox` / `--no-sandbox` assignment flags, read-only `sandbox_status` MCP tool, and full documentation in [`docs/SANDBOXES.md`](docs/SANDBOXES.md).
  - Full Web Console screens: **Settings → Sandboxes** (profile CRUD, capability badges, write-only secret keep/replace/clear, live Probe, active VM overview), Project/Captain/Crewmate inheritance pickers, and a room header MicroVM status pill with capability-gated **Pause**, **Resume**, **Fork**, **Snapshot**, **Restore**, **Expose Port**, and **Destroy** controls plus SSE live refresh.
- **Bundled `helmroom-desktop` in Signed Releases:** Release archives for Linux `x86_64`, macOS ARM64, macOS Intel, and Windows `x64` now bundle `helmroom-desktop` (`.exe` on Windows) alongside `helmroom` and `helmroomd` so `helmroom update` and the installers upgrade the desktop app automatically.
- **Actionable Harness Error Diagnostics:** Provider CLI failures (including Gemini `agy` exit-0 empty runs on resumed sessions, stale sessions, context limits, auth/quota errors, missing binaries, and network timeouts) now append targeted `Suggested fix:` guidance directly in the failure message.

### Changed
- **Unlimited Constant-Memory Streaming Workspace Downloads:** Removed the legacy `50 MiB` desktop download cap, `64 MiB` server non-range cap, and `256 MiB` binary file inspection/streaming cap across `helmroom-store`, `helmroom-server`, `helmroom-desktop`, and the web console via off-main-thread chunked Tauri download commands (`.part` temp files with atomic placement and abort cleanup) and native same-origin browser attachment streaming.

### Fixed
- **Video Player Early Stop & Scrubber Jump (`>4 MiB` Videos):** Unified raw media, transcoded WebM/Ogg, asset, and download serving onto O(1)-memory `64 KiB` streaming for exact RFC 9110 byte ranges (including open-ended `Range: bytes=0-` and mid-video seeks) without truncating responses at `4 MiB`, fixing WebKitGTK/GStreamer hitting early EOS partway through videos and snapping the scrubber to the end. Added `-reserve_index_space 200k` to transcoded WebM files for instant seeking.
- **Cross-Platform CLI Stack & Guest Process Portability:** Moved CLI execution onto an explicit `8 MiB` thread stack (fixing Windows `1 MiB` stack overflows on `helmroom completions`), added BSD `stat -f` fallback for sandbox workspace sync, and added portable session-leader and recursive process-tree stop fallbacks when `setsid` is absent.

## [1.0.9] - 2026-12-28

### Added
- **Update Release Notes Link:** `helmroom update` and `helmroom update --check` now print a direct link to the release notes for the new version, and `README.md` links `CHANGELOG.md`.

### Fixed
- **Verified Update Verdict & Desktop Boot Handoff:** Prevents users from ever landing on a stale embedded `tauri://localhost` bundle or a half-restarted UI after updating or starting Helmroom:
  - Raised the desktop shell's `/healthz` read/write timeout from `500 ms` to `2,000 ms` and added a 120 s background readiness watcher that transitions the desktop window from `tauri://` to `http://127.0.0.1:7710/` as soon as a migrating or slow-starting daemon comes online.
  - Extended the post-update/restart wait budget from 25 s to 90 s and required **both** `/healthz` (matching the exact target version) **and** a `no-store` `GET /` console HTML check before reloading or navigating directly to `http://127.0.0.1:7710/`.
  - Added an embedded-shell `"Starting Helmroom daemon…"` boot gate (with a remote-daemon Settings escape hatch) and a loop-guarded live UI-vs-daemon version check (`__HELMROOM_UI_VERSION__`) on connect and SSE reconnect so CLI `helmroom update` also reloads cleanly into the matching console.

## [1.0.8] - 2026-12-28

### Added
- **Pan, Zoom & Expandable Workspace File Inspector:** Added 4-way click-and-drag panning, cursor-anchored `25%–400%` zoom (`Fit`, `−`, `%`/`100%`, `+`, `Ctrl/Cmd + scroll` / pinch, double-click toggle, keyboard shortcuts) for PNGs/SVGs without top/left flexbox clipping, click-and-drag panning for unclipped zoomed PDFs, an Expand / Restore full-width button, uncapped pane resizing, and horizontal scrolling on wide Markdown blocks.
- **Free macOS & Windows CI + Desktop Gate:** Added `Tests on macOS` (`macos-15`), `desktop/src-tauri` `clippy -D warnings` & unit tests, and live `helmroom demo --once` smoke checks on both macOS and Windows in `release-desktop.yml`.
- **Standalone Verification & Benchmark Suites:** Added standalone `loom/` (32 exhaustive concurrency tests for the 4-reader WAL pool and turn inbox), `fuzz/` (5 libFuzzer targets + seed tests), `kani/` proof harnesses, `benches/` (Criterion benchmarks), `.config/mutants.toml`, and `docs/VERIFICATION.md`.
- **Property-Based & Web Unit Test Suites:** Added a 343-test `proptest` Rust suite (catching and fixing 6 edge-case bugs in `helmroom-core`) and 164 zero-dependency `node:test` frontend unit tests wired directly into `tests/web-gate.sh`.

### Changed
- **Wave 2 Console Responsiveness (~1,300× Faster Typing Under Load):** Eliminated content-sized grid double-layouts (`.app-columns`), added 80 ms SSE frame batching, Markdown parse caching, `content-visibility`, GPU-only animations, and debounced draft persistence — cutting keystroke latency during 300 events/s storms on 25-Captain / 538-crewmate fleets from `30,348 ms` p50 to `23.2 ms` with zero >50 ms long tasks.
- **Wave 2 Backend & SQLite Performance:** Added migration `028_large_db_indexes.sql`, bounded `shared_files` to 2,000 rows per mission, made `/v1/models` and `/v1/accounts` non-blocking, halved `/v1/topology` and `/v1/workers?lite=1` latencies, and sped up 20k-file run recording by 23×.
- **Directory-Capability Filesystem Hardening (`cap-std`):** Replaced raw path operations across workspaces, attachments, and skills with open-handle `ScopedDir` resolution (`cap-std` + `cap-fs-ext`), eliminating symlink/TOCTOU escapes and resolving OS root aliases (`/var` → `/private/var`, `\\?\C:\`) across Linux, macOS, and Windows.
- **Consistent Crew Drawer Alignment:** Right-aligned the `Inactive` drawer count to match `Past crew` without parentheses.

### Fixed
- **Windows & macOS CLI, Desktop & Runtime Fixes:** Resolved Windows npm `.cmd` shims directly to `node.exe` (fixing multiline/long prompts), added native Windows process stop/cancel and exited-agent detection, switched to `CREATE_NO_WINDOW` and `%SystemRoot%\System32\tar.exe`, added missing `desktop/src-tauri/icons/icon.ico`, sanitized Windows device-name downloads, appended `nvm`/`fnm`/`volta`/Homebrew directories to every spawned CLI's `PATH`, fixed stock macOS clipboard image paste without `pngpaste`, allowed Windows CLI paths with backslashes, and added bounded RFC 9112 §9.6 body draining before JSON `413` responses to prevent Winsock `WSAECONNABORTED`.
- **Base Web, Desktop & Download Errors:** Added daemon-restart reconnect banner & offline boot recovery, clean recovery on external Captain/crewmate deletion, `dragDropEnabled: false` for Windows HTML5 drag-and-drop, CJK IME `Enter` guard, draft/attachment preservation across rapid sends and Map popups, unclipped controls on short viewports, desktop double link-open fix, and actionable Tauri desktop download error surfacing.
- **CLI, Auth, Uninstall & Security:** Fixed `helmroom uninstall --purge-data` to stop the daemon and remove data/config/state directories cleanly, returned structured JSON `413`/`404` API errors, enforced Captain-scoped cancel/compact/clear isolation, added live SSE updates on account mutations, and capped `models.dev` catalog waits.
- **Supervisor Turn Lifecycle, Scheduler & Providers:** Fixed Grok sign-in CPU spin, Codex/Grok/Pi leading `-`/`@` prompt escaping, Claude subagent premature 25s turn timeout, Stop/cancel races while starting/queued, one-shot timer drops when busy, orphan pin cleanup on Captain/crewmate delete, `[SILENT]` persistence across restarts, and 0% 5h auto-routing / disabled seat fallback.

## [1.0.7] - 2026-12-24

### Added
- **Configurable Agent Inactivity Timeout & Clean Live Crew Counts:** Added an `Agent inactivity timeout` setting (`15m`, `30m` default, `1h`, `4h`, `24h`, or `Off`) in Settings. Idle crewmates and Captains past the timeout transition to muted `Inactive` status, are excluded from Captain count dots, live `CrewRail` trees (moved into a collapsible `Inactive (N)` section), `FleetPlane` active crew counts, and `BroadcastModal` live counts, and wake immediately when messaged.
- **Agent-Visible Skills View & Deterministic Skill Pull Tracking:** Added migration `026` (`skill_pulls` and per-turn `skill_pull_runs` deduplication) to deterministically increment skill pulls when a Captain or crewmate reads a skill via HTTP/MCP (`helmroom skill show`/`files`/`read`) or via structured harness tool calls across all 7 providers (excluding operator UI clicks and plain assistant prose), streaming live `skill.pulled` SSE updates. Both the full-page Skills workbench and chatbox Skills modal now provide `Visible` / `All` / `Pulled` filters, an agent perspective selector, provenance badges (`Global`, `Project`, `Captain`, `Crewmate`), per-row `Pulled ×N` / `Not pulled` pills, and a Pull Activity breakdown.
- **Crewmate Visibility for Pins:** Every Captain, project, and global pin now has an explicit `visible_to_crewmates` setting (migration `025`, existing pins stay visible). Captain-only pins are hidden from crewmates in HTTP, MCP, CLI, event summaries, and prompt context, and crewmates cannot edit or delete them. Set it with `helmroom pin add --captain-only` or `--crewmates-visible <true|false>`, `visible_to_crewmates` in the HTTP and MCP APIs, or the `Captain only` / `Captain & Crewmates` control in the console.
- **Full-Page Pins:** Sidebar `Pins` (`Alt+P`) now opens a full-width workspace with scope tabs, project and Captain filters, visibility filters, tags, and search across every pin.
- **Provider-Verified Prompt Cache Status:** Helmroom now reads the cache lifetime Claude reports for each turn (1 hour or 5 minutes) and stores it with that turn's cached, written, and uncached token counts (migration `027`). The chat header counts down only a lifetime the provider reported. Every other provider shows the last turn's hit rate and age instead of an assumed 5-minute countdown. Clearing or compacting context, or switching provider, account, or model, resets it.
- **Crew Default in Agent Briefings:** Captains and crewmates are now told the configured default crewmate provider, model, and reasoning level, and to spawn with it unless that plan is out of headroom or you ask for something else.

### Changed
- **1 MiB Message & Prompt Limit:** Raised chat, broadcast, mission, scheduled, handoff, and goal limits from 8 KiB to 1 MiB (`MAX_MESSAGE_BODY_BYTES`, 2 MiB JSON HTTP cap, and automatic `.helmroom/messages/` spill-to-file for >128 KiB CLI argv prompts) and lifted streamed reply caps from 8 KiB to 1 MiB.
- **Low-Latency UI & Concurrent WAL Backend:** Added a 4-connection read-only SQLite WAL reader pool, `/v1/workers?lite=1`, bounded workspace preview/browse lookups (eliminating full-table scans on large workspaces), 30-second cached provider probes, `run_status` embedded directly on `agent.state` SSE events, and `spawn_blocking` on hot read handlers. Isolated composer drafts and 1Hz clocks from `App`/`ChatRoom`, memoized major panels, scoped SSE refreshes to the active room, and removed redundant 2.5s polling while SSE is connected.
- **Chatbox Pins Modal:** `Pins` in the chat header and `Pin` on a message open a modal scoped to the current Captain or crewmate room and its project, with a `Full view` button. New Captain pins default to `Captain only`; new project pins default to `Captain & Crewmates`.
- **Crewmate Spawn Prompts up to 1 MiB:** Spawn prompts now share the chat message limit instead of stopping at 16 KiB.

### Fixed
- **OpenCode and OpenCode Go Reasoning Levels:** `opencode run` has no `--variant` flag, so every turn with a reasoning level failed. The level is now sent as `provider/model#level`, and messages that start with `-` are no longer read as flags.
- **Pin Command in Agent Briefings:** Captains were told to run `helmroom pin create`, which does not exist. The briefing now lists `helmroom pin add|list|show|edit|delete`.

## [1.0.6] - 2026-12-23

### Added
- **Broadcast to All Captains (and Optional Active Crewmates):**
  - Added human-operator-only `POST /v1/chat/broadcast` (fail-closed `403 Forbidden` for Captain and Crewmate tokens) targeting all active Captains by default, with optional `project_id`, deduplicated `mission_ids`, and `include_crewmates` (delivers to every non-terminal crewmate under targeted Captains while skipping spun-down/failed/merged crewmates), partial-failure resilience, and `chat.broadcast` audit logging.
  - Added CLI parity via `helmroom chat broadcast <message> [--project <id>] [--mission <id>...] [--include-crewmates|--all-agents] [--json]`.
  - Added a balanced 2x2 sidebar tools bar (`Pins | Timers / Skills | Broadcast`, `Alt+B` shortcut) opening a centered **Broadcast** modal over the active chatroom with `All Captains`, `By Project`, and `Pick Captains` targeting, an unchecked-by-default `Also include active crewmates (+N)` toggle, `sessionStorage` draft persistence, `Ctrl+Enter` submit, and a clickable per-Captain/Crewmate delivery receipt.

### Changed
- Updated `CONTRIBUTING.md`, `CLA.md`, `NOTICE`, and PR template to reflect closed external contributions while keeping the DCO workflow intact.

## [1.0.5] - 2026-12-23

### Added
- **Chatbox Modals for Timers & Skills:** Clicking `Timers` or `Skills` in the chat header strip now opens a centered modal right over the active chatroom (matching `Pins`, with backdrop/`Esc` dismiss and a `Full view` toggle) while keeping sidebar navigation full-page.
- **Timers Full-Width Redesign, 24h Audit Console & Permanent Auto-Purge:** Redesigned the Timers workspace to span full width with a 3-tile summary strip, filtered the default `Scheduled` tab to active/paused recurring or future timers only, moved completed and past-due one-shot timers into a monospace `Audit (24h)` console with `Clear all`, and added automatic permanent deletion after 24 hours in `helmroomd` (`purge_expired_schedules`).
- **Native Clipboard Image Paste (`Ctrl+V`) Across Browser & Desktop:** Added Tauri `read_clipboard_image` IPC (`wl-paste`/`xclip` on Linux, plus macOS/Windows), `navigator.clipboard.read()` fallback, and fixed `extractClipboardFiles` so pasting screenshots with `Ctrl+V` works reliably in both browsers and Linux WebKitGTK desktop.

### Fixed
- **Crew Count Jumping Above 500 Workspace Workers:** Raised `list_workers` limit from `500` to `10,000` (prioritizing active crewmates over terminal history in canonical tree order) and guarded global refreshes in `App.tsx` so slower workspace syncs never overwrite fresher per-mission crew lists.
- **Draft Message & Attachment Persistence Across Tabs:** Lifted per-room drafts (`sessionStorage`-backed) and pending attachments into `App.tsx` so switching to Timers, Skills, Map, or Settings never wipes an unsent message.
- **Skills "Proposed changes" Multi-File Layout:** Added `flex-shrink: 0` on `.proposal-file-card` so large proposals no longer squash into thin slivers, plus collapsible per-file rows with `Expand all` / `Collapse all`.
- **Native Desktop Workspace Downloads:** Added `allow-save-download-to-downloads` to Tauri desktop capabilities so workspace file downloads save cleanly to Downloads in the native desktop window.
- **Responsive Full-Width Layout (`<=1240px`):** Fixed `.app-columns-map` media queries so full-page Skills, Timers, and Map views never leave an empty right column on medium viewports.
- **Security Hardening:** Sandboxed raw workspace file previews so scripts never execute on the console origin, and fail-closed MCP session generation if the OS random source fails.

## [1.0.4] - 2026-12-23

### Added
- **Workspace File Downloads:** Download any workspace file straight to your Downloads folder from the file inspector header, binary fallback cards, right-hand workspace list, and 2D Fleet Map chips (`?download=1` sanitized RFC 5987 `Content-Disposition: attachment`, plus native Tauri `on_download` and `save_download_to_downloads` IPC with collision-safe naming).
- **Inline PDF Viewer:** Render multi-page PDFs directly inside the workspace file pane with page navigation and zoom controls via a cached server-side renderer (`/workspace/pdf-info`, `/workspace/pdf-page`) that works in Linux WebKitGTK desktop as well as browsers, with automatic native PDF iframe fallback.
- **Interactive Spreadsheet Viewer:** Zero-dependency client-side viewer for `.xlsx`, `.ods`, `.csv`, and `.tsv` files with sheet switcher tabs, sticky column/row headers, Excel date formatting, row filter search, click-to-copy cells, `Preview | Source` toggle for CSV/TSV, and a clean download card for legacy `.xls` files.
- **Drag-to-Reorder Captains & Projects, Rename Projects, & Nested Projects (`024_sidebar_sort_order.sql`):** Drag Captains above/below one another within or across projects, rename projects inline via the sidebar pencil button (`PATCH /v1/projects/{id}`), drag projects to reorder siblings or nest up to 4 levels deep (`POST /v1/projects/reorder`), use `Alt+ArrowUp`/`Alt+ArrowDown` keyboard reordering, and manage order/nesting from the CLI (`helmroom mission reorder`, `helmroom project rename|reorder|create --parent`).
- Added a light-mode walkthrough GIF (`docs/assets/helmroom-walkthrough-light.gif`) to `README.md`.

### Fixed
- **Live Plan Usage Accuracy & Background Auto-Refresh:**
  - Fixed Codex usage jitter and ChatGPT Pro 7-day weekly window misclassification by reading the latest tail `rate_limits` event, classifying windows by actual duration (`window_minutes` / `limit_window_seconds`), preventing local rollout scans from overwriting fresher remote `wham/usage` values, and excluding optional `codex-code-review` quota from the main coding headline.
  - Fixed Grok Build quota remaining stale at 100% on cold leader startup by raising the CLI probe timeout to 15s with retry and surfacing `payAsYouGo` details and real error diagnostics.
  - Fixed Claude multi-seat HTTP 429 bursts by serializing same-provider seat probes with stagger, retrying 429s, and falling back to unified headers on manual/post-turn refreshes (never opening 5h windows on idle polls).
  - Removed destructive local overwrites from `GET /v1/usage` and added a single-flight background `LiveUsageRefresher` (startup, 90s periodic, and debounced post-turn refresh) broadcasting live `usage.updated` SSE updates to the sidebar.
- **MP4 Playback Fallback:** Automatically switch `.mp4`/`.m4v`/`.mov` videos to cached WebM transcode when a WebView loads the container with `videoWidth === 0` (missing H.264 decoder) in both `WorkspaceFilePane` and inline chat `MarkdownBody`, with a live conversion pill.

## [1.0.3] - 2026-12-23

### Added
- Slim centered Pins modal pane (`This Room | Project | Global | All` room scoping, scannable rows with inline Markdown expansion, top-right `Pin` action in ChatRoom header) plus a slim clickable `Pins · Timers · Skills` metadata strip below the Captain's name.
- Auto-generated skill slugs on create (live preview, collision handling, zero manual slug input required), spacious Skills Library workspace with drag-and-drop file uploads, and **Agent Skill Proposals** (`023_skill_proposals.sql`, `helmroom skill propose`, human-only diff review and one-click Approve/Reject).

### Changed
- Rewrote `README.md` in plain English for public launch and enabled public GitHub repository links across `helmroom.dev` and `get.helmroom.dev`.
- Set `opt-level = "s"` in `[profile.release]` to shrink release CLI binaries to 5.75 MB and improve cold-start latency.

## [1.0.2] - 2026-12-23

### Added
- Added `helmroom open` (alias `helmroom up`, plus default interactive bare `helmroom`) to automatically start `helmroomd` if not running and open native `helmroom-desktop` or the browser at `http://127.0.0.1:7710`.
- Converted `helmroom-desktop` into a live self-updating shell that navigates to `http://127.0.0.1:7710/` once the daemon is healthy (falling back to bundled assets offline), and extended the self-updater to swap `helmroom-desktop` when present.
- Updated `install.sh`, `install.ps1`, `helmroom.dev`, `README.md`, and `AGENT_GUIDE.md` with the 2-step `install` -> `helmroom open` quickstart, signed self-update docs, and all 7 supported providers including Grok Build.

### Fixed
- Added `X-Helmroom-Protocol` to `tauri_cors_layer` `Access-Control-Allow-Headers` so native `helmroom-desktop` requests to `127.0.0.1:7710` pass CORS preflight cleanly.
- Removed `devUrl` (`127.0.0.1:5173`) from default `desktop/src-tauri/tauri.conf.json` into opt-in `desktop/src-tauri/tauri.dev.conf.json` so all standard builds target production by default.

## [1.0.1] - 2026-12-23

### Added
- Signed self-update across CLI (`helmroom update`, `helmroom restart`), daemon (`GET /v1/system/update`, `POST /v1/system/update/apply`, `POST /v1/system/restart`), and Settings -> Daemon UI, verifying pinned YubiKey OpenSSH signatures on `releases.json` and `SHA256SUMS`, strictly refusing downgrades, atomically swapping `helmroom` and `helmroomd`, and cleanly restarting the daemon.
- Bottom-left VS Code-style version and update status bar in the web/desktop sidebar showing the running version and whether a newer verified release is available on `get.helmroom.dev`.
- First-class **Grok Build** (`grok`) provider support (7 total providers) with `~/.grok/bin/grok` resolution, headless `stream-json` execution and `-r` session resumption, `GROK_HOME` multi-account seat isolation, live model discovery (`models_cache.json` and `grok models`), `grok usage --json` quota probing, and browser OAuth / device-code login flows.

## [1.0.0] - 2026-12-23

### Changed
- Rebranded product, crates, binaries, desktop bundle, CLI, daemon, and website from Captain to **Helmroom** (`helmroom`, `helmroomd`, `helmroom-site`, `helmroom-desktop`, `helmroom.dev`, `org.agentoss.helmroom`) while keeping **Captain** and **Crewmate** as the in-app agent roles.
- Added lossless non-destructive migration from legacy `org.agentoss.captain/captain.db` into `org.agentoss.helmroom/helmroom.db`, protocol header `X-Helmroom-Protocol: 1` (with `X-Captain-Protocol: 1` compatibility), and `HELMROOM_*` env vars (with `CAPTAIN_*` fallback).

### Added
- Initial v1.0.0 release of `helmroom-core`, `helmroom-store`, `helmroomd` (`127.0.0.1:7710`), thin `helmroom` CLI, `helmroom-desktop` (Tauri 2 native desktop app), embedded React 19 web console, and `helmroom-site` (`127.0.0.1:8710`).
- Native harness adapters for 6 user-owned provider plans: Claude (`claude`), Codex (`codex`), Gemini (`agy`/`gemini`), OpenCode (`opencode`), OpenCode Go (`opencode`), and OpenRouter (`pi`).
- Structured Option A headless streaming with persisted harness `session_id` resume, scoped chatrooms, shared workspaces, pins, scheduled timers, and reusable skills.
- Unified `mission.message` coordination across Human -> Captain, External Agent -> Captain (via CLI or `/mcp`), and Captain <-> Captain with hop-depth and cycle fences.
- Instant `<15s` trial via `helmroom demo` (ephemeral simulated 3-worker mission with real diffs and inbox interaction) and auto-started local `helmroomd` sidecar in the desktop app.
- VPC `handle + password` operator authentication (Argon2id, rate limits, `HttpOnly` cookies, SSH `helmroomd reset-password`), scoped bearer tokens, MAC-bound `Mcp-Session-Id`, append-only audit log, pre-migration SQLite snapshots, and default-OFF opt-in `send_feedback`.
- Multi-actor TLA+ formal specifications (`specs/WorkerLifecycle.tla`, `specs/MissionMessaging.tla`, `specs/ScopedChatTree.tla`, `specs/ScheduledPrompts.tla`) checked by `everystate` with negative controls and live trace conformance.
