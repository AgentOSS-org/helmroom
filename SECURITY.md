# Security Policy

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for undisclosed security vulnerabilities.

Instead, report security issues privately via:
- **GitHub Security Advisories:** Use Private Vulnerability Reporting in the Security tab of `https://github.com/AgentOSS-org/helmroom`, or
- **Email:** `security@agentoss.org` or `security@helmroom.dev`

Please include:
- A clear description of the vulnerability and blast radius
- Reproduction steps, a proof of concept, or a failing test
- Affected commit SHA or release version, OS, and surface (`helmroomd`, `helmroom`, or `helmroom-desktop`)

We aim to acknowledge reports within 48 hours and provide a coordinated remediation timeline.

## High-Priority Security Boundaries

Helmroom coordinates real local coding agents across scoped chatrooms and shared workspaces. Please report anything that allows an agent or unauthenticated caller to:
- escape a mission's shared workspace or skill folder root via path traversal or symlinks,
- spoof a parent crewmate or mission when spawning sub-crewmates or merge a branch without a human Operator scope,
- bypass Captain-to-Captain loop and hop-depth limits,
- bypass VPC `handle + password` rate limits or lockouts, hijack another token's `Mcp-Session-Id`, or commit mutations after token revocation,
- send unencrypted credentials off loopback from the CLI or desktop app, or
- leak secrets through `doctor --bundle` or opt-in `send_feedback`.

## Zero Telemetry & Optional Feedback Privacy

`helmroomd` and `helmroom` make zero unsolicited outbound network calls. Optional client-side feedback (`helmroom feedback` and MCP `send_feedback`) defaults strictly to OFF (`E_FEEDBACK_DISABLED`), passes every report through fail-closed secret redaction, omits machine identifiers.
