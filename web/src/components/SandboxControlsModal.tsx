import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type FormEvent,
  type KeyboardEvent,
} from "react";
import type { CaptainClient } from "../api/client";
import { openExternalUrl } from "../api/externalLink";
import type {
  Mission,
  MissionSandboxPolicy,
  Project,
  ProviderAccount,
  ProviderPlan,
  SandboxDetectResponse,
  SandboxExposedPortResponse,
  SandboxInstance,
  SandboxKindInfo,
  SandboxProfile,
  SandboxRunNote,
  SandboxSnapshotResponse,
  Worker,
} from "../api/types";
import {
  SANDBOX_CALLBACK_INPUT_ID,
  SANDBOX_SOLO_MODE_TEXT,
  captainInheritLabel,
  captainPolicy,
  crewmateInheritLabel,
  describeSandboxError,
  describeSandboxPlacement,
  describeSandboxRun,
  effectiveSandboxSummary,
  findAgentSandboxInstance,
  formatSandboxAge,
  formatSandboxResources,
  gateSandboxAction,
  isRestingSandboxState,
  isSoloSandboxProfile,
  liveSandboxInstances,
  maskSandboxUrl,
  resolveEffectiveSandboxProfile,
  safeSandboxUrl,
  sandboxActionLabel,
  sandboxCapabilitiesForInstance,
  sandboxControlsNote,
  sandboxCredentialNoun,
  sandboxExposeAlwaysPublic,
  sandboxExposePortNote,
  sandboxFixedExposePort,
  sandboxKindNeedsSecret,
  sandboxProfileReadiness,
  sandboxProfileReadinessNote,
  sandboxProfileReadinessText,
  sandboxProviderTitle,
  sandboxSnapshotNote,
  sandboxSourceLabel,
  sandboxStateLabel,
  sandboxStateTone,
  sandboxTopologyLabel,
  splitSandboxProviderMessage,
  upsertSandboxExposedPort,
  validateSandboxPort,
  validateSandboxSnapshotId,
  validateSandboxVmName,
  visibleSandboxActions,
  type EffectiveSandboxProfile,
  type SandboxAction,
  type SandboxErrorText,
  type SandboxPlacementInfo,
  type SandboxSettingsRequest,
  type SandboxTone,
} from "../utils/sandboxes";
import { sandboxAccountReadiness, sandboxAgentAccounts } from "../utils/sandboxOnboarding";
import { Modal } from "./Modal";
import { SandboxAccountNote } from "./SandboxAccountNote";
import { SandboxPickerField, SandboxStateDot } from "./SandboxPicker";
import { AvatarPortrait } from "./Avatars";
import { SandboxProviderIcon, SandboxInlineText } from "./SandboxProviderIcons";

type ActionPanel = "fork" | "snapshot" | "restore" | "expose_port" | "destroy";

function isPanelAction(action: SandboxAction): action is ActionPanel {
  return action !== "pause" && action !== "resume";
}

/** Finds the button of an action on a VM card. Pause and Resume take turns in one place, so they answer to one name. */
function actionButtonSelector(action: SandboxAction): string {
  return isPanelAction(action) ? `[data-sandbox-action="${action}"]` : '[data-sandbox-slot="power"]';
}

/**
 * True when the keyboard is nowhere useful: on nothing, on the page itself, on the bare frame of a dialog, or on
 * a control that has just been switched off.
 */
function keyboardIsStranded(active: Element | null): boolean {
  return (
    active === null ||
    active === document.body ||
    active.getAttribute("role") === "dialog" ||
    active.hasAttribute("disabled")
  );
}

/** Puts the keyboard on the first control in `root` that matches, unless that control is switched off. */
function focusWithin(root: HTMLElement, selector: string): boolean {
  const target = root.querySelector<HTMLElement>(selector);
  if (target === null || target.hasAttribute("disabled")) {
    return false;
  }
  target.focus();
  return true;
}

// why: the daemon hands back the link of a port once, when the port is exposed, and lists it nowhere after that.
// What it handed back is kept here for as long as the page lives, so closing a dialog or reading the list of VMs
// again does not lose a link that still works.
const exposedPortsByVm = new Map<string, readonly SandboxExposedPortResponse[]>();
const exposedPortListeners = new Set<() => void>();
const NO_EXPOSED_PORTS: readonly SandboxExposedPortResponse[] = [];

function tellExposedPortListeners(): void {
  for (const listener of exposedPortListeners) {
    listener();
  }
}

function subscribeExposedPorts(listener: () => void): () => void {
  exposedPortListeners.add(listener);
  return () => {
    exposedPortListeners.delete(listener);
  };
}

function rememberExposedPort(instanceId: string, port: SandboxExposedPortResponse): void {
  exposedPortsByVm.set(
    instanceId,
    upsertSandboxExposedPort(exposedPortsByVm.get(instanceId) ?? NO_EXPOSED_PORTS, port),
  );
  tellExposedPortListeners();
}

function forgetExposedPorts(instanceId: string): void {
  if (exposedPortsByVm.delete(instanceId)) {
    tellExposedPortListeners();
  }
}

/** The ports a VM was asked to expose since the page loaded, lowest first. */
function useExposedPorts(instanceId: string): readonly SandboxExposedPortResponse[] {
  return useSyncExternalStore(
    subscribeExposedPorts,
    () => exposedPortsByVm.get(instanceId) ?? NO_EXPOSED_PORTS,
    () => NO_EXPOSED_PORTS,
  );
}

const BUSY_LABELS: Record<SandboxAction, string> = {
  pause: "Pausing...",
  resume: "Resuming...",
  fork: "Forking...",
  snapshot: "Saving...",
  restore: "Restoring...",
  expose_port: "Exposing...",
  destroy: "Destroying...",
};

/** A button that copies text. `ariaLabel` names what is copied when the visible label alone would not. */
export function CopyButton({
  text,
  label = "Copy",
  ariaLabel,
}: {
  readonly text: string;
  readonly label?: string;
  readonly ariaLabel?: string | undefined;
}) {
  const [copied, setCopied] = useState(false);
  const timerRef = useRef<number | null>(null);

  useEffect(
    () => () => {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
      }
    },
    [],
  );

  function handleCopy() {
    if (typeof navigator === "undefined" || !navigator.clipboard?.writeText) {
      return;
    }
    void navigator.clipboard
      .writeText(text)
      .then(() => {
        setCopied(true);
        if (timerRef.current !== null) {
          window.clearTimeout(timerRef.current);
        }
        timerRef.current = window.setTimeout(() => setCopied(false), 1600);
      })
      .catch(() => undefined);
  }

  return (
    <button
      type="button"
      className="btn-pill btn-pill-subtle"
      data-action="copy-text"
      aria-label={copied ? "Copied" : ariaLabel}
      onClick={handleCopy}
    >
      {copied ? "Copied" : label}
    </button>
  );
}

/**
 * What went wrong, in one plain sentence, with what to do about it.
 *
 * The provider's own wording (a status code, an error code) is kept, but behind a toggle: it helps when asking
 * for support and reads as noise otherwise.
 */
export function SandboxErrorBanner({ error }: { readonly error: SandboxErrorText }) {
  return (
    <div className="m-banner m-banner-err sbx-error" role="alert">
      <span>{error.message}</span>
      {error.hint && (
        <span className="sbx-error-hint">
          <SandboxInlineText text={error.hint} />
        </span>
      )}
      {error.detail && (
        <details className="sbx-error-details">
          <summary>Show details</summary>
          <span className="sbx-error-detail mono">{error.detail}</span>
        </details>
      )}
    </div>
  );
}

const UNSAFE_ADDRESS_NOTE =
  "The provider returned an address that is not https, so it is not offered as a link.";

/**
 * An address a provider handed back: shown as text, and opened only once it has passed the safety check.
 *
 * A token in the address is drawn as dots, here and in the tooltip, so a shared screen gives nothing away; Copy
 * and Open still use the address as it is. While the VM rests the address serves nothing, so it is dimmed and
 * Open gives way to a few words that say when it works again.
 */
function SandboxAddress({
  rawUrl,
  openLabel,
  copyAriaLabel,
  resting = false,
}: {
  readonly rawUrl: string;
  readonly openLabel: string;
  readonly copyAriaLabel?: string | undefined;
  readonly resting?: boolean;
}) {
  const safeUrl = safeSandboxUrl(rawUrl);
  if (!safeUrl) {
    return (
      <div className="sbx-address sbx-address-blocked">
        <span className="sbx-address-note">{UNSAFE_ADDRESS_NOTE}</span>
      </div>
    );
  }
  const shown = maskSandboxUrl(safeUrl);
  return (
    <div className={`sbx-address ${resting ? "sbx-address-resting" : ""}`}>
      <span className="sbx-address-url mono" title={shown.display}>
        {shown.display}
      </span>
      <span className="sbx-address-actions">
        <CopyButton text={safeUrl} ariaLabel={copyAriaLabel} />
        {resting ? (
          <span className="sbx-address-wait">Available when resumed</span>
        ) : (
          <button
            type="button"
            className="btn-pill btn-pill-subtle"
            data-action="open-sandbox-url"
            onClick={() => openExternalUrl(safeUrl)}
          >
            {openLabel} ↗
          </button>
        )}
      </span>
    </div>
  );
}

