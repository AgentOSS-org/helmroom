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
import { SandboxInlineText } from "./SandboxProviderIcons";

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
        setError(
          describeSandboxError(eObj, `${sandboxActionLabel(action)} failed for this VM.`),
        );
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

  return (
    <article
      ref={cardRef}
      className={`sbx-vm ${primary ? "sbx-vm-primary" : ""} ${instance.detached ? "sbx-vm-detached" : ""}`}
      data-sandbox-instance={instance.id}
      data-sandbox-state={instance.state}
    >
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

      {ports.length > 0 && (
        <div className="sbx-vm-ports" data-sandbox-result="exposed-port">
          <span className="sbx-vm-section-label">Ports</span>
          <ul className="sbx-ports" data-sandbox-ports={ports.length} aria-label={`Exposed ports of ${vmName}`}>
            {ports.map((exposed) => (
              <SandboxPortRow key={exposed.port} port={exposed} resting={resting} />
            ))}
          </ul>
        </div>
      )}

      <div className="sbx-vm-actions" role="group" aria-label={`Controls for ${vmName}`}>
        {actions.map((action) => {
          const gate = gateSandboxAction(action, instance, caps);
          const isBusy = busy === action;
          const label = isBusy ? BUSY_LABELS[action] : sandboxActionLabel(action);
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
            A fork is a detached copy of this VM. No agent runs in it; inspect it, expose a port, or
            destroy it.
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
            Puts the VM's own state back: installed packages, home folder and provider sessions. The
            shared workspace on this machine stays the truth and is copied in again on the next turn.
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
      note:
        vm.state === "failed"
          ? "This VM failed. Destroy it, and the next turn starts a fresh one."
          : "",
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
  readonly onAssignCaptain: (missionId: string, profileId: string | null) => Promise<void>;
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
  onAssignCaptain,
  onAssignWorker,
  onOpenSandboxSettings,
  detect = null,
  accounts,
  runNote = null,
  onProfileSaved,
  onOpenAccounts,
}: SandboxControlsModalProps) {
  const ownId = (worker ? worker.sandbox_profile_id : mission?.sandbox_profile_id) ?? null;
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
  const effective = resolveEffectiveSandboxProfile(worker, mission, project, profiles);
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
  const dirty = draftId !== ownId;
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
        await onAssignCaptain(mission.id, draftId);
      }
      // why: Apply has nothing left to apply and switches off, so the keyboard moves back to the choice it applied
      setFocusAsk({ selector: `#${PICKER_ID}` });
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
        <span className="sp-sec-label">
          VMs of Captain {mission.captain_name}
          <span className="sub-count-pill mono">{crewVms.length}</span>
        </span>
        <button
          type="button"
          className="btn-pill btn-pill-subtle"
          data-action="refresh-sandbox-vms"
          disabled={refreshing}
          onClick={() => void handleRefresh()}
        >
          {refreshing ? "Refreshing..." : "↻ Refresh"}
        </button>
      </div>
      {crewVms.length === 0 ? (
        <div className="sbx-empty">
          {placement.placement === "microvm"
            ? "No VM yet. One starts on the next turn."
            : "No VMs. This agent runs on this machine."}
        </div>
      ) : (
        <div className="sbx-vm-list">
          {ownVm && (
            <SandboxInstanceCard
              key={ownVm.id}
              instance={ownVm}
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
            A change applies from the next turn. A VM started under the previous profile stays
            listed until it is destroyed.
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

  return (
    <Modal
      open
      title={`Sandbox · ${agentName}`}
      subtitle={
        worker
          ? `Crewmate of Captain ${mission.captain_name}`
          : "Where this Captain's turns run, and the VMs of its crew."
      }
      wide
      onClose={onClose}
    >
      <div
        ref={rootRef}
        className="sbx-controls"
        data-sandbox-controls="true"
        onFocusCapture={(e) => {
          lastFocusRef.current = e.target as HTMLElement;
        }}
      >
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
          <div className="sbx-controls-where">
            <span>{effectiveSandboxSummary(effective)}</span>
            <span className="sbx-controls-source">{sandboxSourceLabel(effective.source)}</span>
            {profile && placement.placement === "microvm" && (
              <span className="sbx-controls-source">{sandboxTopologyLabel(profile.topology)}</span>
            )}
          </div>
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

        {/* why: a room that has VMs was opened to manage them, so they come before the choice of profile */}
        {crewVms.length > 0 ? (
          <>
            {vmsSection}
            {assignSection}
          </>
        ) : (
          <>
            {assignSection}
            {vmsSection}
          </>
        )}
      </div>
    </Modal>
  );
}
