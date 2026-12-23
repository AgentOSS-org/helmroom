import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import type { CaptainClient } from "../api/client";
import { openExternalUrl } from "../api/externalLink";
import {
  providerLabel,
  type AuthFlowStatus,
  type ProviderPlan,
} from "../api/types";

type DrawerTab =
  | "setup_token"
  | "device_oauth"
  | "browser_oauth"
  | "agy_cli"
  | "grok_cli"
  | "api_key"
  | "workspace_key";

interface Props {
  readonly provider: ProviderPlan;
  readonly existingCount: number;
  readonly providerMode: string;
  readonly client: CaptainClient;
  readonly inModal?: boolean;
  readonly onCancel: () => void;
  readonly onConnected: () => Promise<void>;
}

function defaultTabFor(provider: ProviderPlan): DrawerTab {
  switch (provider) {
    case "claude":
      return "setup_token";
    case "codex":
      return "device_oauth";
    case "gemini":
      return "agy_cli";
    case "grok":
      return "browser_oauth";
    case "opencode":
      return "api_key";
    case "opencode-go":
      return "workspace_key";
    case "openrouter":
      return "api_key";
  }
}

function tabsForProvider(
  provider: ProviderPlan,
): readonly { readonly id: DrawerTab; readonly label: string }[] {
  if (provider === "grok") {
    return [
      { id: "browser_oauth", label: "Browser OAuth" },
      { id: "device_oauth", label: "Device Auth" },
      { id: "grok_cli", label: "CLI / GROK_HOME" },
    ];
  }
  return [];
}

function extractWorkspaceIdPreview(raw: string): string | null {
  const match = /wrk_[A-Za-z0-9_-]{4,60}/.exec(raw.trim());
  return match ? match[0] : null;
}

function defaultCommandFor(provider: ProviderPlan): string {
  switch (provider) {
    case "claude":
      return "claude";
    case "codex":
      return "codex";
    case "gemini":
      return "agy";
    case "grok":
      return "grok";
    case "opencode":
    case "opencode-go":
      return "opencode";
    case "openrouter":
      return "pi";
  }
}