/** One exposed port: its number, who can open its link, and the link itself with any token hidden. */
function SandboxPortRow({
  port,
  resting,
}: {
  readonly port: SandboxExposedPortResponse;
  readonly resting: boolean;
}) {
  const safeUrl = safeSandboxUrl(port.url);
  const shown = safeUrl ? maskSandboxUrl(safeUrl) : null;
  return (
    <li
      className={`sbx-port-row ${resting ? "sbx-port-row-resting" : ""}`}
      data-sandbox-port={port.port}
      data-sandbox-port-access={port.public ? "public" : "private"}
    >
      <span className="sbx-port-name mono">Port {port.port}</span>
      <span
        className={`sbx-port-access ${port.public ? "sbx-port-access-public" : ""}`}
        title={
          port.public
            ? "Anyone who has this link can open it."
            : shown?.masked
              ? "The link carries its own access token. Share it only with people who may open the port."
              : "Not open to everyone: the provider decides who may open this link."
        }
      >
        {port.public ? "Public link" : "Private link"}
      </span>
      {safeUrl && shown ? (
        <>
          <span className="sbx-port-url mono" title={shown.display}>
            {shown.display}
          </span>
          <span className="sbx-address-actions">
            <CopyButton text={safeUrl} ariaLabel={`Copy the link of port ${port.port}`} />
            {resting ? (
              <span className="sbx-address-wait">Available when resumed</span>
            ) : (
              <button
                type="button"
                className="btn-pill btn-pill-subtle"
                data-action="open-sandbox-port"
                aria-label={`Open port ${port.port}`}
                onClick={() => openExternalUrl(safeUrl)}
              >
                Open ↗
              </button>
            )}
          </span>
        </>
      ) : (
        <span className="sbx-address-note">{UNSAFE_ADDRESS_NOTE}</span>
      )}
    </li>
  );
}

interface SandboxInstanceCardProps {
  readonly instance: SandboxInstance;
  readonly profiles: readonly SandboxProfile[];
  readonly kinds: readonly SandboxKindInfo[];
  readonly client: CaptainClient;
  /** Who runs in this VM, such as `Captain Nova and crew`. */
  readonly ownerLabel: string;
  /** Marks the VM the open room's agent runs in. */
  readonly primary?: boolean;
  readonly compact?: boolean;
  /** Called after any action, successful or not, so the list can be read again. */
  readonly onChanged: () => void | Promise<void>;
}

