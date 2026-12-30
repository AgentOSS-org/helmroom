# MicroVM sandboxes

Helmroom can run a Captain's or a crewmate's provider CLI inside a MicroVM instead of on the machine the daemon runs on. Which VM, at which provider, is described by a **sandbox profile**. Nothing changes for agents that have no profile: they run on the Helmroom host exactly as before.

This page covers Phase 1: the backend, seven drivers, the HTTP API, the CLI and the MCP tool. The console screens are built on top of the HTTP API described here.

> **Status.** Every driver is tested against a stand-in for its provider (a mock HTTP server or a mock program), and whole turns are tested against a stand-in Rackbay that runs guest commands locally. No driver has been run against a live provider account yet. The list of what is unverified per provider is at the end of this page.

## Contents

- [How it fits together](#how-it-fits-together)
- [Backends and what each can do](#backends-and-what-each-can-do)
- [Profiles](#profiles)
- [Who runs where](#who-runs-where)
- [What happens in a turn](#what-happens-in-a-turn)
- [The guest](#the-guest)
- [Security model](#security-model)
- [Lifecycle](#lifecycle)
- [HTTP API](#http-api)
- [CLI](#cli)
- [MCP](#mcp)
- [Events and audit](#events-and-audit)
- [Limits](#limits)
- [Writing your own sandbox driver (`custom_cli`)](#writing-your-own-sandbox-driver-custom_cli)
- [Not yet verified against live providers](#not-yet-verified-against-live-providers)

## How it fits together

| Piece | Where | What it does |
| --- | --- | --- |
| Contract | `crates/helmroom-core/src/sandbox.rs` | Ids, kinds, topology, states, the capability matrix, profile and instance types, request and response types, and every input check. |
| Store | `crates/helmroom-store/src/sandbox.rs`, migration `029` | Tables `sandbox_profiles` and `sandbox_instances`, the `sandbox_profile_id` column on projects, Captains and crewmates, and the rule that decides which profile applies. |
| Drivers | `crates/helmroom-server/src/sandbox/` | One `SandboxDriver` per backend, and the `SandboxManager` that owns profiles, VMs and the workspace copy. |
| Seam | `crates/helmroom-server/src/supervisor_sandbox.rs` | The single place where a turn is started either on the host or in a VM. |
| API | `crates/helmroom-server/src/sandbox_api.rs` | HTTP routes and the read-only MCP tool. |
| CLI | `crates/helmroom/src/sandbox_cmd.rs` | `helmroom sandbox …`. |

**A turn on the host is untouched.** The seam decides with one atomic load whether any sandbox profile exists at all. If none does, or the agent has none, the turn takes the same code path it always took. A sandboxed turn writes the same three run files (output, errors, exit code) a host turn writes, so the stream parser, usage accounting, replies and the turn queue do not know the difference.

## Backends and what each can do

| Kind | Backend | Pause / resume | Fork | Snapshot | Restore in place | Expose a port | Host-bound secrets | Desktop stream |
| --- | --- | :-: | :-: | :-: | :-: | :-: | :-: | :-: |
| `local` | The Helmroom host (no VM) | – | – | – | – | – | – | – |
| `rackbay` | Rackbay, our own rack (`/v1`, protocol 1) | yes | yes | yes | yes | yes | – | – |
| `boxd` | boxd, through its CLI | yes | yes | yes | yes | yes (public only) | yes | yes |
| `boat` | boat | yes | yes | – | – | yes | – | yes |
| `e2b` | E2B | yes | yes | yes | – | yes (public only) | – | – |
| `daytona` | Daytona | yes | yes | yes | – | yes | – | – |
| `fly_sprites` | Fly Sprites | – | – | yes | yes | port 8080 only | – | – |
| `custom_cli` | A program you write | as reported by `probe` | | | | | | |

The matrix is fixed per kind and returned as `capabilities` on every profile and by `GET /v1/sandboxes/kinds`. An action a backend cannot do is refused before the provider is contacted.

- **Snapshot without restore** (E2B, Daytona): the provider saves a snapshot that can only start *new* sandboxes. Set it as a profile's `default_image` to start from it.
- **Host-bound secrets** and **desktop stream** describe the backend; Phase 1 does not use them yet.
- **Fly Sprites** has no pause call: a sprite sleeps by itself and wakes on the next command.

## Profiles

A profile says which backend to use and how to reach it.

| Field | Meaning |
| --- | --- |
| `name` | Shown to people. At most 80 characters. |
| `kind` | One of the kinds above. Cannot be changed later. |
| `endpoint_url` | Base address of the provider's API. Required for `rackbay`; the hosted backends have a default. `https` only, except `http` to `127.0.0.1`, `[::1]` or `localhost`. |
| `secret_value` | The provider credential. Write-only: it is stored encrypted and never returned. `has_secret` tells whether one is stored. |
| `auth_env_var` | The daemon environment variable that holds the credential when none is stored on the profile. Defaults: `RACKBAY_TOKEN`, `BOXD_TOKEN`, `BOAT_API_KEY`, `E2B_API_KEY`, `DAYTONA_API_KEY`, `SPRITES_TOKEN`, `HELMROOM_SANDBOX_TOKEN`. |
| `cli_command` | For `boxd` and `custom_cli`: the program to run. One bare name or one absolute path, no arguments. |
| `default_image` | Image, template or snapshot new VMs start from. |
| `default_vcpu`, `default_memory_mib`, `default_disk_gib` | Size of new VMs. Unset means the provider's default. |
| `idle_pause_secs`, `ttl_secs` | Ask the provider to pause an idle VM, or to end it after a fixed time. |
| `topology` | `shared_captain` (default) or `isolated_per_agent`, see below. |
| `network_isolated` | Ask the provider for a VM with no outbound network. |
| `callback_url` | The address of this Helmroom daemon *as seen from inside the VM*. Leave empty when VMs cannot reach the daemon; the profile's agents then work in [Solo mode](#solo-mode). |
| `extra_config_json` | Driver settings as a JSON object, see below. |
| `enabled` | A disabled profile cannot be assigned, and agents assigned to it do not run. |
| `is_default` | Marks the profile the CLI resolves `--sandbox default` to. It is not applied to anything by itself. |

Settings in `extra_config_json`:

| Key | Kinds | Meaning |
| --- | --- | --- |
| `workspace_dir` | all | Guest folder the shared workspace is copied to. |
| `state_dir` | all | Guest folder for skills and the optional `helmroom` CLI. |
| `upload_cli` | all | `true` copies the host's `helmroom` CLI into the guest before each turn. Only useful when guest and host have the same OS and CPU. |
| `cpu` | `rackbay` | CPU class and count, such as `dedicated:2`. Default `shared:<vcpu>`. |
| `region`, `cli_timeout_secs` | `boxd` | Region, and the time limit for one CLI call. |
| `type` | `boat` | Sandbox size (`small`, `default`, `large`, `xlarge`) instead of the one derived from vCPU and memory. |
| `user`, `envd_url` | `e2b` | Guest user, and an override for the in-sandbox agent address. |
| `toolbox_url` | `daytona` | Override for the toolbox address. |
| `api_version` | `fly_sprites` | `1` or `2` to force the API generation instead of detecting it. |
| `cli_timeout_secs` | `custom_cli` | Time limit for one call to your program. |

Any key that ends in `_url` is held to the same rules as `endpoint_url`.

### Setting one up

In the console, **Settings → Sandboxes** starts with one card per provider, the ones the host is already set up for first. A card says what the host has for it, such as `BOAT_API_KEY ready` or `boxd CLI ready`. Choosing a card opens a short form that asks only for what is still missing: usually one API key, and nothing at all when the daemon already has it. **Test & Connect** saves the profile only when the provider answers, and **Save without testing** saves it as it is. While the test runs the form is locked and says what it is waiting for. The profile is named after its provider (`boat.dev`, then `boat.dev 2`); the name and the less common settings are under **More options**, grouped as **VM** and **Connection**.

Right after connecting, the profile can be given to a project or a Captain: picking one turns the main button into **Use for <name>**, and a Captain's room can be opened from there. Until a profile is given to something, agents keep running on this machine, and the step says so. Editing a profile shows the same form, a **Test connection** button that saves nothing, and the driver settings as JSON under **Advanced JSON overrides**. A test result belongs to the settings it tested: changing any field withdraws it.

What the console tells you before the first turn:

- **Which accounts work in a VM.** A VM gets an account's credential only as an explicit variable (see [Security model](#security-model)), so an account that is signed in on this machine only cannot be used inside one. The console lists this per provider, for the agents that would use the profile, such as `Claude ✓ ready for MicroVMs` and `Codex ✗ signed in on this machine only`. For Claude the credential to add is a setup token (`claude setup-token`), not an API key.
- **Solo mode**, when the profile has no callback URL, see [Solo mode](#solo-mode).
- **A `boxd` profile needs the `boxd` CLI on the daemon's host.** Without it the form shows how to install it and a **Check again** button, and **Test & Connect** stays off until the program is found. A token does not replace the program: Helmroom reaches boxd only through it.
- **The image needs the agent's CLI.** A key the provider accepts says nothing about the image, see [The guest](#the-guest).

A profile card shows the last test as **Reachable**, **Key rejected** (the provider answered `401` or `403`), **Unavailable** (it answered `5xx`), **Unreachable** (no answer), or **Not tested yet**. A profile that is still in use cannot be deleted from its card; the card names what uses it and offers to move those to another profile first.

Three routes let a console set up a profile with as little typing as the provider allows, and any other client can use them too. All three are for human administrators.

- **What the host already has.** `GET /v1/sandboxes/detect` reports, for every kind except `local`, whether the kind's default credential variable is set in the daemon's environment, whether the provider's own program is on the daemon's `PATH` (`boxd` for boxd, `boat` for boat), and which custom drivers (`helmroom-sandbox-*`) are installed. It only looks: it starts no program, uses no network and never returns the value of a variable. A variable counts as set when it holds text that is not blank. A program counts when it is a regular file the daemon's user may execute (on Windows: a `.exe`, and for a program only a person runs or a custom driver also a `.cmd`). Only absolute `PATH` folders are read. Custom drivers are listed by file name, sorted, each once, at most 32, and only when a profile could store that name as `cli_command`.
- **A check before saving.** `POST /v1/sandboxes/profiles/probe-preview` reaches a provider with settings that are not saved and reports what it answered. It stores nothing: no profile, no probe result, no audit entry. The settings are checked exactly as a saved profile's are. The credential is, in this order: `secret_value` from the request; else the credential stored on `existing_profile_id`, unless `clear_secret` is true; else the daemon's environment variable (`auth_env_var`, or the kind's default). `existing_profile_id` must name a profile of the same `kind`, so a stored credential is never sent to another kind of provider.
- **Save only what works.** `POST /v1/sandboxes/profiles` with `"verify_on_create": true` first checks every field (and that the name is free), then reaches the provider once with exactly what would be saved. If the provider does not answer, nothing is saved, not even the encryption key file, and the reply is `422` `E_PROVIDER_UNAVAILABLE` with the provider's answer as the message. If it answers, the profile is saved together with the probe result (`last_probe_ok`, `last_probe_detail`, `last_probed_at`, and for `custom_cli` the abilities the driver reported) in one write. Without the flag, or with it set to false, a profile is saved without contacting its provider, as before. A `local` profile has nothing to verify and ignores the flag.

### Topology

- **`shared_captain`**: one VM per Captain. The Captain and all of its crewmates run in it and share its files, as they share one workspace on the host.
- **`isolated_per_agent`**: one VM per agent. A crewmate's VM starts as a **fork** of its parent's VM (its parent crewmate's, else its Captain's) when the backend can fork and the parent has one; otherwise it starts fresh from the profile's image. The shared workspace is still copied in and out of each VM, so finished work meets on the host.

### Solo mode

An agent talks to Helmroom (to spawn a crewmate, message another agent, read its inbox) through the `helmroom` CLI or MCP, and both need the daemon's address. Inside a VM that address is the profile's `callback_url`. A profile without one therefore runs its agents in **Solo mode**: they can work in the workspace and reply, but they cannot spawn crewmates or message others until a callback URL is set.

The console says so wherever the profile is in use: on the step after connecting, on the profile's card, in the sandbox controls, and in the room of a Captain or crewmate that runs in such a VM, each with a link to the field. A Captain created in Solo mode greets with what it can do there and does not promise a crew.

## Who runs where

The profile that applies to an agent is the first one set, in this order:

1. the crewmate's own profile,
2. its Captain's profile,
3. its project's default profile,
4. none: the Helmroom host.

A profile of kind `local` is an explicit "run on the host". Clearing a level (`null`) falls back to the next one. The console calls the host **This machine**: an agent with no profile reads `This machine`, and one kept there by a `local` profile `This machine (always)`.

Rules that keep an agent where it was put:

- Only a human operator can change the profile of an existing project, Captain or crewmate.
- An agent may choose a profile for a crewmate **it spawns**, and only an enabled one that is not `local`.
- A crewmate starts with the profile its parent crewmate was given, so an agent that was moved into a VM cannot spawn its way back out.
- A **disabled** profile is not skipped in favour of the next level. The agent's turn is refused with an error that says so. Helmroom never moves a sandboxed agent onto the host on its own, and neither does a provider failure: a VM that cannot be created fails the turn.
- A profile that is still assigned, or still has VMs, cannot be deleted. The refusal names only what really uses it, such as `still in use by 1 project and 2 VMs`.

## What happens in a turn

1. **Find or start the VM.** The VM that already serves this agent is woken if it is paused, hibernated or stopped. If there is none, one is forked or created and Helmroom waits (up to 240 seconds) until it runs. A VM the provider no longer has is forgotten and replaced.
2. **Copy in.** Files of the shared workspace that changed on the host since the last turn are uploaded; files deleted on the host are deleted in the guest. Attached skills are uploaded to `<state_dir>/skills`. On a conflict the host wins.
3. **Run.** The provider CLI is started in the guest workspace through the driver's `exec_stream`. Its standard output and error are appended to the turn's run files as they arrive, so the reply streams as usual.
4. **Copy out.** Files that are new or changed in the guest are downloaded into the shared workspace. This also happens when the turn was stopped or failed, so no work is lost. A file deleted in the guest is deleted on the host only if the host copy is unchanged since the last copy. If more than half of the tracked files (and more than 25) are missing in the guest at once, none are deleted, because that looks like a broken guest and not like an agent's work.
5. **Finish.** The exit code is written and the turn ends like any other. Exit code `70` means the sandbox itself failed, `130` that the turn was stopped, `124` that the command ran out of time.

**The room follows along.** The agent's run status says where the turn is, and changes as the turn reaches each step: `Starting VM in <provider>...`, `Copying workspace...`, then `Running <agent> in <provider>...`. The same status carries a `sandbox` note (see [Shapes](#shapes)) with the stage as a word, so a console can show **Starting** and **Running** without reading the sentence. The VM's row is published as soon as it exists or changes state, not when the turn ends.

**A VM that could not be made ready is reported as that.** When the turn fails before the provider CLI ever ran (exit code `70`), the reply does not blame the CLI. It reads `<provider> could not start <agent>'s VM (<what went wrong, in a few words>).`, followed by what to do about it. The run status keeps `"stage": "failed"` with the same few words until the agent's next turn, so the room shows **VM start failed** next to the failed turn and never **Ready**. Such a turn is not retried with a fresh session: the session was not the problem.

**An account that cannot enter the VM says so.** When the agent's account is signed in on this machine only, no credential of it reaches the VM (see [Security model](#security-model)). If its CLI then fails to sign in, the reply says `This <Provider> account is signed in on this machine only, so it cannot be used inside <sandbox>. Add a transferable token account or run this agent on this machine.` and does not ask you to reconnect the seat.

**Stopping** a turn (stop, cancel, spin-down, destroy) kills the command in the guest together with everything it started, and waits up to 30 seconds for it to be gone before the stop is reported. Output that arrives after a stop is ignored.

**Backends without a streaming exec** (Rackbay, Daytona, Fly Sprites) start the command detached in the guest under `/tmp/.helmroom-run-<random>/` and poll its output files. The folder is removed when the command ends.

**Not copied, in either direction:** `.git`, `target`, `node_modules`, `__pycache__`, `venv`, `dist`, `build`, `out`, `vendor`, `coverage`, `pkg`, `Pods`, `DerivedData`, and folders ending in `.git`, `-venv` or `_venv`. Symbolic links are never followed or copied. Other dot-files are copied.

## The guest

The image a profile points at must provide:

- the provider CLI the agent uses (`claude`, `codex`, `gemini`, …) on `PATH`, already able to run without interactive setup;
- a POSIX `sh`, `base64`, `find`, and a `stat` that takes a format: GNU coreutils or BusyBox (`stat -c`), or BSD (`stat -f`);
- optionally `setsid` and `nohup`, used to detach a long command into a session of its own, and `pgrep`, used to find what the command started when it has to be stopped. Where `setsid` is missing, `perl` or `python3` starts the session instead. A guest with none of `setsid`, `perl`, `python3` and `pgrep` still runs turns, but stopping one may leave programs it started in the background running.

Default folders (change them with `workspace_dir` and `state_dir`):

| Kind | Workspace | State |
| --- | --- | --- |
| `rackbay`, `custom_cli` | `/workspace` | `/var/lib/helmroom` |
| `boxd` | `/home/boxd/workspace` | `/home/boxd/.helmroom` |
| `boat`, `e2b` | `/home/user/workspace` | `/home/user/.helmroom` |
| `daytona` | `/home/daytona/workspace` | `/home/daytona/.helmroom` |
| `fly_sprites` | `/home/sprite/workspace` | `/home/sprite/.helmroom` |

Skills live in `<state_dir>/skills`, and `<state_dir>/bin` is put first on `PATH`.

The provider CLI's own session files stay in the guest, in the home folder of the user it runs as. They are what lets a Captain continue a conversation, so a VM that is destroyed takes the conversation's session with it; the next turn starts a fresh session.

## Security model

**Profiles are for human administrators.** Every profile route, reads included, needs an operator with the `admin:tokens` scope. A Captain or crewmate token gets `403`. This matters twice over: a profile holds a provider credential, and a `custom_cli` or `boxd` profile names a program the daemon runs.

**The credential is sealed.** `secret_value` is encrypted with ChaCha20-Poly1305 before it reaches the database. The 32-byte key lives in `sandbox-secrets.key` in the daemon's data folder, readable by the daemon's user only, and is created the first time a credential is stored. The profile id is bound into the encryption, so a sealed value copied onto another profile does not open. The database, its backups and support bundles therefore never hold the credential in the clear. The key file is never regenerated: if it is lost, store the credentials again. A profile with no stored credential reads it from the daemon's environment (`auth_env_var`), which keeps it out of the database altogether.

**The credential never travels to people or agents.** It is not in any API response, CLI output, MCP result, event, audit entry or log line. Provider error text is scrubbed of it before it is stored or shown. This holds for a check of unsaved settings and for a profile that was refused because its provider did not answer: the credential in the request is used for that one call and is neither stored nor repeated.

**Looking at the host tells presence, never content.** `GET /v1/sandboxes/detect` answers whether a credential variable is set and which programs exist. It returns no value, runs nothing it finds and contacts no provider, and like every profile route it refuses agents.

**Nothing from the host's login state enters a VM.** The guest never receives `~/.ssh`, `~/.claude`, a provider config folder, or the daemon's environment. The provider CLI in the guest gets only:

- `HELMROOM_MISSION_ID`, `HELMROOM_CREWMATE_ID`, `HELMROOM_ACCOUNT_ID`, and the guest paths as `HELMROOM_SHARED_DIR` and `HELMROOM_SKILLS_DIR` (with their `CAPTAIN_*` twins);
- `HELMROOM_URL` set to the profile's `callback_url`, and the agent's own scoped `HELMROOM_TOKEN`, **only when a `callback_url` is configured**;
- provider credentials an account supplies as an explicit variable: `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN`, `OPENAI_API_KEY`, `CODEX_API_KEY`, `GEMINI_API_KEY`, `GOOGLE_API_KEY`, `XAI_API_KEY`, `OPENCODE_API_KEY`, `OPENCODE_WORKSPACE_ID`, `OPENROUTER_API_KEY`;
- `HELMROOM_SANDBOX=<kind>`.

Variables that point at folders on the host (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `XDG_DATA_HOME`, …) are dropped. An account that signs in through a config folder on the host therefore does not work inside a VM; use an account with an explicit key or token.

**Files come back through a guarded door.** Everything downloaded from a guest is written through the store's capability-scoped directory (`cap-std`), which refuses any path that leaves the workspace through `..` or a symbolic link. File names reported by a guest are validated before use. A guest cannot make Helmroom write outside the shared workspace, and a symbolic link in the workspace cannot make Helmroom upload files from outside it.

**Provider addresses are checked.** An endpoint must be `https` (or loopback `http`), with no credentials, query or fragment, and not a link-local, unspecified or multicast address. HTTP drivers do not follow redirects. An address a provider hands back (a toolbox or preview address) is checked the same way before it is called.

**Commands are never built from text.** VM ids, names and snapshot ids are limited to `A-Z a-z 0-9 . _ -`. Guest paths must be absolute and normalized. Programs on the host are started without a shell, with a cleared environment, and the credential only in their environment.

**What agents can do.** An agent can read the sandboxes of its own crew. A Captain can pause, resume, fork, snapshot, restore and destroy them; a crewmate only its own VM, not the one its crew shares. A public port address needs a human.

## Lifecycle

- **Crewmate destroyed:** VMs owned by it and its descendants are destroyed, after the store accepted the removal.
- **Captain archived or deleted:** every VM of the crew is destroyed, manual copies included.
- **Profile changed for an agent:** the VM under the old profile stays listed until it is destroyed by hand or with its Captain.
- **A destroy the provider refuses** leaves the instance listed as `failed` with the reason, so it can be retried. When the instance goes away with its Captain anyway, the VM id is logged.
- **Manual fork** (`POST …/fork`) creates a copy no agent runs in (`detached: true`). It can be inspected, exposed and destroyed. A copy made with a `name` is listed under that name, in lower case; where the provider's own fork call takes no name (boat), Helmroom renames the copy in a second call, and keeps the name on its own row even if that fails.
- **Restore** puts the VM's own state back (installed packages, home folder, provider sessions). The shared workspace on the host stays the truth: after a restore, the next turn copies every workspace file into the VM again, and files that only exist in the restored VM come back to the host. No host file is overwritten with an older one.
- **Daemon restart during a sandboxed turn:** the turn is recorded as interrupted and the next message starts a new one. The command in the guest may run on until the provider's own limits end it; destroy the VM to be sure.

## HTTP API

All routes use the usual protocol header and authentication. Request bodies are JSON. Errors use the usual envelope.

| Method and path | Who | Body | Returns |
| --- | --- | --- | --- |
| `GET /v1/sandboxes/kinds` | anyone signed in | – | `{ "kinds": [SandboxKindInfo] }` |
| `GET /v1/sandboxes/detect` | human admin | – | `{ "providers": [SandboxProviderDetection] }` |
| `GET /v1/sandboxes/profiles` | human admin | – | `{ "profiles": [SandboxProfile] }` |
| `POST /v1/sandboxes/profiles` | human admin | `CreateSandboxProfileRequest` | `201` `SandboxProfile`; with `verify_on_create`, `422` and nothing saved when the provider did not answer |
| `POST /v1/sandboxes/profiles/probe-preview` | human admin | `ProbeSandboxPreviewRequest` | `SandboxProbePreviewResponse`; nothing is stored |
| `GET /v1/sandboxes/profiles/{id}` | human admin | – | `SandboxProfile` |
| `PATCH /v1/sandboxes/profiles/{id}` | human admin | `UpdateSandboxProfileRequest` | `SandboxProfile` |
| `DELETE /v1/sandboxes/profiles/{id}` | human admin | – | `{ "deleted": true, "id": "sbx-…" }`; `409` while in use |
| `POST /v1/sandboxes/profiles/{id}/probe` | human admin | none | `SandboxProbeResponse` |
| `GET /v1/sandboxes/instances?mission_id=&worker_id=` | scoped | – | `{ "instances": [SandboxInstance] }` |
| `GET /v1/sandboxes/instances/{id}` | scoped | – | `SandboxInstance` |
| `POST /v1/sandboxes/instances/{id}/pause` | scoped | none | `SandboxInstance` |
| `POST /v1/sandboxes/instances/{id}/resume` | scoped | none | `SandboxInstance` |
| `POST /v1/sandboxes/instances/{id}/fork` | scoped | `{ "name": string \| null }` | `201` `SandboxInstance` (detached) |
| `POST /v1/sandboxes/instances/{id}/snapshot` | scoped | `{ "name": string \| null }` | `{ "instance_id", "snapshot_id", "name" }` |
| `POST /v1/sandboxes/instances/{id}/restore` | scoped | `{ "snapshot_id": string }` | `SandboxInstance` |
| `POST /v1/sandboxes/instances/{id}/expose-port` | scoped; `public: true` human only | `{ "port": 1-65535, "public": bool }` | `{ "instance_id", "port", "url", "public" }`; the instance's `preview_url` stays as it was |
| `POST /v1/sandboxes/instances/{id}/destroy` | scoped | none | `{ "destroyed": true, "id": "sbi-…" }` |
| `PATCH /v1/workers/{id}/sandbox` | human operator | `{ "sandbox_profile_id": "sbx-…" \| null }` | `Worker` |

"Scoped" means: an operator sees everything; a Captain or crewmate only its own crew, with the limits listed under [Security model](#security-model).

`sandbox_profile_id` is also accepted by:

- `POST /v1/projects` and `PATCH /v1/projects/{id}` (the project default),
- `POST /v1/missions` and `PATCH /v1/missions/{id}` (the Captain),
- `POST /v1/workers` (a new crewmate).

In the `PATCH` bodies, leaving the field out keeps the value and `null` clears it. `Project`, `Mission` and `Worker` carry `sandbox_profile_id` in every response.

### Shapes

```jsonc
// SandboxProfile
{
  "id": "sbx-625f194ea8e4",
  "workspace_id": "default",
  "name": "Rack one",
  "kind": "rackbay",                 // local | rackbay | boxd | boat | e2b | daytona | fly_sprites | custom_cli
  "has_secret": true,                // the credential itself is never returned
  "endpoint_url": "https://rack.internal:7610",
  "auth_env_var": "",
  "cli_command": "",
  "default_image": "",
  "default_vcpu": null,
  "default_memory_mib": null,
  "default_disk_gib": null,
  "idle_pause_secs": null,
  "ttl_secs": null,
  "topology": "shared_captain",      // shared_captain | isolated_per_agent
  "network_isolated": false,
  "callback_url": "",
  "extra_config_json": "",
  "enabled": true,
  "is_default": false,
  "capabilities": {
    "pause_resume": true, "fork": true, "snapshot": true, "snapshot_restore": true,
    "expose_port": true, "host_bound_secrets": false, "desktop_stream": false
  },
  "last_probe_ok": null,             // true | false | null (never probed)
  "last_probe_detail": "",
  "last_probed_at": null,
  "created_at": 1798495533,
  "updated_at": 1798495533
}

// CreateSandboxProfileRequest: name and kind are required; the rest as in SandboxProfile,
// plus the write-only "secret_value". "enabled" defaults to true.
// "verify_on_create": true reaches the provider first and saves nothing unless it answered;
// the saved profile then carries the probe result. It defaults to false.
// UpdateSandboxProfileRequest: every field optional. "secret_value": "" removes the stored
// credential. The numeric fields and "extra_config_json" accept null / "" to clear.
// "kind" cannot be changed.

// SandboxInstance
{
  "id": "sbi-0123456789ab",
  "workspace_id": "default",
  "profile_id": "sbx-625f194ea8e4",
  "mission_id": "m-…",
  "worker_id": null,                 // null: the VM serves the Captain (and, when shared, its crew)
  "provider_kind": "rackbay",
  "provider_vm_id": "vm-0001",
  "provider_vm_name": "hr-…",
  "state": "running",                // starting | running | paused | hibernated | stopped | destroying | destroyed | failed
  "preview_url": null,
  "vcpu": 2, "memory_mib": 2048, "disk_gib": 10,
  "last_error": null,
  "last_active_at": 1798495533,
  "forked_from": null,               // the instance this one was copied from
  "detached": false,                 // true: a manual copy no agent runs in
  "created_at": 1798495533,
  "updated_at": 1798495533
}

// "provider_vm_name": for a copy made with a "name", that name, whatever the provider calls the VM.
// "preview_url": the VM's own address. Exposing a port never changes it; the port's address is
// only in the reply to that call.

// The "sandbox" note on an agent's run status (AgentRunStatus). Absent for an agent on this machine.
{
  "stage": "running",                // starting_vm | copying | running while a turn runs; failed after a VM that could not start
  "provider": "boat",                // the provider's display name
  "detail": ""                       // failed only: one plain line, such as "boat: temporarily unavailable, HTTP 502"
}

// SandboxProbeResponse
{
  "profile_id": "sbx-…", "kind": "rackbay", "ok": true,
  "detail": "…", "version": "0.9.0", "capabilities": { … }, "probed_at": 1798495533
}

// ProbeSandboxPreviewRequest: only "kind" is required.
{
  "kind": "boat",
  "endpoint_url": "",                // "" uses the provider's default address
  "secret_value": "",                // write-only; used for this one call and never stored
  "auth_env_var": "",
  "cli_command": "",
  "extra_config_json": "",
  "existing_profile_id": null,       // an edit: use this profile's stored credential when none is typed
  "clear_secret": false              // an edit that removes the stored credential: do not use it
}

// SandboxProbePreviewResponse
{
  "kind": "boat", "ok": true,
  "detail": "boat is reachable and accepted the API key.", "version": null, "capabilities": { … }
}

// SandboxProviderDetection, one per kind except local
{
  "kind": "boxd",
  "auth_env_var": "BOXD_TOKEN",      // the name that was looked for; its value is never returned
  "auth_env_present": false,
  "cli_binary": "boxd",              // null for a kind without a program of its own
  "cli_installed": true,
  "discovered_clis": [],             // custom_cli only: ["helmroom-sandbox-mycloud", …]
  "ready_hint": "boxd CLI found on PATH"   // "" when the host has nothing for this kind
}

// SandboxKindInfo
{
  "kind": "e2b", "display_name": "E2B", "capabilities": { … }, "uses_cli": false,
  "default_endpoint_url": "https://api.e2b.app", "default_auth_env_var": "E2B_API_KEY",
  "default_workspace_dir": "/home/user/workspace"
}
```

A probe that cannot reach the provider still answers `200` with `"ok": false` and the reason in `detail`; the result is also stored on the profile (`last_probe_*`). A check of unsaved settings (`probe-preview`) answers the same way and stores nothing. Only a create with `verify_on_create` turns a provider that did not answer into an error, `422` `E_PROVIDER_UNAVAILABLE`, because the profile it was asked to save does not exist afterwards.

### What a provider's refusal looks like

When a hosted provider refuses a call or cannot be reached, the text Helmroom reports (a probe's `detail`, an error's `message`, an instance's `last_error`) has two lines:

```text
boat rejected this API key.
Checking the boat API key failed: HTTP 401 Unauthorized: invalid api key
```

The first line says what happened in plain words and is what a console shows. The second names the call, the status and the provider's own words, and is for the details. Neither line ever holds markup or a raw JSON body: an HTML status page is reduced to its title or dropped, and a JSON answer to its message and code. Both are scrubbed of the credential.

| The provider | First line |
| --- | --- |
| answered `401` | `<provider> rejected this API key.` (or `token`, as the provider calls it) |
| answered `403` | `<provider> denied access for this account or key.` |
| answered `500`, `502`, `503` or `504` | `<provider> is temporarily unavailable (HTTP <code>). Try again in a moment.` |
| could not be reached | `Could not reach <provider>.` |
| did not answer in time | `<provider> did not respond in time.` |

The hint that comes with an error follows the cause: a refused key asks you to check or regenerate it, an outage only asks you to try again and never to make a new key.

`<provider>` is the kind's `display_name` from `GET /v1/sandboxes/kinds`.

## CLI

```text
helmroom sandbox profile list
helmroom sandbox profile add --name <name> --kind <kind> [--endpoint <url>] [--secret-env <VAR> | --secret-stdin] …
helmroom sandbox profile update <sbx-id> [--enable | --disable] [--clear-secret] …
helmroom sandbox profile probe <sbx-id>
helmroom sandbox profile remove <sbx-id>

helmroom sandbox list [--mission <id>] [--crewmate <id>] [--all]
helmroom sandbox show|pause|resume|destroy <sbi-id>
helmroom sandbox fork <sbi-id> [--name <name>]
helmroom sandbox snapshot <sbi-id> [--name <name>]
helmroom sandbox restore <sbi-id> --snapshot <id>
helmroom sandbox expose <sbi-id> --port <n> [--public]
helmroom sandbox assign --crewmate <id> (--profile <sbx-id|default> | --clear)

helmroom mission create … --sandbox <sbx-id|default>
helmroom crewmate spawn … --sandbox <sbx-id|default>
helmroom project create … --sandbox <sbx-id|default>
helmroom mission update … (--sandbox <sbx-id|default> | --no-sandbox)
helmroom project update … (--sandbox <sbx-id|default> | --no-sandbox)
```

Every command takes `--json`. The credential is read from an environment variable of the CLI (`--secret-env`) or from one line of standard input (`--secret-stdin`); there is no flag that takes the value itself, so it never lands in shell history or a process listing. The `profile` commands are for human administrators. `profile add` saves a profile without contacting its provider and `profile probe` checks it, so a script can add a profile for a provider that is not up yet.

## MCP

Agents get one read-only tool, `sandbox_status` (`mission_id` and `worker_id` optional, defaulting to the caller). It returns whether the agent runs on the host, a short description of the profile in effect (id, name, kind, topology, capabilities), the VMs of the crew, and the profiles a new crewmate may be put into. It never returns an endpoint, a program name, a credential variable or a credential, and there is no MCP tool that changes a profile or a VM.

## Events and audit

Open consoles are told about every change through the event stream:

| Kind | When |
| --- | --- |
| `sandbox.profile.created`, `sandbox.profile.updated`, `sandbox.profile.deleted` | A profile changed. |
| `sandbox.instance.created`, `sandbox.instance.updated`, `sandbox.instance.destroyed` | A VM was started, changed state, or was destroyed, including by a turn. A turn publishes these as they happen, while it still runs. |
| `mission.updated`, `worker.profile_updated` | The profile of a Captain or crewmate was changed. |

The audit log records `sandbox.profile.create|update|delete|probe`, `sandbox.assign.mission|worker` and `sandbox.instance.*` with the acting person or agent. A profile saved with `verify_on_create` records both its `create` and its `probe`. Looking at the host and checking unsaved settings change nothing and record nothing.

## Limits

| What | Limit |
| --- | --- |
| Files tracked per workspace | 20,000 |
| One file | 64 MiB |
| One copy in or out | 2 GiB |
| Parallel transfers | 8 |
| Stored credential | 8 KiB |
| `extra_config_json` | 16 KiB |
| Waiting for a VM to run | 240 seconds |
| Probe, also of unsaved settings and before a verified create | 45 seconds |
| Custom drivers listed by `GET /v1/sandboxes/detect` | 32 |
| Destroy | 90 seconds |
| One prompt argument in a guest command | 24 KiB; longer prompts are written to a file in the workspace, as on the host |

Files over a limit are skipped and named in the daemon log; the turn still runs.

## Writing your own sandbox driver (`custom_cli`)

A `custom_cli` profile lets Helmroom drive any VM provider through a program you write. Helmroom starts the program once per operation, writes one JSON request to its stdin, and reads the answer from its stdout. This section is protocol version 1, exactly as `crates/helmroom-server/src/sandbox/custom_cli.rs` implements it.

### The program

- The profile's `cli_command` names the program. It is one bare program name found on the daemon's `PATH`, or one absolute path. It takes no arguments and no shell syntax; Helmroom never runs it through a shell.
- The file name must start with `helmroom-sandbox-` and continue with at least one more character, for example `helmroom-sandbox-mycloud` (a `.exe` or `.cmd` ending is allowed on Windows). Helmroom refuses to start anything else, so a profile cannot be pointed at `rm`, `sh` or `env`.
- Relative paths, `..`, a leading `-`, spaces and every character outside `A-Z a-z 0-9 / . _ - : \` are refused.

### How Helmroom calls it

```
helmroom-sandbox-mycloud <verb>
```

- **Arguments:** exactly one, the verb. Nothing a person or an agent typed is ever on the command line, so nothing sensitive shows in a process listing.
- **Stdin:** one JSON object, the request, then end of input.
- **Stdout:** the reply. One JSON object for every verb except `exec`, which prints one JSON event per line.
- **Stderr:** free-form diagnostics. Helmroom shows a short excerpt of it (at most 300 characters, credential removed) only when the call fails.
- **Exit code:** `0` on success. Any other exit code is a failure.
- **Working directory:** unspecified. Do not rely on it.
- **One process per call.** Calls for different VMs may run at the same time.

### Environment

The program does not inherit the daemon's environment. It receives only:

| Variable | Value |
| --- | --- |
| `PATH`, `HOME`, `LANG`, `LC_ALL`, `TMPDIR` | Copied from the daemon when set. On Windows: `PATH`, `PATHEXT`, `SYSTEMROOT`, `SYSTEMDRIVE`, `COMSPEC`, `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, `TEMP`, `TMP`, `LANG`, `LC_ALL`. |
| `HELMROOM_SANDBOX_PROTOCOL` | `1` |
| `HELMROOM_SANDBOX_TOKEN` | The profile's credential, when one is stored. The profile's `auth_env_var` renames this variable; the credential is then set under that name only. |

The credential is never in the request and never on the command line. No `HELMROOM_*` daemon variable, provider key or `SSH_AUTH_SOCK` reaches the program.

### The request

Every request has the same envelope, followed by the verb's own fields:

```json
{
  "protocol": 1,
  "verb": "inspect",
  "profile": {
    "id": "sbx-0123456789abcdef0123456789abcdef",
    "name": "My cloud",
    "endpoint_url": "https://api.mycloud.example",
    "default_image": "",
    "network_isolated": false,
    "extra_config": { "region": "eu" }
  },
  "vm_id": "vm-42"
}
```

- `profile.endpoint_url` and `profile.default_image` are `""` when unset.
- `profile.extra_config` is the profile's extra settings as an object, or `null` when there are none. Use it for provider settings such as a region.
- Ignore fields you do not know. Later versions may add some.

### The reply

Success is an object with `"ok": true` plus the verb's fields:

```json
{ "ok": true, "vm": { "id": "vm-42", "state": "running" } }
```

Failure is an object with `"ok": false` and an error:

```json
{ "ok": false, "error": { "code": "not_found", "message": "no VM named vm-42" } }
```

| `error.code` | Meaning to Helmroom |
| --- | --- |
| `not_found` | The VM or the file does not exist. `destroy` treats it as success. |
| `unsupported` | The program does not implement this verb. |
| `invalid_input` | The request cannot be carried out as asked. |
| `conflict` | The VM is busy or in a state that does not allow this. |
| `rate_limited` | The provider is rate limiting. |
| anything else | The provider or the program is unavailable. |

Rules Helmroom applies to every reply:

- A reply with `"ok": false` is that error, whatever the exit code.
- Otherwise a non-zero exit code, or an exit by signal, is a failure reported with the stderr excerpt.
- Otherwise stdout must be one JSON object with `"ok": true`. Anything else, such as plain text, an empty stdout or an array, is a failure.
- Stdout may be at most 1 MiB. For `download` the limit is the base64 size of the requested `max_bytes` plus 64 KiB. A program that prints more is stopped.
- `error.message` is shown to people: one line, at most 300 characters, with the credential replaced by `[redacted]`.
- Unknown fields are ignored.

### The VM object

`create`, `inspect`, `pause`, `resume`, `fork` and `restore` answer with a `vm` object:

```json
{
  "ok": true,
  "vm": {
    "id": "vm-42",
    "name": "hr-nova-captain",
    "state": "running",
    "preview_url": "https://vm-42.mycloud.example",
    "vcpu": 2,
    "memory_mib": 4096,
    "disk_gib": 20
  }
}
```

- `id` (required): 1 to 128 characters of `A-Z a-z 0-9 . _ -`, starting with a letter or digit, without `..`. Helmroom stores it and sends it back as `vm_id`. An id outside these rules fails the call.
- `state` (required): one of `starting`, `running`, `paused`, `hibernated`, `stopped`, `destroying`, `destroyed`, `failed`. Any other value fails the call.
- `name` (optional): shown to people. Control characters are dropped and it is cut at 128 characters. Defaults to the id.
- `preview_url` (optional): kept only when it is an `http` or `https` address.
- `vcpu`, `memory_mib`, `disk_gib` (optional): whole numbers.

### Verbs

`probe`, `create`, `inspect`, `exec`, `upload`, `download` and `destroy` are required. The others are optional and are only called when `probe` reported the matching capability.

| Verb | Request fields | Success reply |
| --- | --- | --- |
| `probe` | none | `protocol`, `version`, `detail`, `capabilities` |
| `create` | `spec` | `vm` |
| `inspect` | `vm_id` | `vm` |
| `exec` | `vm_id`, `argv`, `cwd`, `env`, `timeout_secs` | event lines, see below |
| `upload` | `vm_id`, `path`, `content_b64` | nothing more |
| `download` | `vm_id`, `path`, `max_bytes` | `content_b64` |
| `destroy` | `vm_id` | nothing more |
| `pause` | `vm_id` | `vm` |
| `resume` | `vm_id` | `vm` |
| `fork` | `vm_id`, `spec` | `vm` (the new VM) |
| `snapshot` | `vm_id`, `name` | `snapshot` |
| `restore` | `vm_id`, `snapshot_id` | `vm` |
| `expose_port` | `vm_id`, `port`, `public` | `url`, `public` |

#### `probe`

Checks that the program works and that its credential is accepted, and says what the program can do.

```json
{
  "ok": true,
  "protocol": 1,
  "version": "mycloud-driver 0.3.1",
  "detail": "Signed in as team acme; 3 VMs running.",
  "capabilities": {
    "pause_resume": true,
    "fork": false,
    "snapshot": true,
    "snapshot_restore": true,
    "expose_port": true
  }
}
```

- `protocol` (optional): if present and not `1`, the probe fails with a version mismatch.
- `version`, `detail` (optional): shown to people.
- `capabilities` (optional): the flags are `pause_resume`, `fork`, `snapshot`, `snapshot_restore`, `expose_port`, `host_bound_secrets` and `desktop_stream`. `snapshot_restore` turns `snapshot` on as well. A flag that is missing is off. If `capabilities` is missing, or any flag is not a boolean, every flag is off.
- A failed probe (`"ok": false`, a non-zero exit, a timeout, a missing program) is reported to the person as "not working" with the reason; it does not raise an error.

Helmroom stores the reported capabilities on the profile. Until a probe has turned a capability on, Helmroom refuses the matching optional verb without starting the program.

#### `create`

```json
"spec": {
  "name": "hr-nova-captain",
  "image": "ubuntu-24.04",
  "vcpu": 2,
  "memory_mib": 4096,
  "disk_gib": 20,
  "idle_pause_secs": 600,
  "ttl_secs": 86400,
  "network_isolated": false,
  "labels": { "helmroom/mission": "m-0b188170bb" }
}
```

- `name` follows the same character rules as a VM id.
- `image`, `vcpu`, `memory_mib`, `disk_gib`, `idle_pause_secs` and `ttl_secs` are `null` when the profile leaves them to the provider's default. Ignore what your provider cannot set.
- `labels` is an object of strings. Label keys are not restricted to what your provider accepts; drop the ones it refuses.
- Reply with the new `vm`. Use `"state": "starting"` if it is not ready for commands yet, and `"running"` once it is.

#### `inspect`

Reply with the `vm`, or with `not_found` when the provider no longer has it.

#### `exec`

Runs one command in the VM and streams its output.

```json
{
  "vm_id": "vm-42",
  "argv": ["claude", "-p", "Fix the failing test"],
  "cwd": "/workspace/repo",
  "env": { "ANTHROPIC_API_KEY": "sk-..." },
  "timeout_secs": 3600
}
```

- `argv` is the program and its arguments, never a shell line. Run it without a shell, or quote every element yourself.
- `cwd` is an absolute path in the guest, or `null`.
- `env` is an object of strings to add to the command's environment. The values are secrets: pass them to the guest over stdin or the provider's API, never on a command line on the host.
- `timeout_secs` is a whole number of seconds, at least 1, or `null` for no limit.

Print one JSON object per line on stdout and flush after each line, so output reaches the person while the command runs:

```json
{"type":"stdout","data_b64":"aGVsbG8K"}
{"type":"stderr","data_b64":"d2Fybgo="}
{"type":"exit","exit_code":0}
```

| Event | Fields | Meaning |
| --- | --- | --- |
| `stdout` | `data_b64` | A piece of the command's stdout, standard base64. |
| `stderr` | `data_b64` | A piece of the command's stderr, standard base64. |
| `exit` | `exit_code`, `timed_out` (optional) | The command ended. `exit_code` is a whole number. Send `"timed_out": true` when you stopped it at `timeout_secs`. |
| `error` | `code`, `message` | The command could not be run or was lost. Same codes as a failed reply. |

- The `exit` event is required. A program that ends without one is a failure, reported with its exit code and stderr excerpt, even when the exit code is 0.
- Everything after the `exit` event is ignored.
- Blank lines and event types Helmroom does not know are ignored.
- A line that is not a JSON object, or `data_b64` that is not base64, fails the call and stops the program.
- One line may be at most 8 MiB. Split large output into several events.
- The program's own stderr is not the command's output; it is kept (up to 4 KiB) only to explain a failure.

**Stopping.** When the person cancels, or nobody is reading the output any more, Helmroom sends `SIGTERM` to the program's process group, waits up to 2 seconds, then sends `SIGKILL`. On `SIGTERM` the program must stop the command inside the VM; a program that only exits leaves the command running in the guest. On Windows the process tree is ended at once with `taskkill /T /F`, so stop the guest command some other way, for example with a short provider-side timeout.

**Timeouts.** The program enforces `timeout_secs` itself and reports it with `"timed_out": true`. If it has not finished 3 seconds after the limit, Helmroom stops it as above and records the command as timed out.

#### `upload`

```json
{ "vm_id": "vm-42", "path": "/workspace/repo/notes.md", "content_b64": "IyBoZWxsbwo=" }
```

Write the decoded bytes to `path`, replacing the file and creating missing parent folders. `path` is absolute, with no `.` or `..` segments, backslashes or control characters. Helmroom sends at most 32 MiB per file.

#### `download`

```json
{ "vm_id": "vm-42", "path": "/workspace/repo/out.bin", "max_bytes": 1048576 }
```

Reply with `{ "ok": true, "content_b64": "..." }`. `max_bytes` is never more than 32 MiB. If the file is larger, answer `invalid_input`; Helmroom also refuses a reply that decodes to more than `max_bytes`. Answer `not_found` when the file does not exist.

#### `destroy`

Delete the VM. Answer `{ "ok": true }`. A VM that is already gone may be answered with `ok` or with `not_found`; both count as destroyed.

#### `pause` and `resume` (capability `pause_resume`)

Reply with the `vm` in its new state.

#### `fork` (capability `fork`)

`vm_id` is the VM to copy and `spec` describes the copy, with the same fields as `create`. Reply with the new `vm`.

#### `snapshot` and `restore` (capabilities `snapshot` and `snapshot_restore`)

Report `snapshot` when you can save a snapshot and `snapshot_restore` when you can also put one back into the same VM; `snapshot_restore` implies `snapshot`.

`snapshot` gets `vm_id` and a `name`, and replies:

```json
{ "ok": true, "snapshot": { "id": "snap-7" } }
```

The `id` follows the VM id character rules. `restore` gets it back as `snapshot_id` and replies with the `vm`.

#### `expose_port` (capability `expose_port`)

```json
{ "vm_id": "vm-42", "port": 3000, "public": false }
```

Reply with `{ "ok": true, "url": "https://3000-vm-42.mycloud.example", "public": false }`. `url` must be an `http` or `https` address. `public` in the reply says whether the address is reachable without signing in; if your provider can only publish openly, answer `"public": true` so Helmroom shows that. When `public` is missing from the reply, Helmroom assumes what it asked for.

### Time limits

| Call | Limit |
| --- | --- |
| `probe` | 30 seconds, or `cli_timeout_secs` when that is shorter |
| `inspect` | 60 seconds |
| `create`, `upload`, `download`, `destroy`, `pause`, `resume`, `fork`, `snapshot`, `restore`, `expose_port` | 300 seconds |
| `exec` | `timeout_secs` plus 3 seconds, or none when `timeout_secs` is `null` |

Set `cli_timeout_secs` (1 to 3600) in the profile's extra settings to change the 60-second limit; the 300-second limit is always five times it. A program that runs past its limit is stopped with `SIGTERM`, then `SIGKILL` after 2 seconds, and the call fails.

### What Helmroom checks before it starts the program

Nothing is started when any of these fails:

- the program name does not follow the rules above;
- a VM id, VM name, snapshot name or snapshot id has characters outside `A-Z a-z 0-9 . _ -`;
- a guest path is not absolute or has `.`/`..` segments, backslashes or control characters;
- an `exec` has no `argv`, or an environment variable name a shell would not accept;
- an upload is larger than 32 MiB;
- the profile's `endpoint_url` is plain `http` to another machine;
- an optional verb whose capability the last probe did not report.

### A minimal program

```sh
#!/bin/sh
# helmroom-sandbox-example: answers probe and refuses everything else.
request=$(cat)
case "$1" in
  probe)
    printf '{"ok":true,"protocol":1,"version":"example 0.1","detail":"ready","capabilities":{}}\n' ;;
  *)
    printf '{"ok":false,"error":{"code":"unsupported","message":"%s is not implemented"}}\n' "$1" ;;
esac
```

## Not yet verified against live providers

Everything below is implemented from the providers' published API descriptions and exercised against stand-ins only.

- **Rackbay:** matches `rackbay-proto` field for field; not run against a real rack. Uploads and downloads over 3 MiB are split into parts.
- **boxd:** error wording, `--version` output, the reply of `proxy add --json`, and `--label` on `fork` are assumptions from the CLI's documentation.
- **boat:** offsets when polling detached commands, `network.mode: "deny"`, starting from a snapshot name, non-UTF-8 command output.
- **E2B:** field casing and exit-code encoding of the in-sandbox agent, whether a kill reaches child processes, timer renewal while a command runs, plan limits on timeouts. E2B has one timer, so with both `idle_pause_secs` and `ttl_secs` set, the idle pause is used.
- **Daytona:** whether sizes are accepted together with a snapshot, what a sandbox class that cannot pause answers, `ttlMinutes` on older self-hosted servers. Private preview addresses need a provider token that is not surfaced yet.
- **Fly Sprites:** both API generations are handled and detected; the stdin exec on generation 1, whether a detached process survives the end of an exec call on generation 2, the deny-all network policy syntax.
- **Windows hosts:** the `boxd` and `custom_cli` process handling compiles for Windows but was never run there.