export function InlineConnectDrawer({
  provider,
  existingCount,
  providerMode,
  client,
  inModal = false,
  onCancel,
  onConnected,
}: Props) {
  const nextNum = existingCount + 1;
  const tabs = useMemo(() => tabsForProvider(provider), [provider]);

  const [tab, setTab] = useState<DrawerTab>(() => defaultTabFor(provider));
  const [label, setLabel] = useState(provider === "gemini" ? "Antigravity" : `#${nextNum}`);
  const [secretValue, setSecretValue] = useState("");
  const [workspaceInput, setWorkspaceInput] = useState("");
  const [cliCommand, setCliCommand] = useState("");
  const [configDir, setConfigDir] = useState("");
  const [flow, setFlow] = useState<AuthFlowStatus | null>(null);
  const [copiedTarget, setCopiedTarget] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  const activeFlowIdRef = useRef<string | null>(null);
  const activeFlowStateRef = useRef<string | null>(null);
  activeFlowIdRef.current = flow?.flow_id ?? null;
  activeFlowStateRef.current = flow?.state ?? null;

  useEffect(() => {
    setTab(defaultTabFor(provider));
    setLabel(provider === "gemini" ? "Antigravity" : `#${existingCount + 1}`);
    setSecretValue("");
    setWorkspaceInput("");
    setCliCommand("");
    setConfigDir("");
    setFlow(null);
    setErr(null);
    setCopiedTarget(null);
  }, [provider, existingCount]);

  useEffect(() => {
    return () => {
      const fid = activeFlowIdRef.current;
      const st = activeFlowStateRef.current;
      if (fid && st === "waiting") {
        void client.cancelAccountAuth(fid).catch(() => undefined);
      }
    };
  }, [client]);

  useEffect(() => {
    if (provider !== "codex") {
      return;
    }
    let cancelled = false;
    setBusy(true);
    setErr(null);
    void client
      .startAccountAuth({
        provider: "codex",
        method: "device_oauth",
        label: "",
        workspace_ref: "",
      })
      .then((started) => {
        if (cancelled) {
          void client.cancelAccountAuth(started.flow_id).catch(() => undefined);
          return;
        }
        setFlow(started);
      })
      .catch((eObj) => {
        if (!cancelled) {
          setErr(eObj instanceof Error ? eObj.message : "Could not request Codex device code.");
        }
      })
      .finally(() => {
        if (!cancelled) {
          setBusy(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [provider, client]);

  useEffect(() => {
    if (!flow || flow.state === "completed" || flow.state === "failed") {
      return;
    }
    let cancelled = false;
    const timer = window.setInterval(() => {
      void client
        .pollAccountAuth(flow.flow_id)
        .then((next) => {
          if (cancelled) {
            return;
          }
          setFlow(next);
          if (next.state === "completed") {
            void onConnected();
          }
        })
        .catch(() => undefined);
    }, 1800);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [flow, client, onConnected]);

  const detectedWrk = useMemo(
    () => (provider === "opencode-go" ? extractWorkspaceIdPreview(workspaceInput) : null),
    [provider, workspaceInput],
  );

  const tokenFormatTag = useMemo(() => {
    const trimmed = secretValue.trim();
    if (!trimmed) {
      return null;
    }
    if (provider === "claude" && trimmed.includes("sk-ant-oat01-")) {
      return "sk-ant-oat01 detected";
    }
    if ((provider === "opencode" || provider === "opencode-go") && trimmed.startsWith("oc_sk_")) {
      return "oc_sk_ key detected";
    }
    if (provider === "openrouter" && trimmed.startsWith("sk-or-v1-")) {
      return "sk-or-v1 key detected";
    }
    return null;
  }, [provider, secretValue]);

  const claudeApiKeyWarning =
    provider === "claude" && secretValue.trim().startsWith("sk-ant-api");

  function copyWithFeedback(key: string, text: string) {
    if (!text) {
      return;
    }
    if (navigator.clipboard) {
      void navigator.clipboard.writeText(text).then(() => {
        setCopiedTarget(key);
        window.setTimeout(() => {
          setCopiedTarget((cur) => (cur === key ? null : cur));
        }, 1800);
      });
    }
  }

  function handleCancelClick() {
    if (flow && flow.state === "waiting") {
      void client.cancelAccountAuth(flow.flow_id).catch(() => undefined);
    }
    onCancel();
  }

  async function handleStartFlow(method: string, openWindow: boolean) {
    if (flow && flow.state === "waiting") {
      void client.cancelAccountAuth(flow.flow_id).catch(() => undefined);
    }
    setErr(null);
    setBusy(true);
    try {
      const sendLabel =
        provider === "codex" || provider === "gemini" || provider === "grok"
          ? label.trim() === `#${nextNum}`
            ? ""
            : label.trim()
          : label.trim() || `#${nextNum}`;
      const started = await client.startAccountAuth({
        provider,
        method,
        label: sendLabel,
        workspace_ref: workspaceInput.trim(),
        cli_command: cliCommand.trim(),
      });
      setFlow(started);
      if (
        openWindow &&
        started.verification_url &&
        providerMode !== "simulated-demo" &&
        typeof window !== "undefined"
      ) {
        openExternalUrl(started.verification_url);
      }
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Could not start sign-in flow.");
    } finally {
      setBusy(false);
    }
  }

  async function handleCompleteFlow(tokenOrUrl = "") {
    if (!flow) {
      return;
    }
    setErr(null);
    setBusy(true);
    try {
      const sendLabel =
        (provider === "codex" || provider === "gemini" || provider === "grok") &&
        label.trim() === `#${nextNum}`
          ? ""
          : label.trim() || `#${nextNum}`;
      const res = await client.completeAccountAuth(flow.flow_id, {
        token_or_url: tokenOrUrl,
        label: sendLabel,
      });
      setFlow(res);
      if (res.state === "completed") {
        await onConnected();
      }
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Could not finish sign-in.");
    } finally {
      setBusy(false);
    }
  }

  async function handleDirectSubmit(e: FormEvent) {
    e.preventDefault();
    if (claudeApiKeyWarning) {
      setErr(
        "Anthropic API keys are not used in Helmroom. Paste a sk-ant-oat01-... setup token from your Claude subscription.",
      );
      return;
    }
    setErr(null);
    setBusy(true);
    try {
      const cleanLabel = label.trim() || (provider === "gemini" ? "Antigravity" : `#${nextNum}`);
      const cleanCmd = cliCommand.trim();
      if (provider === "claude") {
        await client.createAccount({
          provider: "claude",
          label: cleanLabel,
          auth_method: secretValue.trim() ? "setup_token" : cleanCmd ? "cli_wrapper" : "setup_token",
          cli_command: cleanCmd,
          env_var_name: "CLAUDE_CODE_OAUTH_TOKEN",
          secret_value: secretValue.trim(),
        });
      } else if (provider === "gemini") {
        await client.createAccount({
          provider: "gemini",
          label: cleanLabel,
          auth_method: "agy_cli",
          cli_command: cleanCmd,
        });
      } else if (provider === "grok") {
        const cleanDir = configDir.trim();
        await client.createAccount({
          provider: "grok",
          label: cleanLabel,
          auth_method: cleanCmd && !cleanDir ? "cli_wrapper" : "grok_cli",
          cli_command: cleanCmd,
          config_dir: cleanDir,
          env_var_name: cleanDir ? "GROK_HOME" : "",
        });
      } else if (provider === "opencode-go") {
        await client.createAccount({
          provider: "opencode-go",
          label: cleanLabel,
          auth_method: "workspace_key",
          workspace_ref: workspaceInput.trim(),
          cli_command: cleanCmd,
          env_var_name: "OPENCODE_API_KEY",
          secret_value: secretValue.trim(),
        });
      } else {
        const envMap: Record<ProviderPlan, string> = {
          claude: "CLAUDE_CODE_OAUTH_TOKEN",
          codex: "CODEX_HOME",
          gemini: "",
          grok: "GROK_HOME",
          opencode: "OPENCODE_API_KEY",
          "opencode-go": "OPENCODE_API_KEY",
          openrouter: "OPENROUTER_API_KEY",
        };
        await client.createAccount({
          provider,
          label: cleanLabel,
          auth_method: "api_key",
          workspace_ref: workspaceInput.trim(),
          cli_command: cleanCmd,
          env_var_name: envMap[provider],
          secret_value: secretValue.trim(),
        });
      }
      await onConnected();
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Failed connecting account.");
    } finally {
      setBusy(false);
    }
  }

  const isDemo = providerMode === "simulated-demo";
  const showDirectForm =
    provider === "claude" || tab === "api_key" || tab === "workspace_key";

  return (
    <div
      className={inModal ? "inline-connect-modal-body" : "inline-connect-drawer"}
      data-provider={provider}
      aria-label={`Connect ${providerLabel(provider)}`}
    >
      {tabs.length > 0 && (
        <div className="icd-modal-tabs">
          <div className="inline-seg-tabs" role="tablist">
            {tabs.map((t) => (
              <button
                key={t.id}
                type="button"
                role="tab"
                aria-selected={tab === t.id}
                className={`inline-seg-tab ${tab === t.id ? "inline-seg-tab-active" : ""}`}
                onClick={() => {
                  if (flow && flow.state === "waiting") {
                    void client.cancelAccountAuth(flow.flow_id).catch(() => undefined);
                  }
                  setTab(t.id);
                  setFlow(null);
                  setErr(null);
                }}
              >
                {t.label}
              </button>
            ))}
          </div>
        </div>
      )}

      {provider === "grok" ? (
        tab === "grok_cli" ? (
          <form className="connect-step-list" onSubmit={(e) => void handleDirectSubmit(e)}>
            <div className="connect-step">
              <div className="connect-step-label">
                1. Sign in with Grok Build CLI (<code className="chat-code">grok</code>) or point
                to an existing <code className="chat-code">GROK_HOME</code> folder or CLI wrapper
              </div>
              <div className="connect-code-box connect-code-box-compact">
                <code className="connect-cmd-val mono">grok login</code>
                <button
                  type="button"
                  className="connect-copy-btn"
                  onClick={() => copyWithFeedback("grok-cmd", "grok login")}
                >
                  {copiedTarget === "grok-cmd" ? "Copied" : "Copy"}
                </button>
              </div>
            </div>

            <div className="connect-step">
              <div className="icd-grid">
                <div className="m-field">
                  <label htmlFor="icd-grok-dir" className="m-label">
                    GROK_HOME directory <span className="m-opt">(optional)</span>
                  </label>
                  <input
                    id="icd-grok-dir"
                    className="m-input mono"
                    value={configDir}
                    onChange={(e) => setConfigDir(e.target.value)}
                    placeholder="~/.grok (blank = default)"
                  />
                </div>
                <div className="m-field icd-label-col">
                  <label htmlFor="icd-grok-label" className="m-label">
                    Seat label
                  </label>
                  <input
                    id="icd-grok-label"
                    className="m-input"
                    value={label}
                    onChange={(e) => setLabel(e.target.value)}
                    placeholder={`#${nextNum}`}
                    required
                  />
                </div>
              </div>
            </div>

            <div className="connect-step">
              <div className="m-field">
                <label htmlFor="icd-grok-cli-cmd" className="m-label">
                  CLI command <span className="m-opt">(optional)</span>
                </label>
                <input
                  id="icd-grok-cli-cmd"
                  className="m-input mono"
                  value={cliCommand}
                  onChange={(e) => setCliCommand(e.target.value)}
                  placeholder="grok (blank = ~/.grok/bin/grok)"
                />
                <span className="icd-cmd-hint">
                  Leave blank to use <code className="chat-code">~/.grok/bin/grok</code>, or specify
                  a wrapper command. Set <code className="chat-code">GROK_HOME</code> to isolate
                  multiple Grok seats.
                </span>
              </div>
            </div>

            {err && <div className="m-banner m-banner-err">{err}</div>}

            <div className="icd-foot">
              <span className="icd-foot-hint">
                Connects your existing Grok Build session and probes weekly quota via{" "}
                <code className="chat-code">grok usage --json</code>.
              </span>
              <div className="icd-foot-actions">
                <button type="button" className="btn-pill btn-pill-ghost" onClick={handleCancelClick}>
                  Cancel
                </button>
                <button type="submit" className="btn-pill btn-pill-accent" disabled={busy}>
                  {busy ? "Connecting..." : "Connect Grok"}
                </button>
              </div>
            </div>
          </form>
        ) : (
          <div className="connect-step-list">
            {!flow && (
              <>
                <div className="connect-step">
                  <div className="connect-step-label">
                    {tab === "device_oauth"
                      ? "Sign in on a headless or remote host using `grok login --device-auth` inside an isolated GROK_HOME seat directory."
                      : "Sign in via browser OAuth using `grok login --oauth` inside an isolated GROK_HOME seat directory."}
                  </div>
                  <div className="icd-grid">
                    <div className="m-field">
                      <label htmlFor="icd-grok-oauth-label" className="m-label">
                        Seat label
                      </label>
                      <input
                        id="icd-grok-oauth-label"
                        className="m-input"
                        value={label}
                        onChange={(e) => setLabel(e.target.value)}
                        placeholder={`#${nextNum}`}
                      />
                    </div>
                    <div className="m-field">
                      <label htmlFor="icd-grok-oauth-cmd" className="m-label">
                        CLI command <span className="m-opt">(optional)</span>
                      </label>
                      <input
                        id="icd-grok-oauth-cmd"
                        className="m-input mono"
                        value={cliCommand}
                        onChange={(e) => setCliCommand(e.target.value)}
                        placeholder="grok (blank = default)"
                      />
                    </div>
                  </div>
                </div>

                {err && <div className="m-banner m-banner-err">{err}</div>}

                <div className="icd-foot">
                  <span className="icd-foot-hint">
                    Creates a dedicated <code className="chat-code">GROK_HOME</code> folder so
                    multiple Grok seats stay isolated.
                  </span>
                  <div className="icd-foot-actions">
                    <button
                      type="button"
                      className="btn-pill btn-pill-ghost"
                      onClick={handleCancelClick}
                    >
                      Cancel
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-pill-accent"
                      disabled={busy}
                      onClick={() => void handleStartFlow(tab, tab === "browser_oauth")}
                    >
                      {busy
                        ? "Starting..."
                        : tab === "device_oauth"
                          ? "Start Device Auth"
                          : "Sign in with Grok"}
                    </button>
                  </div>
                </div>
              </>
            )}

            {flow && (
              <>
                {flow.device_code && (
                  <div className="connect-step">
                    <div className="connect-step-label">1. Copy this code</div>
                    <div className="connect-code-box">
                      <span
                        className="connect-code-val mono"
                        data-device-code={flow.device_code}
                      >
                        {flow.device_code}
                      </span>
                      <button
                        type="button"
                        className="connect-copy-btn"
                        onClick={() => copyWithFeedback("grok-code", flow.device_code ?? "")}
                      >
                        {copiedTarget === "grok-code" ? "Copied" : "Copy"}
                      </button>
                    </div>
                  </div>
                )}

                <div className="connect-step">
                  <div className="connect-step-label">
                    {flow.device_code
                      ? "2. Open the Grok sign-in page and complete authentication"
                      : "1. Open the Grok sign-in link in your browser to authenticate this seat"}
                  </div>
                  <div className="connect-btn-row">
                    {flow.verification_url && (
                      <a
                        href={flow.verification_url}
                        target="_blank"
                        rel="noopener noreferrer"
                        className="btn-pill btn-pill-subtle dcb-link-btn"
                      >
                        Open Grok sign-in ↗
                      </a>
                    )}
                    {flow.verification_url && (
                      <button
                        type="button"
                        className="btn-pill btn-pill-ghost"
                        onClick={() => copyWithFeedback("grok-link", flow.verification_url ?? "")}
                      >
                        {copiedTarget === "grok-link" ? "Copied link" : "Copy link"}
                      </button>
                    )}
                  </div>
                </div>

                <div className="connect-wait-bar">
                  <span
                    className={`icd-pulse ${flow.state === "failed" ? "icd-pulse-err" : ""}`}
                    aria-hidden="true"
                  />
                  <div className="connect-wait-copy">
                    <span className="connect-wait-title">
                      {flow.state === "failed"
                        ? flow.status_detail
                        : "Waiting for Grok sign-in..."}
                    </span>
                    <span className="connect-wait-sub">
                      Helmroom detects completion automatically once you approve in your browser.
                    </span>
                  </div>
                  <div className="connect-wait-actions">
                    {isDemo && flow.state !== "completed" && (
                      <button
                        type="button"
                        className="btn-pill btn-pill-subtle"
                        disabled={busy}
                        onClick={() => void handleCompleteFlow()}
                      >
                        {busy ? "Finishing..." : "Complete Demo Sign-In"}
                      </button>
                    )}
                    {flow.state === "failed" && (
                      <button
                        type="button"
                        className="btn-pill btn-pill-accent"
                        disabled={busy}
                        onClick={() => void handleStartFlow(tab, tab === "browser_oauth")}
                      >
                        Retry
                      </button>
                    )}
                  </div>
                </div>

                {err && <div className="m-banner m-banner-err">{err}</div>}

                <div className="icd-foot">
                  <span />
                  <div className="icd-foot-actions">
                    <button
                      type="button"
                      className="btn-pill btn-pill-ghost"
                      onClick={handleCancelClick}
                    >
                      Cancel
                    </button>
                  </div>
                </div>
              </>
            )}
          </div>
        )
      ) : provider === "codex" ? (
        <div className="connect-step-list">
          {!flow && busy && (
            <div className="connect-wait-bar">
              <span className="icd-pulse" aria-hidden="true" />
              <div className="connect-wait-copy">
                <span className="connect-wait-title">Requesting one-time code from OpenAI...</span>
              </div>
            </div>
          )}

          {flow && (
            <>
              <div className="connect-step">
                <div className="connect-step-label">1. Copy this code</div>
                <div className="connect-code-box">
                  <span className="connect-code-val mono" data-device-code={flow.device_code ?? ""}>
                    {flow.device_code ?? "----"}
                  </span>
                  <button
                    type="button"
                    className="connect-copy-btn"
                    onClick={() => copyWithFeedback("code", flow.device_code ?? "")}
                  >
                    {copiedTarget === "code" ? "Copied" : "Copy"}
                  </button>
                </div>
              </div>

              <div className="connect-step">
                <div className="connect-step-label">
                  2. Sign in to ChatGPT, select your workspace if prompted, and enter the code
                </div>
                <div className="connect-btn-row">
                  {flow.verification_url && (
                    <a
                      href={flow.verification_url}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="btn-pill btn-pill-subtle dcb-link-btn"
                    >
                      Verification page ↗
                    </a>
                  )}
                  {flow.verification_url && (
                    <button
                      type="button"
                      className="btn-pill btn-pill-ghost"
                      onClick={() => copyWithFeedback("codex-link", flow.verification_url ?? "")}
                    >
                      {copiedTarget === "codex-link" ? "Copied link" : "Copy link"}
                    </button>
                  )}
                </div>
              </div>

              <div className="connect-wait-bar">
                <span
                  className={`icd-pulse ${flow.state === "failed" ? "icd-pulse-err" : ""}`}
                  aria-hidden="true"
                />
                <div className="connect-wait-copy">
                  <span className="connect-wait-title">
                    {flow.state === "failed" ? flow.status_detail : "Waiting for Codex"}
                  </span>
                  <span className="connect-wait-sub">
                    Only continue if you started this login in Helmroom.
                  </span>
                </div>
                <div className="connect-wait-actions">
                  {isDemo && flow.state !== "completed" && (
                    <button
                      type="button"
                      className="btn-pill btn-pill-subtle"
                      disabled={busy}
                      onClick={() => void handleCompleteFlow()}
                    >
                      {busy ? "Finishing..." : "Complete Demo Sign-In"}
                    </button>
                  )}
                  {flow.state === "failed" && (
                    <button
                      type="button"
                      className="btn-pill btn-pill-accent"
                      disabled={busy}
                      onClick={() => void handleStartFlow("device_oauth", false)}
                    >
                      Get new code
                    </button>
                  )}
                </div>
              </div>
            </>
          )}

          {err && (
            <div className="m-banner m-banner-err">
              <span>{err}</span>
            </div>
          )}

          {err && !flow && (
            <div className="icd-foot">
              <span />
              <div className="icd-foot-actions">
                <button type="button" className="btn-pill btn-pill-ghost" onClick={handleCancelClick}>
                  Cancel
                </button>
                <button
                  type="button"
                  className="btn-pill btn-pill-accent"
                  disabled={busy}
                  onClick={() => void handleStartFlow("device_oauth", false)}
                >
                  Retry
                </button>
              </div>
            </div>
          )}
        </div>
      ) : showDirectForm ? (
        <form className="connect-step-list" onSubmit={(e) => void handleDirectSubmit(e)}>
          {provider === "claude" && (
            <div className="connect-step">
              <div className="connect-step-label">
                1. Generate a 1-year setup token from your terminal (using{" "}
                <code className="chat-code">claude</code> or your Claude CLI shim)
              </div>
              <div className="connect-code-box connect-code-box-compact">
                <code className="connect-cmd-val mono">claude setup-token</code>
                <button
                  type="button"
                  className="connect-copy-btn"
                  onClick={() => copyWithFeedback("claude-cmd", "claude setup-token")}
                >
                  {copiedTarget === "claude-cmd" ? "Copied" : "Copy"}
                </button>
              </div>
            </div>
          )}

          {provider === "opencode" && (
            <div className="connect-step">
              <div className="connect-step-label">
                1. Copy your OpenCode plan key from{" "}
                <a
                  href="https://opencode.ai/console"
                  target="_blank"
                  rel="noopener noreferrer"
                  className="icd-link"
                >
                  opencode.ai/console ↗
                </a>
              </div>
            </div>
          )}

          {provider === "openrouter" && (
            <div className="connect-step">
              <div className="connect-step-label">
                1. Copy your API key from{" "}
                <a
                  href="https://openrouter.ai/settings/keys"
                  target="_blank"
                  rel="noopener noreferrer"
                  className="icd-link"
                >
                  openrouter.ai/settings/keys ↗
                </a>
              </div>
            </div>
          )}

          {provider === "opencode-go" && (
            <div className="connect-step">
              <div className="icd-label-row">
                <label htmlFor={`icd-wrk-${provider}`} className="connect-step-label">
                  1. Paste your OpenCode Go workspace URL or ID
                </label>
                {detectedWrk && (
                  <span className="icd-detect-pill mono">{detectedWrk} detected</span>
                )}
              </div>
              <input
                id={`icd-wrk-${provider}`}
                className="m-input mono"
                value={workspaceInput}
                onChange={(e) => setWorkspaceInput(e.target.value)}
                placeholder="https://opencode.ai/workspace/wrk_01J9XK4M/go"
                required
                autoFocus
              />
            </div>
          )}

          <div className="connect-step">
            <div className="connect-step-label">
              {provider === "claude"
                ? "2. Paste the setup token below"
                : provider === "opencode-go"
                  ? "2. Paste your workspace plan key"
                  : provider === "opencode"
                    ? "2. Paste your plan key below"
                    : "2. Paste your OpenRouter API key below"}
            </div>
            <div className="icd-grid">
              <div className="m-field">
                <div className="icd-label-row">
                  <label htmlFor={`icd-secret-${provider}`} className="m-label">
                    {provider === "claude"
                      ? "Claude setup token"
                      : provider === "opencode-go"
                        ? "Workspace plan key"
                        : provider === "opencode"
                          ? "OpenCode plan key"
                          : "OpenRouter API key"}
                  </label>
                  {tokenFormatTag && (
                    <span className="icd-detect-pill mono">{tokenFormatTag}</span>
                  )}
                </div>
                <input
                  id={`icd-secret-${provider}`}
                  type="password"
                  className="m-input mono"
                  value={secretValue}
                  onChange={(e) => setSecretValue(e.target.value)}
                  placeholder={
                    provider === "claude"
                      ? cliCommand.trim()
                        ? "sk-ant-oat01-... (optional for quota)"
                        : "sk-ant-oat01-..."
                      : provider === "opencode" || provider === "opencode-go"
                        ? "oc_sk_..."
                        : "sk-or-v1-..."
                  }
                  required={provider !== "claude" || cliCommand.trim().length === 0}
                  autoFocus={provider !== "opencode-go"}
                />
              </div>

              <div className="m-field icd-label-col">
                <label htmlFor={`icd-label-${provider}`} className="m-label">
                  Seat label
                </label>
                <input
                  id={`icd-label-${provider}`}
                  className="m-input"
                  value={label}
                  onChange={(e) => setLabel(e.target.value)}
                  placeholder={`#${nextNum}`}
                  required
                />
              </div>
            </div>
          </div>

          <div className="connect-step">
            <div className="m-field">
              <label htmlFor={`icd-cli-cmd-${provider}`} className="m-label">
                CLI command <span className="m-opt">(optional)</span>
              </label>
              <input
                id={`icd-cli-cmd-${provider}`}
                className="m-input mono"
                value={cliCommand}
                onChange={(e) => setCliCommand(e.target.value)}
                placeholder={
                  provider === "claude"
                    ? "claude-acc1 (blank = claude)"
                    : `${defaultCommandFor(provider)} (blank = default)`
                }
              />
              <span className="icd-cmd-hint">
                Leave blank for default <code className="chat-code">{defaultCommandFor(provider)}</code>, or specify a per-account wrapper (e.g. <code className="chat-code">claude-acc1</code>) to preserve its own config dir and MCPs.
              </span>
            </div>
          </div>

          {claudeApiKeyWarning && (
            <div className="m-banner m-banner-err">
              Anthropic API keys (sk-ant-api...) are not accepted. Use a Claude subscription setup
              token (sk-ant-oat01-...).
            </div>
          )}

          {err && <div className="m-banner m-banner-err">{err}</div>}

          <div className="icd-foot">
            <span className="icd-foot-hint">
              {provider === "claude"
                ? "Stored locally in Helmroom's SQLite vault. Live 5h and weekly usage refreshes automatically."
                : "Stored write-only inside Captain's local SQLite vault and never echoed back."}
            </span>
            <div className="icd-foot-actions">
              <button type="button" className="btn-pill btn-pill-ghost" onClick={handleCancelClick}>
                Cancel
              </button>
              <button
                type="submit"
                className="btn-pill btn-pill-accent"
                disabled={busy || claudeApiKeyWarning}
              >
                {busy ? "Connecting..." : `Connect ${providerLabel(provider)}`}
              </button>
            </div>
          </div>
        </form>
      ) : (
        <form className="connect-step-list" onSubmit={(e) => void handleDirectSubmit(e)}>
          <div className="connect-step">
            <div className="connect-step-label">
              1. Sign in with Antigravity CLI (<code className="chat-code">agy</code>) using your
              Google AI Pro or Ultra plan (
              <a
                href="https://antigravity.google/docs/install"
                target="_blank"
                rel="noopener noreferrer"
                className="icd-link"
              >
                install guide ↗
              </a>
              )
            </div>
            <div className="connect-code-box connect-code-box-compact">
              <code className="connect-cmd-val mono">agy login</code>
              <button
                type="button"
                className="connect-copy-btn"
                onClick={() => copyWithFeedback("agy-cmd", "agy login")}
              >
                {copiedTarget === "agy-cmd" ? "Copied" : "Copy"}
              </button>
            </div>
          </div>

          <div className="connect-step">
            <div className="icd-grid">
              <div className="m-field">
                <label htmlFor="icd-agy-label" className="m-label">
                  Account label
                </label>
                <input
                  id="icd-agy-label"
                  className="m-input"
                  value={label}
                  onChange={(e) => setLabel(e.target.value)}
                  placeholder="Antigravity"
                  required
                />
              </div>
              <div className="m-field">
                <label htmlFor="icd-agy-cmd" className="m-label">
                  CLI command <span className="m-opt">(optional)</span>
                </label>
                <input
                  id="icd-agy-cmd"
                  className="m-input mono"
                  value={cliCommand}
                  onChange={(e) => setCliCommand(e.target.value)}
                  placeholder="agy (blank = default)"
                />
              </div>
            </div>
          </div>

          {err && <div className="m-banner m-banner-err">{err}</div>}

          <div className="icd-foot">
            <span className="icd-foot-hint">
              Uses your machine&apos;s active Antigravity CLI (agy) Google session. One active
              Gemini account per machine.
            </span>
            <div className="icd-foot-actions">
              <button type="button" className="btn-pill btn-pill-ghost" onClick={handleCancelClick}>
                Cancel
              </button>
              <button type="submit" className="btn-pill btn-pill-accent" disabled={busy}>
                {busy ? "Connecting..." : "Connect Antigravity"}
              </button>
            </div>
          </div>
        </form>
      )}
    </div>
  );
}