/** One VM with its details and the controls its backend supports. */
export function SandboxInstanceCard({
  instance,
  profiles,
  kinds,
  client,
  ownerLabel,
  compact = false,
  primary = false,
  onChanged,
}: SandboxInstanceCardProps) {
  const [busy, setBusy] = useState<SandboxAction | null>(null);
  const [panel, setPanel] = useState<ActionPanel | null>(null);
  const [error, setError] = useState<SandboxErrorText | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [forkName, setForkName] = useState("");
  const [snapshotName, setSnapshotName] = useState("");
  const [restoreId, setRestoreId] = useState("");
  const fixedPort = sandboxFixedExposePort(instance.provider_kind);
  const [port, setPort] = useState(fixedPort !== null ? String(fixedPort) : "");
  const [exposePublic, setExposePublic] = useState(false);
  const [panelErr, setPanelErr] = useState<string | null>(null);
  const [snapshot, setSnapshot] = useState<SandboxSnapshotResponse | null>(null);
  /** The control that takes the keyboard once the card has been drawn again; a new object asks again. */
  const [focusAsk, setFocusAsk] = useState<{ readonly selector: string } | null>(null);
  const ports = useExposedPorts(instance.id);
  const cardRef = useRef<HTMLElement | null>(null);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  // why: a button that was pressed is switched off while its action runs and a panel goes away when it is done,
  // and either can leave the keyboard on nothing; it is put back on the control a person would reach for next.
  // It runs before the page is painted, and before the dialog around the card looks for a stranded keyboard.
  useLayoutEffect(() => {
    const card = cardRef.current;
    if (focusAsk === null || card === null) {
      return;
    }
    const active = document.activeElement;
    // why: someone who moved on to another part of the page meanwhile is not pulled back here
    if (!keyboardIsStranded(active) && !card.contains(active)) {
      return;
    }
    if (!focusWithin(card, focusAsk.selector)) {
      Array.from(card.querySelectorAll<HTMLElement>("[data-sandbox-action]"))
        .find((el) => !el.hasAttribute("disabled"))
        ?.focus();
    }
  }, [focusAsk]);

  const profile = profiles.find((p) => p.id === instance.profile_id);
  const caps = sandboxCapabilitiesForInstance(instance, profiles, kinds);
  const actions = visibleSandboxActions(instance, caps);
  const providerTitle = sandboxProviderTitle(instance.provider_kind);
  const tone = sandboxStateTone(instance.state);
  const vmName = instance.provider_vm_name || instance.provider_vm_id;
  const previewUrl = instance.preview_url && safeSandboxUrl(instance.preview_url);
  const resources = formatSandboxResources(instance);
  const lastActive = formatSandboxAge(instance.last_active_at, Date.now() / 1000);
  const alwaysPublic = sandboxExposeAlwaysPublic(instance.provider_kind);
  const exposeNote = sandboxExposePortNote(instance.provider_kind);
  const snapshotNote = sandboxSnapshotNote(caps);
  const controlsNote = sandboxControlsNote(instance.provider_kind, caps);
  const resting = isRestingSandboxState(instance.state);
  const lastError = instance.last_error ? splitSandboxProviderMessage(instance.last_error) : null;

  function openPanel(next: ActionPanel) {
    setError(null);
    setNotice(null);
    setPanelErr(null);
    setPanel((cur) => (cur === next ? null : next));
  }

  /** Closes the open panel without doing anything, and hands the keyboard back to the button that opened it. */
  function closePanel() {
    if (panel === null) {
      return;
    }
    setPanel(null);
    setPanelErr(null);
    setFocusAsk({ selector: actionButtonSelector(panel) });
  }

  function handlePanelKey(e: KeyboardEvent<HTMLElement>) {
    if (e.key !== "Escape") {
      return;
    }
    // why: the key belongs to this panel alone, so the dialog or the page around the card stays as it is
    e.preventDefault();
    e.stopPropagation();
    if (busy === null) {
      closePanel();
    }
  }

  async function run(action: SandboxAction, task: () => Promise<string | null>) {
    setBusy(action);
    setError(null);
    setNotice(null);
    let done = false;
    try {
      const message = await task();
      done = true;
      if (mountedRef.current) {
        setPanel(null);
        setNotice(message);
      }
    } catch (eObj) {
      if (mountedRef.current) {
        setError(describeSandboxError(eObj, `${sandboxActionLabel(action)} failed for this VM.`));
      }
    } finally {
      if (mountedRef.current) {
        setBusy(null);
        // why: a panel whose action failed stays open for another try, so the keyboard stays on its button
        setFocusAsk({
          selector:
            done || !isPanelAction(action)
              ? actionButtonSelector(action)
              : `[data-sandbox-panel="${action}"] [data-sandbox-panel-submit]`,
        });
      }
      // why: a failed action still changes the VM (a refused destroy marks it failed), so the list is read again either way
      void onChanged();
    }
  }

  function handleDirect(action: "pause" | "resume") {
    void run(action, async () => {
      if (action === "pause") {
        await client.pauseSandboxInstance(instance.id);
        return "Paused. It wakes on the next turn.";
      }
      await client.resumeSandboxInstance(instance.id);
      return "Resumed.";
    });
  }

  function handleFork(e: FormEvent) {
    e.preventDefault();
    const problem = validateSandboxVmName(forkName);
    if (problem) {
      setPanelErr(problem);
      return;
    }
    void run("fork", async () => {
      const fork = await client.forkSandboxInstance(instance.id, forkName);
      setForkName("");
      return `Fork ${fork.provider_vm_name || fork.id} started. It is a detached copy: no agent runs in it.`;
    });
  }

  function handleSnapshot(e: FormEvent) {
    e.preventDefault();
    const problem = validateSandboxVmName(snapshotName);
    if (problem) {
      setPanelErr(problem);
      return;
    }
    void run("snapshot", async () => {
      const taken = await client.snapshotSandboxInstance(instance.id, snapshotName);
      if (mountedRef.current) {
        setSnapshot(taken);
        setSnapshotName("");
      }
      return null;
    });
  }

  function handleRestore(e: FormEvent) {
    e.preventDefault();
    const problem = validateSandboxSnapshotId(restoreId);
    if (problem) {
      setPanelErr(problem);
      return;
    }
    void run("restore", async () => {
      await client.restoreSandboxInstance(instance.id, restoreId);
      setRestoreId("");
      return "Restored. The next turn copies the shared workspace into the VM again.";
    });
  }

  function handleExpose(e: FormEvent) {
    e.preventDefault();
    const problem = validateSandboxPort(port, instance.provider_kind);
    if (problem) {
      setPanelErr(problem);
      return;
    }
    if (alwaysPublic && !exposePublic) {
      setPanelErr("Confirm that a public address is fine, or leave the port unexposed.");
      return;
    }
    void run("expose_port", async () => {
      const res = await client.exposeSandboxPort(instance.id, Number(port.trim()), exposePublic);
      // why: the port joins the list under Ports, and the VM's own preview address is left as it is
      rememberExposedPort(instance.id, res);
      return `Port ${res.port} has a ${res.public ? "public" : "private"} link now. It is listed under Ports.`;
    });
  }

  function handleDestroy() {
    void run("destroy", async () => {
      await client.destroySandboxInstance(instance.id);
      forgetExposedPorts(instance.id);
      return "Destroyed.";
    });
  }

  function actionButtons(details: boolean) {
    if (details && !actions.some((action) => action === "snapshot" || action === "restore")) return null;
    return (
      <div className="sbx-vm-actions" role="group" aria-label={`Controls for ${vmName}`}>
        {actions
          .filter((action) => (compact && (action === "snapshot" || action === "restore")) === details)
          .map((action) => {
            const gate = gateSandboxAction(action, instance, caps);
            const isBusy = busy === action;
            const label = isBusy
              ? BUSY_LABELS[action]
              : compact && action === "expose_port"
                ? "Ports"
                : sandboxActionLabel(action);
            const power = !isPanelAction(action);
            let className = `btn-pill btn-pill-subtle ${panel === action ? "sbx-action-open" : ""}`;
            if (action === "destroy") {
              // why: Destroy stays quiet on a VM that is well, and is marked only where it is the way forward
              className = `btn-pill btn-pill-subtle sbx-action-destroy ${
                instance.state === "failed" ? "btn-pill-danger-subtle" : ""
              }`;
            }
            return (
              <button
                // why: Pause and Resume are one button that changes its word, so the keyboard stays on it when the VM changes state
                key={power ? "power" : action}
                type="button"
                className={className}
                data-sandbox-action={action}
                data-sandbox-slot={power ? "power" : undefined}
                disabled={busy !== null || !gate.enabled}
                title={gate.enabled ? undefined : gate.reason}
                aria-expanded={isPanelAction(action) ? panel === action : undefined}
                onClick={() => {
                  if (isPanelAction(action)) {
                    openPanel(action);
                  } else {
                    handleDirect(action);
                  }
                }}
              >
                {label}
              </button>
            );
          })}
      </div>
    );
  }
  return (
    <article
      ref={cardRef}
      className={`sbx-vm ${primary ? "sbx-vm-primary" : ""} ${instance.detached ? "sbx-vm-detached" : ""}`}
      data-sandbox-instance={instance.id}
      data-sandbox-state={instance.state}
    >
      {compact && (
        <div className="sb-vm-label">
          <SandboxProviderIcon kind={instance.provider_kind} size={17} />
          <b title={ownerLabel}>
            {instance.detached ? vmName : ownerLabel.replace(/^(Crewmate|Captain) /, "")}
          </b>
          <span>{instance.detached ? "Detached fork" : providerTitle}</span>
          <span className="sb-state" data-tone={tone}>
            ● {sandboxStateLabel(instance.state)}
          </span>
          {!resting && previewUrl && (
            <button type="button" className="sb-link" onClick={() => openExternalUrl(previewUrl)}>
              Preview ↗
            </button>
          )}
        </div>
      )}
      <details className="sb-vm-details" open={!compact}>
        <summary aria-label={`Details for ${vmName}`}>Details</summary>
        <header className="sbx-vm-head">
          <div className="sbx-vm-title">
            <SandboxStateDot tone={tone} />
            <span className="sbx-vm-name mono" title={`${instance.id} · ${instance.provider_vm_id}`}>
              {vmName}
            </span>
            <span className={`sbx-badge sbx-badge-${tone}`}>{sandboxStateLabel(instance.state)}</span>
            <span className="sbx-kind-badge">{providerTitle}</span>
            {primary && <span className="sbx-tag sbx-tag-accent">This room</span>}
            {instance.detached && (
              <span
                className="sbx-tag sbx-tag-detached"
                title="A manual copy. No agent runs in it; inspect it, expose a port, or destroy it."
              >
                Detached fork
              </span>
            )}
          </div>
          <span className="sbx-vm-owner" title={ownerLabel}>
            {ownerLabel}
          </span>
        </header>

        <dl className="sbx-vm-meta">
          {resources && (
            <div className="sbx-vm-meta-item">
              <dt>Resources</dt>
              <dd className="mono">{resources}</dd>
            </div>
          )}
          <div className="sbx-vm-meta-item">
            <dt>Profile</dt>
            <dd>{profile ? profile.name : instance.profile_id}</dd>
          </div>
          {instance.forked_from && (
            <div className="sbx-vm-meta-item">
              <dt>Forked from</dt>
              <dd className="mono">{instance.forked_from}</dd>
            </div>
          )}
          {lastActive && (
            <div className="sbx-vm-meta-item">
              <dt>Last active</dt>
              <dd>{lastActive}</dd>
            </div>
          )}
          <div className="sbx-vm-meta-item">
            <dt>Sandbox id</dt>
            <dd className="mono">{instance.id}</dd>
          </div>
        </dl>

        {instance.preview_url && (
          <div className="sbx-vm-preview" data-sandbox-preview={resting ? "resting" : "live"}>
            <span className="sbx-vm-section-label">Preview</span>
            <SandboxAddress
              rawUrl={instance.preview_url}
              openLabel="Open preview"
              copyAriaLabel="Copy the preview address"
              resting={resting}
            />
          </div>
        )}

        {compact && actionButtons(true)}
      </details>
      {lastError && (
        <div className="m-banner m-banner-err sbx-vm-last-error" role="status">
          <span className="sbx-vm-last-error-label">Last error</span>
          <span>{lastError.lead}</span>
          {lastError.detail && (
            <details className="sbx-error-details">
              <summary>Show details</summary>
              <span className="sbx-error-detail mono">{lastError.detail}</span>
            </details>
          )}
        </div>
      )}

      {ports.length > 0 && (
        <div className="sbx-vm-ports" data-sandbox-result="exposed-port">
          <span className="sbx-vm-section-label">Ports</span>
          <ul
            className="sbx-ports"
            data-sandbox-ports={ports.length}
            aria-label={`Exposed ports of ${vmName}`}
          >
            {ports.map((exposed) => (
              <SandboxPortRow key={exposed.port} port={exposed} resting={resting} />
            ))}
          </ul>
        </div>
      )}

      {actionButtons(false)}
      {controlsNote && <span className="m-hint">{controlsNote}</span>}

      {panel === "fork" && (
        <form
          className="sbx-vm-panel"
          data-sandbox-panel="fork"
          onSubmit={handleFork}
          onKeyDown={handlePanelKey}
        >
          <label htmlFor={`sbx-fork-${instance.id}`} className="m-label">
            Name for the copy <span className="m-opt">(optional)</span>
          </label>
          <div className="sbx-vm-panel-row">
            <input
              id={`sbx-fork-${instance.id}`}
              className="m-input mono"
              value={forkName}
              onChange={(e) => {
                setForkName(e.target.value);
                setPanelErr(null);
              }}
              placeholder="experiment-1"
              autoFocus
            />
            <button
              type="submit"
              className="btn-pill btn-pill-accent"
              data-sandbox-panel-submit=""
              disabled={busy !== null}
            >
              {busy === "fork" ? BUSY_LABELS.fork : "Fork VM"}
            </button>
          </div>
          <span className="m-hint">
            A fork is a detached copy of this VM. No agent runs in it; inspect it, expose a port, or destroy
            it.
          </span>
          {panelErr && <div className="m-banner m-banner-err">{panelErr}</div>}
        </form>
      )}

      {panel === "snapshot" && (
        <form
          className="sbx-vm-panel"
          data-sandbox-panel="snapshot"
          onSubmit={handleSnapshot}
          onKeyDown={handlePanelKey}
        >
          <label htmlFor={`sbx-snap-${instance.id}`} className="m-label">
            Snapshot name <span className="m-opt">(optional)</span>
          </label>
          <div className="sbx-vm-panel-row">
            <input
              id={`sbx-snap-${instance.id}`}
              className="m-input mono"
              value={snapshotName}
              onChange={(e) => {
                setSnapshotName(e.target.value);
                setPanelErr(null);
              }}
              placeholder="before-upgrade"
              autoFocus
            />
            <button
              type="submit"
              className="btn-pill btn-pill-accent"
              data-sandbox-panel-submit=""
              disabled={busy !== null}
            >
              {busy === "snapshot" ? BUSY_LABELS.snapshot : "Save snapshot"}
            </button>
          </div>
          {snapshotNote && <span className="m-hint">{snapshotNote}</span>}
          {panelErr && <div className="m-banner m-banner-err">{panelErr}</div>}
        </form>
      )}

      {panel === "restore" && (
        <form
          className="sbx-vm-panel"
          data-sandbox-panel="restore"
          onSubmit={handleRestore}
          onKeyDown={handlePanelKey}
        >
          <label htmlFor={`sbx-restore-${instance.id}`} className="m-label">
            Snapshot id
          </label>
          <div className="sbx-vm-panel-row">
            <input
              id={`sbx-restore-${instance.id}`}
              className="m-input mono"
              value={restoreId}
              onChange={(e) => {
                setRestoreId(e.target.value);
                setPanelErr(null);
              }}
              placeholder={snapshot?.snapshot_id ?? "snap-1798495533"}
              autoFocus
            />
            <button
              type="submit"
              className="btn-pill btn-pill-accent"
              data-sandbox-panel-submit=""
              disabled={busy !== null}
            >
              {busy === "restore" ? BUSY_LABELS.restore : "Restore"}
            </button>
          </div>
          <span className="m-hint">
            Puts the VM's own state back: installed packages, home folder and provider sessions. The shared
            workspace on this machine stays the truth and is copied in again on the next turn.
          </span>
          {panelErr && <div className="m-banner m-banner-err">{panelErr}</div>}
        </form>
      )}

      {panel === "expose_port" && (
        <form
          className="sbx-vm-panel"
          data-sandbox-panel="expose_port"
          onSubmit={handleExpose}
          onKeyDown={handlePanelKey}
        >
          <label htmlFor={`sbx-port-${instance.id}`} className="m-label">
            Port inside the VM
          </label>
          <div className="sbx-vm-panel-row">
            <input
              id={`sbx-port-${instance.id}`}
              className="m-input mono sbx-port-input"
              inputMode="numeric"
              value={port}
              readOnly={fixedPort !== null}
              onChange={(e) => {
                setPort(e.target.value);
                setPanelErr(null);
              }}
              placeholder="3000"
              autoFocus
            />
            <button
              type="submit"
              className="btn-pill btn-pill-accent"
              data-sandbox-panel-submit=""
              disabled={busy !== null}
            >
              {busy === "expose_port" ? BUSY_LABELS.expose_port : "Get address"}
            </button>
          </div>
          <label className="sbx-check">
            <input
              type="checkbox"
              checked={exposePublic}
              onChange={(e) => {
                setExposePublic(e.target.checked);
                setPanelErr(null);
              }}
            />
            <span>
              {alwaysPublic
                ? "I understand the address is public"
                : "Public address: anyone who has the link can open it"}
            </span>
          </label>
          {exposeNote && <span className="m-hint">{exposeNote}</span>}
          {panelErr && <div className="m-banner m-banner-err">{panelErr}</div>}
        </form>
      )}

      {panel === "destroy" && (
        <div
          className="sbx-vm-panel sbx-vm-panel-danger"
          role="alertdialog"
          aria-label="Destroy VM"
          data-sandbox-panel="destroy"
          onKeyDown={handlePanelKey}
        >
          <p className="sbx-vm-confirm-copy">
            Destroy <strong className="mono">{vmName}</strong>?{" "}
            {instance.detached
              ? "This detached copy is removed at the provider."
              : "The VM and the agent session inside it are removed at the provider. The shared workspace on this machine is kept, and the next turn starts a fresh VM."}
          </p>
          <div className="sbx-vm-panel-row sbx-vm-panel-row-end">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              data-action="cancel-sandbox-panel"
              disabled={busy !== null}
              // why: the safe answer has the keyboard, so a stray Enter destroys nothing
              autoFocus
              onClick={closePanel}
            >
              Cancel
            </button>
            <button
              type="button"
              className="btn-pill btn-pill-danger"
              data-action="confirm-destroy-sandbox"
              data-sandbox-panel-submit=""
              disabled={busy !== null}
              onClick={handleDestroy}
            >
              {busy === "destroy" ? BUSY_LABELS.destroy : "Destroy VM"}
            </button>
          </div>
        </div>
      )}

      {snapshot && (
        <div className="sbx-vm-result" data-sandbox-result="snapshot">
          <span className="sbx-vm-section-label">Snapshot saved</span>
          <div className="sbx-address">
            <span className="sbx-address-url mono" title={snapshot.name}>
              {snapshot.snapshot_id}
            </span>
            <span className="sbx-address-actions">
              <CopyButton text={snapshot.snapshot_id} label="Copy id" />
            </span>
          </div>
          {snapshotNote && <span className="m-hint">{snapshotNote}</span>}
        </div>
      )}

      {notice && (
        <div className="m-banner m-banner-ok" role="status">
          {notice}
        </div>
      )}
      {error && <SandboxErrorBanner error={error} />}
    </article>
  );
}

/** Who runs in a VM, for the line under its name. */
export function sandboxOwnerLabel(
  instance: SandboxInstance,
  mission: Pick<Mission, "captain_name"> | null | undefined,
  workers: readonly Pick<Worker, "id" | "name">[],
  profiles: readonly SandboxProfile[],
): string {
  const captain = mission ? `Captain ${mission.captain_name}` : "Captain";
  if (instance.worker_id) {
    const worker = workers.find((w) => w.id === instance.worker_id);
    const name = worker ? worker.name : instance.worker_id;
    return instance.detached ? `Copy of ${name}'s VM` : `Crewmate ${name}`;
  }
  if (instance.detached) {
    return `Copy of ${captain}'s VM`;
  }
  const shared = profiles.find((p) => p.id === instance.profile_id)?.topology !== "isolated_per_agent";
  return shared ? `${captain} and crew` : captain;
}

/** What the top of the dialog says about where the room's agent runs. */
interface ControlsStatus {
  /** A fixed word for the state, for styling and for finding it on the page. */
  readonly key: string;
  readonly line: string;
  readonly tone: SandboxTone;
  /** One sentence under the line; empty when the line says it all. */
  readonly note: string;
}

/** What a tested profile is known for: the provider took its credential, or simply answered. */
function testedWords(profile: Pick<SandboxProfile, "kind">): string {
  if (!sandboxKindNeedsSecret(profile.kind)) {
    return "Connection tested";
  }
  return sandboxCredentialNoun(profile.kind) === "API key" ? "Key accepted" : "Token accepted";
}

/**
 * The status line of the dialog.
 *
 * A turn's own word comes first, because it moves faster than the list of VMs is read: starting, running, or a
 * VM that could not start. Then the VM, and with no VM yet, how far the profile is from starting one.
 */
function describeControlsStatus(args: {
  readonly effective: EffectiveSandboxProfile;
  readonly placement: SandboxPlacementInfo;
  readonly vm: SandboxInstance | null;
  readonly detect: SandboxDetectResponse | null | undefined;
  readonly runNote: SandboxRunNote | null | undefined;
}): ControlsStatus {
  const { effective, placement, vm, runNote } = args;
  const profile = effective.profile;
  if (placement.placement === "missing") {
    return { key: "missing", line: "Unknown profile", tone: "warn", note: "" };
  }
  if (!profile || placement.runsOnHost) {
    return {
      key: placement.placement === "local_opt_out" ? "local" : "host",
      line: "This machine",
      tone: "muted",
      note: "",
    };
  }
  const provider = sandboxProviderTitle(profile.kind);
  if (placement.placement === "disabled") {
    return { key: "disabled", line: `${provider} · Disabled`, tone: "danger", note: "" };
  }
  const run = describeSandboxRun(runNote, provider);
  if (run) {
    let key = "starting";
    if (run.failed) {
      key = "vm_start_failed";
    } else if (runNote?.stage === "running") {
      key = "running";
    }
    return { key, line: `${provider} · ${run.label}`, tone: run.tone, note: run.note };
  }
  if (vm) {
    return {
      key: `vm_${vm.state}`,
      line: `${provider} · ${sandboxStateLabel(vm.state)}`,
      tone: sandboxStateTone(vm.state),
      note: vm.state === "failed" ? "This VM failed. Destroy it, and the next turn starts a fresh one." : "",
    };
  }
  const readiness = sandboxProfileReadiness(profile, args.detect);
  if (readiness === "ready") {
    return {
      key: "ready",
      line: `${provider} · ${testedWords(profile)} · starts next turn`,
      tone: "muted",
      note: "",
    };
  }
  const text = sandboxProfileReadinessText(readiness, profile.kind);
  return {
    key: readiness,
    line: `${provider} · ${text.label}`,
    tone: text.tone,
    note: sandboxProfileReadinessNote(readiness, profile),
  };
}

interface SandboxControlsModalProps {
  readonly mission: Mission | null;
  /** The crewmate whose room is open; null in the Captain's room. */
  readonly worker: Worker | null;
  readonly project: Project | null;
  readonly workers: readonly Worker[];
  readonly profiles: readonly SandboxProfile[];
  readonly kinds: readonly SandboxKindInfo[];
  readonly instances: readonly SandboxInstance[];
  readonly client: CaptainClient;
  readonly onClose: () => void;
  readonly onInstancesChanged: () => void | Promise<void>;
  readonly onSavePolicy: (missionId: string, policy: MissionSandboxPolicy) => Promise<void>;
  readonly suspended?: boolean;
  readonly onAssignWorker: (workerId: string, profileId: string | null) => Promise<void>;
  /** Opens Settings → Sandboxes; with a request, on that profile's edit dialog with one input focused. */
  readonly onOpenSandboxSettings: (request?: SandboxSettingsRequest) => void;
  /** What the host has for each provider; it tells a profile that needs a key from one that is only untested. */
  readonly detect?: SandboxDetectResponse | null | undefined;
  /** Connected accounts, for the note about an agent whose account cannot sign in inside a VM. */
  readonly accounts?: readonly ProviderAccount[] | undefined;
  /** What the daemon says about the MicroVM side of this room's turn, live. */
  readonly runNote?: SandboxRunNote | null | undefined;
  /** Called with the profile the daemon answered "Enable profile" with, so the owner updates its list without reading it again. */
  readonly onProfileSaved?: ((profile: SandboxProfile) => void) | undefined;
  /** Opens where accounts are connected, for that provider when one is named. */
  readonly onOpenAccounts?: ((provider?: ProviderPlan) => void) | undefined;
}

const REFRESH_VMS_SELECTOR = '[data-action="refresh-sandbox-vms"]';
const ENABLE_PROFILE_SELECTOR = '[data-action="enable-sandbox-profile"]';
const PAUSE_VM_SELECTOR = '[data-action="pause-sandbox-vm"]';
const APPLY_SELECTOR = '[data-action="apply-sandbox-assignment"]';
const PICKER_ID = "sbx-controls-picker";

/** The states of a profile with no VM that are put right in the profile's own dialog. */
const PROFILE_FIX_STATES: readonly string[] = [
  "untested",
  "needs_key",
  "key_rejected",
  "unavailable",
  "unreachable",
  "check_failed",
  "vm_start_failed",
];

const ROW_ICONS = {
  pool: "M2 5 8 1.5 14 5v6L8 14.5 2 11Z M2 5l6 3.5L14 5M8 8.5v6",
  scope: "M1 14a5 5 0 0 1 10 0M6 8a3 3 0 1 0 0-6 3 3 0 0 0 0 6M11 2.5a3 3 0 0 1 0 5.5M12 9.5q3 1 3 4.5",
  cap: "M1 5l7-3.5L15 5 8 8.5ZM1 8l7 3.5L15 8M1 11l7 3.5 7-3.5",
  fallback: "M2.5 4 8 1l5.5 3v4Q13 12 8 15 3 12 2.5 8ZM5.5 7.5l2 2 3-4",
  vm: "M2 2h12v5H2ZM2 9h12v5H2ZM4 4.5h1M4 11.5h1",
  refresh: "M14 2v4h-4M14 6A6 6 0 1 0 13 11",
};

function RowIcon({ name }: { name: keyof typeof ROW_ICONS }) {
  return (
    <svg
      aria-hidden="true"
      width="16"
      height="16"
      viewBox="0 0 16 16"
      stroke="currentColor"
      fill="none"
      strokeWidth="1.3"
      strokeLinejoin="round"
      strokeLinecap="round"
    >
      <path d={ROW_ICONS[name]} />
    </svg>
  );
}

function syncEnabled(p: SandboxProfile) {
  try {
    return JSON.parse(p.extra_config_json || "{}")?.sync_cli_logins === true;
  } catch {
    return false;
  }
}

function ProfileStatus({
  profile,
  detect,
}: {
  profile: SandboxProfile;
  detect: SandboxDetectResponse | null;
}) {
  const state = sandboxProfileReadiness(profile, detect);
  const text = sandboxProfileReadinessText(state, profile.kind);
  const label = !profile.enabled
    ? "Disabled"
    : state !== "ready"
      ? text.label
      : syncEnabled(profile)
        ? "CLI sync enabled"
        : isSoloSandboxProfile(profile)
          ? "Solo mode"
          : "Ready";
  return (
    <span
      className="sb-ready"
      data-ready={state === "ready" && profile.enabled}
      title={sandboxProfileReadinessNote(state, profile)}
    >
      ● {label}
    </span>
  );
}

function Switchboard({
  policy,
  change,
  project,
  profiles,
  detect,
  custom,
  setCustom,
  connect,
  invalidLimit,
}: {
  policy: MissionSandboxPolicy;
  change: (patch: Partial<MissionSandboxPolicy>) => void;
  project: Project | null;
  profiles: readonly SandboxProfile[];
  detect: SandboxDetectResponse | null;
  custom: boolean;
  setCustom: (custom: boolean) => void;
  connect: () => void;
  invalidLimit: boolean;
}) {
  const { mode, profile_ids: ids, routing, scope, max_parallel: cap, fallback } = policy;
  const pool = profiles.filter((p) => p.kind !== "local");
  const names = ids.map((id) => pool.find((p) => p.id === id)?.name ?? id);
  const inherited = profiles.find((p) => p.id === project?.sandbox_profile_id);
  const placement =
    !project?.sandbox_profile_id || inherited?.kind === "local"
      ? "currently runs on this machine"
      : inherited
        ? inherited.name + (inherited.enabled ? "" : " (disabled)")
        : "profile missing";
  function reorder(index: number, step: number) {
    const next = [...ids];
    next.splice(index + step, 0, ...next.splice(index, 1));
    change({ profile_ids: next });
  }
  return (
    <section className="sb-board" data-sandbox-section="assign">
      <div className="sb-row">
        <strong>Use sandboxes</strong>
        <div className="sb-segments" role="group" aria-label="Use sandboxes">
          {(["off", "inherit", "on"] as const).map((value) => (
            <button
              type="button"
              key={value}
              data-mode={value}
              aria-pressed={value === mode}
              tabIndex={mode === value ? 0 : -1}
              onKeyDown={(e) => {
                const step = e.key === "ArrowLeft" ? -1 : e.key === "ArrowRight" ? 1 : 0;
                if (!step) return;
                e.preventDefault();
                const buttons = e.currentTarget.parentElement?.querySelectorAll("button");
                if (!buttons) return;
                const next =
                  buttons[
                    (Array.from(buttons).indexOf(e.currentTarget) + step + buttons.length) % buttons.length
                  ];
                next?.focus();
                next?.click();
              }}
              onClick={() => change({ mode: value })}
            >
              {value[0]!.toUpperCase() + value.slice(1)}
            </button>
          ))}
        </div>
      </div>
      {mode !== "on" ? (
        <p className="sb-description">
          {mode === "off"
            ? "This Captain and its crewmates run on this machine."
            : project
              ? `Follows ${project.name} — ${placement}`
              : "No project assigned — currently runs on this machine"}
        </p>
      ) : (
        <>
          <div className="sb-row sb-pool">
            <strong>
              <RowIcon name="pool" />
              Sandboxes
            </strong>
            <div className="sb-profiles" role="group" aria-label="Sandboxes">
              {!pool.length && (
                <div>
                  No sandbox profiles connected yet{" "}
                  <button className="sb-link" type="button" onClick={connect}>
                    Connect a sandbox ↗
                  </button>
                </div>
              )}
              {[...ids, ...pool.filter((p) => !ids.includes(p.id)).map((p) => p.id)].map((id) => {
                const p = pool.find((p) => p.id === id);
                const index = ids.indexOf(id);
                const checked = index >= 0;
                const name = p?.name ?? id;
                return (
                  <div key={id} className="sb-profile">
                    <label>
                      <input
                        type="checkbox"
                        data-profile={id}
                        checked={checked}
                        disabled={!checked && !p?.enabled}
                        onChange={() =>
                          change({ profile_ids: checked ? ids.filter((item) => item !== id) : [...ids, id] })
                        }
                      />
                      {p && <SandboxProviderIcon kind={p.kind} size={17} />}
                      <span>{name}</span>
                    </label>
                    {p ? (
                      <ProfileStatus profile={p} detect={detect} />
                    ) : (
                      <span className="sb-ready">Missing</span>
                    )}
                    {checked && ids.length >= 2 && (
                      <div className="sb-order">
                        {[-1, 1].map((step) => (
                          <button
                            type="button"
                            key={step}
                            aria-label={`Move ${name} ${step === 1 ? "down" : "up"}`}
                            disabled={index + step < 0 || index + step >= ids.length}
                            onClick={() => reorder(index, step)}
                          >
                            {step === 1 ? "↓" : "↑"}
                          </button>
                        ))}
                      </div>
                    )}
                  </div>
                );
              })}
              {ids.length >= 2 && (
                <>
                  <div className="sb-routing">
                    Routing{" "}
                    <div role="group" aria-label="Routing" className="sb-segments">
                      <button
                        type="button"
                        aria-pressed={routing === "failover_order"}
                        onClick={() => change({ routing: "failover_order" })}
                      >
                        Failover order
                      </button>
                      <button
                        type="button"
                        aria-pressed={routing === "balance_load"}
                        onClick={() => change({ routing: "balance_load" })}
                      >
                        Balance load
                      </button>
                    </div>
                  </div>
                  <small>
                    {routing === "failover_order"
                      ? `Tries ${names[0]} first, then ${names.slice(1).join(", ")} if unavailable.`
                      : `Spreads new VMs across ${new Intl.ListFormat("en").format(names)}.`}
                  </small>
                </>
              )}
            </div>
          </div>
          <label className="sb-row">
            <strong>
              <RowIcon name="scope" />
              Applies to
            </strong>
            <select
              aria-label="Applies to"
              value={scope}
              onChange={(e) => change({ scope: e.target.value as MissionSandboxPolicy["scope"] })}
            >
              <option value="crew_only">Crewmates only</option>
              <option value="captain_and_crew">Captain &amp; crewmates</option>
              <option value="captain_only">Captain only</option>
            </select>
          </label>
          <div className="sb-row">
            <strong>
              <RowIcon name="cap" />
              Parallel VMs
            </strong>
            <div className="sb-caps" role="group" aria-label="Parallel VMs">
              {[null, 2, 4, 8].map((n) => (
                <button
                  key={n ?? 0}
                  type="button"
                  aria-pressed={!custom && cap === n}
                  onClick={() => {
                    setCustom(false);
                    change({ max_parallel: n });
                  }}
                >
                  {n ?? "No limit"}
                </button>
              ))}
              <button
                type="button"
                aria-pressed={custom}
                onClick={() => {
                  setCustom(true);
                  change({ max_parallel: cap ?? 1 });
                }}
              >
                Custom
              </button>
              {custom && (
                <input
                  type="number"
                  autoFocus
                  aria-label="Custom VM limit"
                  min="1"
                  max="99"
                  aria-invalid={invalidLimit}
                  value={cap ?? ""}
                  onChange={(e) =>
                    change({ max_parallel: e.target.value === "" ? null : Number(e.target.value) })
                  }
                />
              )}
              {invalidLimit && <small role="alert">Enter a whole number from 1 to 99.</small>}
            </div>
          </div>
          <label className="sb-row">
            <strong>
              <RowIcon name="fallback" />
              If unavailable
            </strong>
            <select
              aria-label="If unavailable"
              value={fallback}
              onChange={(e) => change({ fallback: e.target.value as MissionSandboxPolicy["fallback"] })}
            >
              <option value="fail_closed">Fail closed — never run locally</option>
              <option value="queue">Wait for a VM slot</option>
              <option value="local">Fall back to this machine</option>
            </select>
          </label>
          {fallback === "local" && (
            <p className="sb-alert" role="status">
              <b>Host access allowed</b> — if VMs are full or unreachable, turns may run on this machine
            </p>
          )}
        </>
      )}
    </section>
  );
}

/**
 * Where the open room's agent runs, the VMs of its Captain, and the picker that changes the profile.
 *
 * Mount it only while it is open: the unsaved choice and the results of VM actions then start clean each time.
 */
export function SandboxControlsModal({
  mission,
  worker,
  project,
  workers,
  profiles,
  kinds,
  instances,
  client,
  onClose,
  onInstancesChanged,
  onSavePolicy,
  suspended = false,
  onAssignWorker,
  onOpenSandboxSettings,
  detect = null,
  accounts,
  runNote = null,
  onProfileSaved,
  onOpenAccounts,
}: SandboxControlsModalProps) {
  const saved = captainPolicy(mission, profiles);
  const [draft, setDraft] = useState<MissionSandboxPolicy | null>(null);
  const policy = draft ?? saved;
  const [customChoice, setCustom] = useState<boolean | null>(null);
  const custom = customChoice ?? ![null, 2, 4, 8].includes(policy.max_parallel);
  const invalidLimit =
    policy.mode === "on" &&
    custom &&
    (!policy.max_parallel || !Number.isInteger(policy.max_parallel) || policy.max_parallel > 99);
  const [expanded, setExpanded] = useState(true);
  const [confirm, setConfirm] = useState<"discard" | "apply" | null>(null);
  const outgoing = policy.mode === "on" ? policy : { ...captainPolicy(null, []), mode: policy.mode };
  const overrides = workers.filter((w) => w.sandbox_profile_id);
  const allowed =
    policy.mode !== "on" ||
    (!invalidLimit &&
      profiles.some((p) => p.enabled && p.kind !== "local" && policy.profile_ids.includes(p.id)) &&
      policy.profile_ids.every((id) => profiles.some((p) => p.id === id && p.kind !== "local")));
  const ownId = worker?.sandbox_profile_id ?? null;
  const [draftId, setDraftId] = useState<string | null>(ownId);
  const [assigning, setAssigning] = useState(false);
  const [assignErr, setAssignErr] = useState<SandboxErrorText | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [fixing, setFixing] = useState<"enable" | "pause" | null>(null);
  const [fixErr, setFixErr] = useState<SandboxErrorText | null>(null);
  /** The control that takes the keyboard once the dialog has been drawn again; a new object asks again. */
  const [focusAsk, setFocusAsk] = useState<{ readonly selector: string } | null>(null);
  const rootRef = useRef<HTMLDivElement | null>(null);
  /** The last control in here that had the keyboard. */
  const lastFocusRef = useRef<HTMLElement | null>(null);

  // why: the assignment can change under the dialog, by Apply here or by another console, and the picker follows it
  useEffect(() => {
    setDraftId(ownId);
    setAssignErr(null);
  }, [ownId]);

  // why: a destroyed VM takes its links with it, whichever console destroyed it
  useEffect(() => {
    for (const vm of instances) {
      if (vm.state === "destroyed") {
        forgetExposedPorts(vm.id);
      }
    }
  }, [instances]);

  // why: a button that was pressed is switched off while its request runs, which can leave the keyboard on
  // nothing; when the request is over it goes to the control a person would reach for next
  useLayoutEffect(() => {
    const root = rootRef.current;
    if (focusAsk !== null && root !== null && keyboardIsStranded(document.activeElement)) {
      focusWithin(root, focusAsk.selector);
    }
  }, [focusAsk]);

  // why: a control that had the keyboard can leave the dialog (a warning whose cause was fixed, the card of a
  // destroyed VM). The keyboard then goes to a control that is still here, not to the page behind the dialog.
  useLayoutEffect(() => {
    const root = rootRef.current;
    const last = lastFocusRef.current;
    if (root === null || last === null || last.isConnected) {
      return;
    }
    lastFocusRef.current = null;
    if (!keyboardIsStranded(document.activeElement)) {
      return;
    }
    // why: once the VM rests, "Pause VM" is gone, and the other way out of the same warning is the next thing to reach for
    const pausedFromWarning = last.matches(PAUSE_VM_SELECTOR);
    if (
      !(pausedFromWarning && focusWithin(root, ENABLE_PROFILE_SELECTOR)) &&
      !focusWithin(root, REFRESH_VMS_SELECTOR)
    ) {
      root.closest<HTMLElement>('[role="dialog"]')?.focus();
    }
  });

  const crewVms = useMemo(
    () => (mission ? liveSandboxInstances(instances, mission.id) : []),
    [instances, mission],
  );

  if (!mission) {
    return null;
  }

  const agentName = worker ? worker.name : mission.captain_name;
  const agentProvider: ProviderPlan = worker ? worker.provider : mission.captain_provider;
  const effective = resolveEffectiveSandboxProfile(
    worker,
    worker || !draft
      ? mission
      : {
          ...mission,
          sandbox_policy: policy,
          sandbox_profile_id: policy.mode === "on" ? (policy.profile_ids[0] ?? null) : null,
        },
    project,
    profiles,
  );
  const placement = describeSandboxPlacement(effective);
  const profile = effective.profile;
  // why: a disabled profile keeps the VM it started, so the agent's VM is looked up whether or not the profile is enabled
  const ownVm =
    profile && profile.kind !== "local"
      ? findAgentSandboxInstance(instances, profile, mission.id, worker?.id ?? null)
      : null;
  const otherVms = crewVms.filter((vm) => vm.id !== ownVm?.id);
  const inheritLabel = worker
    ? crewmateInheritLabel(mission, project, profiles)
    : captainInheritLabel(project, profiles);
  const dirty = worker
    ? draftId !== ownId
    : invalidLimit ||
      outgoing.mode !== saved.mode ||
      outgoing.scope !== saved.scope ||
      outgoing.routing !== saved.routing ||
      outgoing.max_parallel !== saved.max_parallel ||
      outgoing.fallback !== saved.fallback ||
      outgoing.profile_ids.join(",") !== saved.profile_ids.join(",");
  const existingRuns = crewVms.some(
    (vm) =>
      ["running", "starting"].includes(vm.state) &&
      (policy.mode === "off" ||
        (policy.mode === "on" && !policy.profile_ids.includes(vm.profile_id)) ||
        (policy.mode === "inherit" && project?.sandbox_profile_id !== vm.profile_id)),
  );
  const status = describeControlsStatus({ effective, placement, vm: ownVm, detect, runNote });
  const inMicroVm = placement.placement === "microvm" && profile !== null;
  const disabledProfile = placement.placement === "disabled" ? profile : null;
  const solo = inMicroVm && isSoloSandboxProfile(profile);
  // why: an agent pinned to one account signs in with that one, so the others of its provider say nothing about it
  const accountReadiness =
    inMicroVm && accounts !== undefined
      ? sandboxAccountReadiness(
          sandboxAgentAccounts(
            { provider: agentProvider, accountId: worker ? worker.account_id : mission.account_id },
            accounts,
          ),
          { needed: [agentProvider] },
        )
      : null;
  const blockedCrew =
    !worker &&
    policy.mode === "on" &&
    policy.profile_ids.length > 0 &&
    policy.scope !== "captain_only" &&
    accounts
      ? workers.filter(
          (w) =>
            !w.sandbox_profile_id &&
            sandboxAccountReadiness(
              sandboxAgentAccounts({ provider: w.provider, accountId: w.account_id }, accounts),
              { needed: [w.provider] },
            ).blocked.length > 0,
        )
      : [];
  const blockedAccount = accountReadiness?.blocked[0] ?? null;
  // why: a profile that was never tested, or failed its last test or its last start, is put right in its own dialog, one step from here
  const profileNeedsALook = inMicroVm && PROFILE_FIX_STATES.includes(status.key);

  const ownVmRests = ownVm !== null && isRestingSandboxState(ownVm.state);
  const ownVmRuns = ownVm !== null && (ownVm.state === "running" || ownVm.state === "starting");
  const canPauseOwnVm =
    ownVm !== null &&
    gateSandboxAction("pause", ownVm, sandboxCapabilitiesForInstance(ownVm, profiles, kinds)).enabled;
  let disabledCopy = placement.warning ?? "";
  if (ownVmRuns) {
    disabledCopy =
      "Profile is disabled — its VM is still running and may incur cost. This agent's turns are refused until the profile is enabled again; it is never moved to this machine on its own.";
  } else if (ownVmRests) {
    disabledCopy =
      "Profile is disabled — its VM is paused and is kept at the provider. This agent's turns are refused until the profile is enabled again; it is never moved to this machine on its own.";
  }

  async function handleAssign() {
    if (!mission) {
      return;
    }
    setAssigning(true);
    setAssignErr(null);
    try {
      if (worker) {
        await onAssignWorker(worker.id, draftId);
      } else {
        await onSavePolicy(mission.id, outgoing);
        setDraft(null);
        setCustom(null);
      }
      // why: Apply has nothing left to apply and switches off, so the keyboard moves back to the choice it applied
      setFocusAsk({ selector: worker ? `#${PICKER_ID}` : '[data-mode][aria-pressed="true"]' });
    } catch (eObj) {
      setAssignErr(describeSandboxError(eObj, "Could not change the sandbox profile."));
      setFocusAsk({ selector: APPLY_SELECTOR });
    } finally {
      setAssigning(false);
    }
  }

  async function handleRefresh() {
    setRefreshing(true);
    try {
      await onInstancesChanged();
    } finally {
      setRefreshing(false);
      setFocusAsk({ selector: REFRESH_VMS_SELECTOR });
    }
  }

  async function handleEnableProfile() {
    if (!disabledProfile || fixing) {
      return;
    }
    setFixing("enable");
    setFixErr(null);
    try {
      const saved = await client.updateSandboxProfile(disabledProfile.id, { enabled: true });
      onProfileSaved?.(saved);
    } catch (eObj) {
      setFixErr(describeSandboxError(eObj, "Could not enable the profile."));
      setFocusAsk({ selector: ENABLE_PROFILE_SELECTOR });
    } finally {
      setFixing(null);
    }
  }

  async function handlePauseOwnVm() {
    if (!ownVm || fixing) {
      return;
    }
    setFixing("pause");
    setFixErr(null);
    try {
      await client.pauseSandboxInstance(ownVm.id);
    } catch (eObj) {
      setFixErr(describeSandboxError(eObj, "Pause failed for this VM."));
      setFocusAsk({ selector: PAUSE_VM_SELECTOR });
    } finally {
      setFixing(null);
      // why: a refused pause still changes what is known about the VM, so the list is read again either way
      void onInstancesChanged();
    }
  }

  const vmsSection = (
    <section className="sbx-controls-vms" data-sandbox-section="vms">
      <div className="sbx-controls-vms-head">
        {crewVms.length ? (
          <button
            type="button"
            aria-expanded={expanded}
            className="sb-vm-toggle"
            onClick={() => setExpanded(!expanded)}
          >
            <span aria-hidden="true">{expanded ? "⌄" : "›"}</span>
            {crewVms.every((vm) => vm.state === "running") ? "Running VMs" : "VMs"}
            <span className="sb-count">{crewVms.length}</span>
          </button>
        ) : (
          <span className="sb-vm-toggle">
            <RowIcon name="vm" />
            VMs <span className="sb-count">0</span>
          </span>
        )}
        <button
          type="button"
          className="sb-refresh"
          data-action="refresh-sandbox-vms"
          aria-label="Refresh VMs"
          disabled={refreshing}
          onClick={() => void handleRefresh()}
        >
          <RowIcon name="refresh" />
        </button>
      </div>
      {!worker && existingRuns && (
        <p className="sb-description">
          Existing VMs keep running until you pause or destroy them. Provider charges may continue.
        </p>
      )}
      {crewVms.length > 0 && expanded && (
        <div className="sbx-vm-list">
          {ownVm && (
            <SandboxInstanceCard
              key={ownVm.id}
              instance={ownVm}
              compact={!worker}
              profiles={profiles}
              kinds={kinds}
              client={client}
              ownerLabel={sandboxOwnerLabel(ownVm, mission, workers, profiles)}
              primary
              onChanged={onInstancesChanged}
            />
          )}
          {otherVms.map((vm) => (
            <SandboxInstanceCard
              key={vm.id}
              instance={vm}
              compact={!worker}
              profiles={profiles}
              kinds={kinds}
              client={client}
              ownerLabel={sandboxOwnerLabel(vm, mission, workers, profiles)}
              onChanged={onInstancesChanged}
            />
          ))}
        </div>
      )}
    </section>
  );

  const assignSection = (
    <section className="sbx-controls-assign" data-sandbox-section="assign">
      <SandboxPickerField
        id={PICKER_ID}
        label={worker ? "Sandbox for this crewmate" : "Sandbox for this Captain"}
        profiles={profiles}
        value={draftId}
        inheritLabel={inheritLabel}
        disabled={assigning}
        onChange={(next) => {
          setDraftId(next);
          setAssignErr(null);
        }}
        onOpenSandboxSettings={() => onOpenSandboxSettings()}
      />
      {profiles.length > 0 && (
        <div className="sbx-controls-assign-foot">
          <span className="m-hint">
            A change applies from the next turn. A VM started under the previous profile stays listed until it
            is destroyed.
          </span>
          <span className="sbx-controls-assign-actions">
            <button
              type="button"
              className="sbx-link-btn"
              data-action="manage-sandbox-profiles"
              onClick={() => onOpenSandboxSettings()}
            >
              Manage profiles
            </button>
            <button
              type="button"
              className="btn-pill btn-pill-accent"
              data-action="apply-sandbox-assignment"
              disabled={!dirty || assigning}
              onClick={() => void handleAssign()}
            >
              {assigning ? "Applying..." : "Apply"}
            </button>
          </span>
        </div>
      )}
      {assignErr && <SandboxErrorBanner error={assignErr} />}
    </section>
  );

  const mustConfirm = (policy.mode === "on" && policy.fallback === "local") || overrides.length > 0;
  const showStatus =
    worker ||
    (policy.mode !== "off" &&
      (policy.mode !== "on" || policy.profile_ids.length > 0) &&
      (status.note || disabledProfile || placement.warning || solo || blockedAccount || runNote));
  return (
    <>
      <Modal
        open={!suspended}
        title={`Sandbox · ${agentName}`}
        {...(worker ? { subtitle: `Crewmate of Captain ${mission.captain_name}` } : {})}
        wide
        closeDisabled={assigning}
        onClose={() => (dirty ? setConfirm("discard") : onClose())}
      >
        <div
          ref={rootRef}
          className={worker ? "sbx-controls" : "sb-switch"}
          data-sandbox-controls="true"
          onFocusCapture={(e) => {
            lastFocusRef.current = e.target as HTMLElement;
          }}
        >
          {!worker && (
            <span className="sb-avatar" aria-hidden="true">
              <AvatarPortrait
                avatarId={mission.captain_avatar || "crown"}
                name={agentName}
                size={27}
                isCaptain
              />
            </span>
          )}
          <div className="sb-scroll">
            {!worker && (
              <Switchboard
                policy={policy}
                change={(patch) => {
                  setDraft({ ...policy, ...patch });
                  setAssignErr(null);
                }}
                profiles={profiles}
                detect={detect}
                project={project}
                custom={custom}
                setCustom={setCustom}
                invalidLimit={invalidLimit}
                connect={() => onOpenSandboxSettings()}
              />
            )}
            {blockedCrew.length > 0 && (
              <p className="sb-description">
                Check sandbox sign-in for {blockedCrew.map((w) => w.name).join(", ")}.{" "}
                <button
                  type="button"
                  className="sb-link"
                  onClick={() => onOpenAccounts?.(blockedCrew[0]?.provider)}
                >
                  Open accounts ↗
                </button>
              </p>
            )}
            {!worker && overrides.length > 0 && (
              <p className="sb-description">
                Individual assignments take priority for {overrides.map((w) => w.name).join(", ")}.
              </p>
            )}
            {showStatus && (
              <section className="sbx-controls-summary">
                <div
                  className="sbx-controls-status"
                  role="status"
                  data-sandbox-status={status.key}
                  data-sandbox-tone={status.tone}
                >
                  <SandboxStateDot tone={status.tone} />
                  <span className="sbx-controls-status-text">{status.line}</span>
                </div>
                {status.note && (
                  <p className="sbx-controls-status-note" data-sandbox-status-note="">
                    {status.note}
                    {profileNeedsALook && profile && (
                      <>
                        {" "}
                        <button
                          type="button"
                          className="sbx-link-btn"
                          data-action="edit-sandbox-profile"
                          onClick={() => onOpenSandboxSettings({ profileId: profile.id })}
                        >
                          Open this profile
                        </button>
                      </>
                    )}
                  </p>
                )}
                {worker && (
                  <div className="sbx-controls-where">
                    <span>{effectiveSandboxSummary(effective)}</span>
                    <span className="sbx-controls-source">{sandboxSourceLabel(effective.source)}</span>
                    {profile && placement.placement === "microvm" && (
                      <span className="sbx-controls-source">{sandboxTopologyLabel(profile.topology)}</span>
                    )}
                  </div>
                )}
                {disabledProfile ? (
                  <div
                    className="m-banner m-banner-warn sbx-controls-fix"
                    role="status"
                    data-sandbox-disabled-profile={disabledProfile.id}
                  >
                    <span>{disabledCopy}</span>
                    <span className="sbx-controls-fix-actions">
                      <button
                        type="button"
                        className="btn-pill btn-pill-subtle"
                        data-action="enable-sandbox-profile"
                        disabled={fixing !== null}
                        onClick={() => void handleEnableProfile()}
                      >
                        {fixing === "enable" ? "Enabling..." : "Enable profile"}
                      </button>
                      {canPauseOwnVm && (
                        <button
                          type="button"
                          className="btn-pill btn-pill-subtle"
                          data-action="pause-sandbox-vm"
                          disabled={fixing !== null}
                          onClick={() => void handlePauseOwnVm()}
                        >
                          {fixing === "pause" ? "Pausing..." : "Pause VM"}
                        </button>
                      )}
                    </span>
                  </div>
                ) : (
                  placement.warning && (
                    <div className="m-banner m-banner-warn" role="status">
                      {placement.warning}
                    </div>
                  )
                )}
                {fixErr && <SandboxErrorBanner error={fixErr} />}
                {solo && profile && (
                  <p className="sbx-controls-solo" role="note" data-sandbox-solo="true">
                    <span className="sbx-controls-solo-label">Crew access:</span> {SANDBOX_SOLO_MODE_TEXT}{" "}
                    <button
                      type="button"
                      className="sbx-link-btn"
                      data-action="edit-sandbox-callback"
                      onClick={() =>
                        onOpenSandboxSettings({
                          profileId: profile.id,
                          focusInputId: SANDBOX_CALLBACK_INPUT_ID,
                        })
                      }
                    >
                      Set a Callback URL
                    </button>
                  </p>
                )}
                {accountReadiness && blockedAccount && (
                  <SandboxAccountNote
                    readiness={accountReadiness}
                    title={
                      accountReadiness.state === "no_accounts"
                        ? undefined
                        : `${agentName} cannot sign in to ${blockedAccount.label} inside a MicroVM`
                    }
                    onOpenAccounts={onOpenAccounts}
                  />
                )}
              </section>
            )}
            {worker && assignSection}
            {!worker && assignErr && <SandboxErrorBanner error={assignErr} />}
            {vmsSection}
          </div>
          {!worker && (
            <footer className="sb-footer">
              <button
                type="button"
                className="sb-link"
                data-action="manage-sandbox-profiles"
                onClick={() => onOpenSandboxSettings()}
              >
                Manage profiles ↗
              </button>
              <span>Applies next turn</span>
              {(policy.mode !== "on" || profiles.some((p) => p.kind !== "local")) && (
                <button
                  type="button"
                  className="sb-apply"
                  data-action="apply-sandbox-assignment"
                  disabled={!dirty || assigning || !allowed}
                  onClick={() => (mustConfirm ? setConfirm("apply") : void handleAssign())}
                >
                  {assigning ? "Applying…" : dirty ? "Apply" : "✓ Saved"}
                </button>
              )}
            </footer>
          )}
        </div>
      </Modal>
      {confirm && (
        <Modal
          open
          title={confirm === "discard" ? "Discard sandbox changes?" : "Apply sandbox policy?"}
          onClose={() => setConfirm(null)}
        >
          {confirm === "apply" && policy.mode === "on" && policy.fallback === "local" && (
            <p className="sb-alert">
              Host access allowed — turns may run on this machine if VMs are full or unreachable.
            </p>
          )}
          {confirm === "apply" && overrides.length > 0 && (
            <p>Keep individual assignments for {overrides.map((w) => w.name).join(", ")}?</p>
          )}
          <div className="sb-confirm">
            <button
              className="btn-pill btn-pill-subtle"
              type="button"
              autoFocus
              onClick={() => setConfirm(null)}
            >
              Keep editing
            </button>
            <button
              className="btn-pill btn-pill-accent"
              type="button"
              data-action="confirm-sandbox"
              onClick={() => {
                setConfirm(null);
                if (confirm === "discard") onClose();
                else void handleAssign();
              }}
            >
              {confirm === "discard" ? "Discard" : "Apply"}
            </button>
          </div>
        </Modal>
      )}
    </>
  );
}
