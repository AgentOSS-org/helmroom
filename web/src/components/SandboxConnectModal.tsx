import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import { REQUEST_CANCELLED_CODE, type CaptainClient } from "../api/client";
import type {
  Mission,
  Project,
  ProviderAccount,
  ProviderPlan,
  SandboxCliLogins,
  SandboxDetectResponse,
  SandboxKind,
  SandboxKindInfo,
  SandboxProbePreviewResponse,
  SandboxProfile,
  SandboxProviderDetection,
} from "../api/types";
import {
  SANDBOX_CALLBACK_INPUT_ID,
  SANDBOX_CLI_LOGIN_SYNC_OFF,
  SANDBOX_SOLO_MODE_TEXT,
  buildUpdateSandboxProfileRequest,
  describeSandboxError,
  hasSandboxFormErrors,
  isSoloSandboxProfile,
  readSandboxCliLoginSync,
  sandboxCredentialNoun,
  sandboxFailureKind,
  sandboxProfileToForm,
  splitSandboxProviderMessage,
  writeSandboxCliLoginSync,
  type SandboxErrorText,
  type SandboxProfileFormErrors,
  type SandboxProfileFormValues,
} from "../utils/sandboxes";
import {
  SANDBOX_EXTRA_INPUT_ID,
  SANDBOX_PROVIDER_CARDS,
  buildSandboxConnectRequest,
  buildSandboxProbePreviewRequest,
  checkSandboxConnectForm,
  findSandboxDetection,
  newSandboxProviderForm,
  sandboxAccountReadiness,
  sandboxAssignTargetLabel,
  sandboxAssignTargets,
  sandboxBoxdCliMissing,
  sandboxConnectedHeadline,
  sandboxCredentialEnvVar,
  sandboxCredentialSource,
  sandboxFirstErrorInputId,
  sandboxProfileCaption,
  sandboxProviderTitle,
  sandboxStrayFormError,
  sandboxTargetProviders,
  type SandboxAssignTarget,
} from "../utils/sandboxOnboarding";
import { Modal, tabbableElements } from "./Modal";
import { SandboxAccountNote } from "./SandboxAccountNote";
import { SandboxErrorBanner } from "./SandboxControlsModal";
import { SandboxProfileFields } from "./SandboxProfileFields";
import { SandboxCheckGlyph, SandboxProviderGallery } from "./SandboxProviderGallery";
import { SandboxInlineText, SandboxProviderIcon } from "./SandboxProviderIcons";

function targetKey(target: Pick<SandboxAssignTarget, "type" | "id">): string {
  return `${target.type}:${target.id}`;
}

/** True when the keyboard is nowhere: on the page itself, or on a control that has left the page. */
function keyboardIsStranded(): boolean {
  const active = document.activeElement;
  return active === null || active === document.body || !active.isConnected;
}

/** True when no other dialog is drawn above the one `el` is in, so taking the keyboard here pulls it out of nothing. */
function inTopDialog(el: HTMLElement): boolean {
  if (el.closest("[inert]") !== null) {
    return false;
  }
  const own = el.closest('[role="dialog"]');
  const all = document.querySelectorAll('[role="dialog"]');
  const last = all[all.length - 1] ?? null;
  return own === null || last === null || last === own;
}

/** The control that takes the keyboard for `el`: `el` itself when it is one, else the first one inside it. */
function focusTarget(el: HTMLElement): HTMLElement {
  if (el.matches("input, textarea, select, button, a")) {
    return el;
  }
  return el.querySelector<HTMLElement>("button, input, select, textarea") ?? el;
}

/**
 * What to say at the credential when the provider refused it, by where that credential came from.
 *
 * null when nothing Helmroom holds was refused: boxd and a custom driver sign in on their own, so a refusal there
 * is about that sign-in unless a token was typed or stored.
 */
function credentialRefusedText(
  form: SandboxProfileFormValues,
  detection: SandboxProviderDetection | null,
  hasStoredSecret: boolean,
  kinds: readonly SandboxKindInfo[],
): string | null {
  if (form.kind === "local") {
    return null;
  }
  // why: the daemon's own sentence, shown with this one, already names the provider, in its own word for it
  const noun = sandboxCredentialNoun(form.kind) === "API key" ? "key" : "token";
  const source = sandboxCredentialSource(form, detection, hasStoredSecret);
  if (source === "typed") {
    return `This ${noun} was not accepted. Check that all of it was copied, or create a new one.`;
  }
  if (source === "stored") {
    return `The stored ${noun} was not accepted. Replace it with a new one.`;
  }
  if (form.kind === "boxd" || form.kind === "custom_cli") {
    return null;
  }
  const variable = sandboxCredentialEnvVar(form, kinds, detection);
  if ((source === "env" || source === "unknown") && variable) {
    return `The ${noun} in ${variable} was not accepted. Enter a different one, or restart the daemon with one that works.`;
  }
  return null;
}

/**
 * Adds what became of a request to what the daemon said about it.
 *
 * A refusal changed nothing, and the banner says so unless the daemon already did. An answer that never came
 * leaves that open, so the banner says to look before trying again.
 */
function withOutcome(problem: SandboxErrorText, refused: string, unknown: string): SandboxErrorText {
  if (problem.definite === false) {
    return { ...problem, hint: `${problem.hint} ${unknown}`.trim() };
  }
  if (/nothing was (saved|changed)/i.test(problem.hint)) {
    return problem;
  }
  return { ...problem, hint: `${refused} ${problem.hint}`.trim() };
}

/**
 * Tells the page something it asked to hear, and waits until the page is done with it.
 *
 * What the daemon answered is already settled by then, so trouble on the page's side is the page's own to show
 * and never turns a save that went through into one that failed.
 */
async function tellPage(tell: () => void | Promise<void>): Promise<void> {
  try {
    await tell();
  } catch {
    // why: the answer shown in this dialog stays the daemon's own
  }
}

/**
 * The room to offer after an assignment: the Captain's own, or for a project the room of its one Captain that
 * takes the project's profile. null when the assignment reaches no single room.
 */
function roomAfterAssigning(
  target: SandboxAssignTarget | null,
  missions: readonly Mission[],
): Mission | null {
  if (target === null) {
    return null;
  }
  if (target.type === "captain") {
    return missions.find((mission) => mission.id === target.id) ?? null;
  }
  // why: a project's profile reaches the Captains with none of their own, and with exactly one of those there is one room to go to
  const inheriting = missions.filter(
    (mission) =>
      mission.project_id === target.id &&
      mission.status !== "archived" &&
      !mission.sandbox_profile_id,
  );
  return inheriting.length === 1 ? (inheriting[0] ?? null) : null;
}

interface ConnectedStepProps {
  readonly profile: SandboxProfile;
  /** The provider answered before the profile was saved. */
  readonly verified: boolean;
  readonly profiles: readonly SandboxProfile[];
  readonly projects: readonly Project[];
  readonly missions: readonly Mission[];
  readonly accounts: readonly ProviderAccount[] | undefined;
  /** The local CLI logins the daemon found on this machine; null while that is not known. */
  readonly logins: SandboxCliLogins | null | undefined;
  /** Turns the profile's CLI login sync on or off, and resolves once the daemon has stored it. */
  readonly onSetLoginSync: (enabled: boolean) => Promise<void>;
  readonly onAssignProject: (projectId: string, profileId: string | null) => Promise<void>;
  readonly onAssignCaptain: (missionId: string, profileId: string | null) => Promise<void>;
  readonly onOpenAccounts: ((provider?: ProviderPlan) => void) | undefined;
  readonly onSelectMission: ((missionId: string) => void) | undefined;
  readonly onEditProfile: ((profile: SandboxProfile, focusInputId?: string) => void) | undefined;
  readonly onDone: () => void;
}

/**
 * What follows a saved profile: what the provider said, and the one thing left to do, which is to use it.
 *
 * Choosing a project or Captain turns the main button into "Use for <name>", so a choice is never dropped by
 * closing the step: the button that closes says "Not now" and what that means for as long as a choice is open.
 */
function SandboxConnectedStep({
  profile,
  verified,
  profiles,
  projects,
  missions,
  accounts,
  logins,
  onSetLoginSync,
  onAssignProject,
  onAssignCaptain,
  onOpenAccounts,
  onSelectMission,
  onEditProfile,
  onDone,
}: ConnectedStepProps) {
  const isLocal = profile.kind === "local";
  const targets = useMemo(
    () =>
      sandboxAssignTargets(projects, missions).filter(
        // why: a profile for this machine on a project would only say what a project without a profile already does
        (target) => !isLocal || target.type === "captain",
      ),
    [projects, missions, isLocal],
  );
  const [chosenKey, setChosenKey] = useState(() => {
    // why: with one place to use the profile there is nothing to choose between, so it is already picked
    const only = targets.length === 1 ? targets[0] : undefined;
    return only && only.currentProfileId !== profile.id ? targetKey(only) : "";
  });
  const [assigning, setAssigning] = useState(false);
  const [assignedKeys, setAssignedKeys] = useState<readonly string[]>([]);
  const [assignErr, setAssignErr] = useState<SandboxErrorText | null>(null);
  const [syncBusy, setSyncBusy] = useState(false);
  const [syncErr, setSyncErr] = useState("");
  const rootRef = useRef<HTMLDivElement | null>(null);
  /** Where the keyboard goes after the next draw: the step just opened, an assignment just went through, or CLI login sync was just switched. */
  const focusNextRef = useRef<"start" | "assigned" | "login-sync" | null>("start");

  const isAssigned = (target: SandboxAssignTarget) =>
    assignedKeys.includes(targetKey(target)) || target.currentProfileId === profile.id;
  const assigned = targets.filter(isAssigned);
  const chosen =
    targets.find((target) => targetKey(target) === chosenKey && !isAssigned(target)) ?? null;
  const projectTargets = targets.filter((target) => target.type === "project");
  const captainTargets = targets.filter((target) => target.type === "captain");

  // The room to go to next follows the assignment made last.
  const lastKey = assignedKeys[assignedKeys.length - 1];
  const lastAssigned = targets.find((target) => targetKey(target) === lastKey) ?? null;
  const roomMission = onSelectMission ? roomAfterAssigning(lastAssigned, missions) : null;
  const roomName = roomMission ? roomMission.captain_name || roomMission.title : "";

  // why: an account is judged for the agents that will run in the VM, so one that works never speaks for a provider that does not
  const judged = chosen ? [chosen] : assigned;
  const needed = [...new Set(judged.flatMap((target) => sandboxTargetProviders(target, missions)))];
  const loginSync = readSandboxCliLoginSync(profile.extra_config_json);
  // why: while the accounts have not been read, nothing is known about them, and "none connected" would be a guess
  const readiness = accounts
    ? sandboxAccountReadiness(accounts, { needed, sync: loginSync, logins })
    : null;

  async function switchLoginSync(enabled: boolean) {
    if (syncBusy) {
      return;
    }
    setSyncBusy(true);
    setSyncErr("");
    try {
      await onSetLoginSync(enabled);
      focusNextRef.current = "login-sync";
    } catch (eObj) {
      const problem = describeSandboxError(
        eObj,
        enabled ? "Could not turn CLI login sync on." : "Could not turn CLI login sync off.",
      );
      setSyncErr(`${problem.message} ${problem.hint}`.trim());
    } finally {
      setSyncBusy(false);
    }
  }

  // why: the keyboard follows what just happened, and it never stays on a control that has left the step
  useEffect(() => {
    const root = rootRef.current;
    if (root === null) {
      return;
    }
    const wanted = focusNextRef.current;
    focusNextRef.current = null;
    if (!inTopDialog(root) || (wanted === null && !keyboardIsStranded())) {
      return;
    }
    const action = (name: string) => root.querySelector<HTMLElement>(`[data-action="${name}"]`);
    if (wanted === "login-sync") {
      // why: the button that was pressed gave way to its opposite, and the frame of the dialog holds the keyboard for a control that went away; a keyboard that has moved on by itself stays where it is
      if (keyboardIsStranded() || document.activeElement === root.closest('[role="dialog"]')) {
        (
          action("disable-sandbox-login-sync") ??
          action("enable-sandbox-login-sync") ??
          action("sandbox-connect-done")
        )?.focus({ preventScroll: true });
      }
      return;
    }
    const target =
      wanted === "assigned"
        ? (action("open-sandbox-room") ?? action("sandbox-connect-done"))
        : (action("assign-sandbox-profile") ??
          root.querySelector<HTMLElement>("#sbx-assign-target") ??
          action("sandbox-connect-done"));
    target?.focus({ preventScroll: true });
  });

  async function assign() {
    if (!chosen || assigning) {
      return;
    }
    setAssigning(true);
    setAssignErr(null);
    try {
      if (chosen.type === "project") {
        await onAssignProject(chosen.id, profile.id);
      } else {
        await onAssignCaptain(chosen.id, profile.id);
      }
      const key = targetKey(chosen);
      setAssignedKeys((cur) => [...cur.filter((k) => k !== key), key]);
      setChosenKey("");
      focusNextRef.current = "assigned";
    } catch (eObj) {
      setAssignErr(describeSandboxError(eObj, "Could not assign the profile."));
    } finally {
      setAssigning(false);
    }
  }

  const { headline, detail } = sandboxConnectedHeadline(profile, verified);

  function option(target: SandboxAssignTarget) {
    return (
      <option key={targetKey(target)} value={targetKey(target)} disabled={isAssigned(target)}>
        {sandboxAssignTargetLabel(target, profile.id, profiles)}
      </option>
    );
  }

  let placeholder = isLocal ? "Choose a Captain…" : "Choose a project or Captain…";
  if (assigned.length > 0) {
    placeholder = isLocal ? "Choose another Captain…" : "Choose another project or Captain…";
  }

  // The button that closes says what closing means for as long as something is still open.
  const pending = chosen !== null || (targets.length > 0 && assigned.length === 0);
  let closeNote = "";
  if (assigning && chosen) {
    closeNote = `Assigning to ${chosen.label}…`;
  } else if (chosen && assigned.length > 0) {
    closeNote = `${chosen.label} is not assigned yet.`;
  } else if (pending) {
    closeNote = isLocal
      ? "Nothing changes until it is assigned to a Captain."
      : "Agents keep running on this machine until assigned.";
  }
  const donePrimary = !pending && roomMission === null;

  return (
    <div
      ref={rootRef}
      className="sbx-connected"
      data-sandbox-connected={verified ? "verified" : "saved"}
    >
      <div
        className={`sbx-connected-hero ${verified ? "" : "sbx-connected-hero-plain"}`}
        role="status"
      >
        <span className="sbx-connected-mark">
          {verified ? (
            <SandboxCheckGlyph size={15} />
          ) : (
            <SandboxProviderIcon kind={profile.kind} size={16} />
          )}
        </span>
        <div className="sbx-connected-copy">
          <span className="sbx-connected-title">{headline}</span>
          <span className="sbx-connected-detail">
            <SandboxInlineText text={detail} />
          </span>
        </div>
      </div>

      <div className="sbx-assign">
        {targets.length === 0 ? (
          <>
            <span className="m-label">Use it for</span>
            <span className="m-hint">
              {isLocal
                ? "There is no Captain yet. Assign this profile later from a Captain's room."
                : "There is no project or Captain yet. Assign this profile later from a project in Settings or from a Captain's room."}
            </span>
          </>
        ) : (
          <>
            <label htmlFor="sbx-assign-target" className="m-label">
              Use it for
            </label>
            <select
              id="sbx-assign-target"
              className="m-select"
              value={chosen ? chosenKey : ""}
              disabled={assigning}
              aria-describedby="sbx-assign-hint"
              onChange={(e) => {
                setChosenKey(e.target.value);
                setAssignErr(null);
              }}
            >
              <option value="">{placeholder}</option>
              {projectTargets.length > 0 && (
                <optgroup label="Projects">{projectTargets.map(option)}</optgroup>
              )}
              {captainTargets.length > 0 && (
                <optgroup label="Captains">{captainTargets.map(option)}</optgroup>
              )}
            </select>
            {assigned.length > 0 && (
              <div className="sbx-assigned" role="status" data-sandbox-assigned={assigned.length}>
                <SandboxCheckGlyph />
                <span>
                  Assigned to{" "}
                  {assigned
                    .map(
                      (target) =>
                        `${target.type === "project" ? "project" : "Captain"} ${target.label}`,
                    )
                    .join(", ")}
                </span>
              </div>
            )}
            <span id="sbx-assign-hint" className="m-hint">
              {isLocal
                ? "It takes effect on the Captain's next turn."
                : "A project's profile applies to each of its Captains that has none of its own. It takes effect on an agent's next turn."}
            </span>
          </>
        )}
        {assignErr && <SandboxErrorBanner error={assignErr} />}
      </div>

      {/* why: what stands in the way is said as on every other surface; here the accounts that work are named too, so a fix made from this step is seen to have worked */}
      {!isLocal && readiness && (
        <SandboxAccountNote
          readiness={readiness}
          showReady
          onOpenAccounts={onOpenAccounts}
          loginSync={{
            profileName: profile.name,
            enabled: loginSync.enabled,
            busy: syncBusy,
            error: syncErr,
            onEnable: () => void switchLoginSync(true),
            onDisable: () => void switchLoginSync(false),
          }}
        />
      )}

      {isSoloSandboxProfile(profile) && (
        <div className="sbx-solo" role="note" data-sandbox-solo>
          <span className="sbx-solo-tag">Crew access</span>
          <span className="sbx-solo-text">{SANDBOX_SOLO_MODE_TEXT}</span>
          {onEditProfile ? (
            <button
              type="button"
              className="sbx-link-btn"
              data-action="edit-sandbox-callback"
              onClick={() => onEditProfile(profile, SANDBOX_CALLBACK_INPUT_ID)}
            >
              Set a Callback URL
            </button>
          ) : (
            <span className="m-hint">
              Set it on the profile: Edit, then More options, then Connection.
            </span>
          )}
        </div>
      )}

      <div className="modal-actions sbx-connected-actions">
        <span className="sbx-connected-note" id="sbx-connected-note" role="status">
          {closeNote}
        </span>
        <button
          type="button"
          className={`btn-pill ${donePrimary ? "btn-pill-accent" : "btn-pill-ghost"}`}
          data-action="sandbox-connect-done"
          aria-describedby={closeNote ? "sbx-connected-note" : undefined}
          disabled={assigning}
          onClick={onDone}
        >
          {pending ? "Not now" : "Done"}
        </button>
        {roomMission && (
          <button
            type="button"
            className={`btn-pill ${chosen ? "" : "btn-pill-accent"}`}
            data-action="open-sandbox-room"
            disabled={assigning}
            onClick={() => onSelectMission?.(roomMission.id)}
          >
            Open {roomName}&apos;s room
          </button>
        )}
        {chosen && (
          <button
            type="button"
            className="btn-pill btn-pill-accent"
            data-action="assign-sandbox-profile"
            // why: a button that is switched off loses the keyboard, so while the request runs it only says it is busy
            aria-disabled={assigning || undefined}
            onClick={() => void assign()}
          >
            Use for {chosen.label}
          </button>
        )}
      </div>
    </div>
  );
}

export interface SandboxConnectModalProps {
  /** The profile being changed; null sets up a new one. */
  readonly editing: SandboxProfile | null;
  /** The provider already picked on the page; null starts at the chooser. */
  readonly initialKind: SandboxKind | null;
  readonly kinds: readonly SandboxKindInfo[];
  readonly profiles: readonly SandboxProfile[];
  /** What the host already has for each provider; null while that is not known. */
  readonly detect: SandboxDetectResponse | null;
  readonly client: CaptainClient;
  readonly projects: readonly Project[];
  readonly missions: readonly Mission[];
  /** The connected accounts, read for how each signs in; undefined while they are not known, and then nothing is said about them. */
  readonly accounts: readonly ProviderAccount[] | undefined;
  readonly onClose: () => void;
  /**
   * Called once with the profile the daemon answered a create or an update with. The owner puts it in its list;
   * nothing is read again. An edit that changed nothing calls nothing and just closes.
   */
  readonly onSaved: (profile: SandboxProfile) => void | Promise<void>;
  /**
   * Called when a create or an update gave no clear answer, as after a request that gave up waiting, so the owner
   * reads its list again. A definite refusal calls nothing.
   */
  readonly onUncertain?: (() => void | Promise<void>) | undefined;
  readonly onAssignProject: (projectId: string, profileId: string | null) => Promise<void>;
  readonly onAssignCaptain: (missionId: string, profileId: string | null) => Promise<void>;
  /**
   * Opens where accounts are connected, for that provider when one is named. The dialog stays open underneath,
   * and shows the new state when `accounts` changes.
   */
  readonly onOpenAccounts?: ((provider?: ProviderPlan) => void) | undefined;
  /** Opens a Captain's room. The owner closes this dialog and whatever is around it. */
  readonly onSelectMission?: ((missionId: string) => void) | undefined;
  /** Reads what the host has again. It resolves once `detect` holds the new reading. Without it nothing offers to look again. */
  readonly onRecheckDetect?: (() => Promise<void>) | undefined;
  /** For an edit: the `id` of the input to open on. Whatever hides it is opened first. */
  readonly focusInputId?: string | undefined;
  /** Switches to editing a profile with one of its inputs focused; the owner draws the dialog again as that edit. */
  readonly onEditProfile?: ((profile: SandboxProfile, focusInputId?: string) => void) | undefined;
}

type Step = "choose" | "connect" | "connected";
type Busy = "test" | "save" | "preview";

/**
 * The dialog that sets up a sandbox profile, and the one that changes it.
 *
 * A new profile goes through three steps: choose a provider, connect it, and put it to use. It is mounted only
 * while it is open, so the form starts fresh each time and a typed credential is dropped from memory when it
 * closes. A live refresh of the list never wipes what is being typed, because the form is read from the profile
 * once.
 *
 * While a profile is being tested or saved the form is frozen and the dialog stays open, so nothing typed in the
 * meantime can be lost. A test of unsaved changes is the opposite: it stays out of the way, and any edit drops it
 * together with its answer, so an answer on screen always belongs to the settings on screen.
 */
export function SandboxConnectModal({
  editing,
  initialKind,
  kinds,
  profiles,
  detect,
  client,
  projects,
  missions,
  accounts,
  onClose,
  onSaved,
  onUncertain,
  onAssignProject,
  onAssignCaptain,
  onOpenAccounts,
  onSelectMission,
  onRecheckDetect,
  focusInputId,
  onEditProfile,
}: SandboxConnectModalProps) {
  const [step, setStep] = useState<Step>(editing || initialKind ? "connect" : "choose");
  const [form, setForm] = useState<SandboxProfileFormValues | null>(() => {
    if (editing) {
      return sandboxProfileToForm(editing);
    }
    return initialKind
      ? newSandboxProviderForm(initialKind, findSandboxDetection(detect, initialKind))
      : null;
  });
  // why: a tested connection needs a credential a saved one does not, so the mistakes shown follow the button that was pressed
  const [checked, setChecked] = useState<"save" | "test" | null>(null);
  const [busy, setBusy] = useState<Busy | null>(null);
  const [saveErr, setSaveErr] = useState<SandboxErrorText | null>(null);
  const [preview, setPreview] = useState<SandboxProbePreviewResponse | null>(null);
  const [moreOpen, setMoreOpen] = useState(false);
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [focusRequest, setFocusRequest] = useState<{ readonly inputId: string } | null>(null);
  const [created, setCreated] = useState<{
    readonly profile: SandboxProfile;
    readonly verified: boolean;
  } | null>(null);
  // why: the form was filled from the profile once, so a save is compared with that same reading of it
  const [opened] = useState(editing);
  const stepRef = useRef<HTMLDivElement | null>(null);
  /** Counts the tests of unsaved changes. An answer is shown only while its own number is still the newest. */
  const previewSeqRef = useRef(0);
  const previewAbortRef = useRef<AbortController | null>(null);
  const focusStepRef = useRef<() => void>(() => undefined);

  const hasStoredSecret = Boolean(editing?.has_secret);
  const detection = form ? findSandboxDetection(detect, form.kind) : null;
  const cliMissing = form ? sandboxBoxdCliMissing(form, detection) : false;

  function check(current: SandboxProfileFormValues, testing: boolean) {
    return checkSandboxConnectForm(current, {
      kinds,
      profiles,
      detection,
      hasStoredSecret,
      editing: editing !== null,
      testing,
    });
  }

  const errors: SandboxProfileFormErrors =
    form && checked ? check(form, checked === "test").errors : {};

  // why: a refused credential is the provider's answer and not a mistake in the form, so it marks the field without asking to "fix the marked fields"
  const refused =
    saveErr?.failure === "credential" ||
    (preview !== null && !preview.ok && sandboxFailureKind(preview.detail) === "credential");
  const refusedText =
    form && refused ? credentialRefusedText(form, detection, hasStoredSecret, kinds) : null;
  const fieldErrors: SandboxProfileFormErrors =
    refusedText !== null && !errors.secretValue ? { ...errors, secretValue: refusedText } : errors;

  /** Drops the test of unsaved changes that is on its way, so its answer is never shown. */
  function cancelPreview() {
    previewSeqRef.current += 1;
    previewAbortRef.current?.abort();
    previewAbortRef.current = null;
    setBusy((cur) => (cur === "preview" ? null : cur));
  }

  // why: a test that outlives the dialog has nobody left to answer
  useEffect(
    () => () => {
      previewSeqRef.current += 1;
      previewAbortRef.current?.abort();
    },
    [],
  );

  function patch(next: Partial<SandboxProfileFormValues>) {
    setForm((cur) => (cur ? { ...cur, ...next } : cur));
    setSaveErr(null);
    // why: an answer belongs to the settings it was asked about, so it goes as soon as they change
    setPreview(null);
    cancelPreview();
  }

  function reveal(inputId: string) {
    if (!document.getElementById(inputId)) {
      // why: an input that is not on the page sits under More options, which opens before the focus moves there
      setMoreOpen(true);
      if (inputId === SANDBOX_EXTRA_INPUT_ID) {
        setAdvancedOpen(true);
      }
    }
    setFocusRequest({ inputId });
  }

  function refuse(problems: SandboxProfileFormErrors, mode: "save" | "test") {
    setChecked(mode);
    const inputId = form ? sandboxFirstErrorInputId(problems, form.kind) : null;
    if (inputId) {
      reveal(inputId);
    }
  }

  // why: a control that writes a driver setting cannot while the settings are not valid JSON, so that text is shown with its mistake
  function showBrokenExtra() {
    setChecked((cur) => cur ?? "save");
    reveal(SANDBOX_EXTRA_INPUT_ID);
  }

  /** Moves to the credential the provider refused. Where there is no box to type in, the keyboard stays put. */
  function revealRefusedCredential(current: SandboxProfileFormValues) {
    if (credentialRefusedText(current, detection, hasStoredSecret, kinds) === null) {
      return;
    }
    if (current.kind === "boxd") {
      // why: the boxd token sits under More options
      setMoreOpen(true);
    }
    setFocusRequest({ inputId: "sbx-secret" });
  }

  function chooseKind(kind: SandboxKind) {
    setForm((cur) =>
      cur && cur.kind === kind
        ? cur
        : newSandboxProviderForm(kind, findSandboxDetection(detect, kind)),
    );
    setChecked(null);
    setSaveErr(null);
    setPreview(null);
    setMoreOpen(false);
    setAdvancedOpen(false);
    setStep("connect");
  }

  async function connect(verify: boolean) {
    if (!form || busy) {
      return;
    }
    const testing = verify && form.kind !== "local";
    // why: a test would run a program this machine does not have, and the form already says so
    if (testing && cliMissing) {
      return;
    }
    const result = check(form, testing);
    if (!result.ok) {
      refuse(result.errors, testing ? "test" : "save");
      return;
    }
    // why: the mistakes on screen follow the button pressed last, so one from an earlier test does not outlive a save that needs no credential
    setChecked(testing ? "test" : "save");
    setBusy(testing ? "test" : "save");
    setSaveErr(null);
    try {
      const profile = await client.createSandboxProfile(
        buildSandboxConnectRequest(form, { kinds, profiles, verify }),
      );
      // why: a daemon from before this check saves the profile without reaching the provider, and only the reply tells the two apart
      setCreated({ profile, verified: testing && profile.last_probe_ok === true });
      // why: the profile is saved, so the credential that was typed has no further use in this dialog
      setForm((cur) => (cur ? { ...cur, secretValue: "" } : cur));
      setStep("connected");
      void tellPage(() => onSaved(profile));
    } catch (eObj) {
      const problem = describeSandboxError(
        eObj,
        testing ? "Could not reach the provider." : "Could not save the sandbox profile.",
      );
      setSaveErr(
        withOutcome(
          problem,
          "Nothing was saved.",
          "The profile may have been saved all the same, so look at the list before trying again.",
        ),
      );
      if (problem.conflict) {
        // why: a new profile collides with another only by its name, and that box is under More options
        reveal("sbx-name");
      } else if (problem.failure === "credential") {
        revealRefusedCredential(form);
      }
      if (problem.definite === false) {
        // why: a request that gave up waiting may still have saved the profile, so the list is read again before the next try picks a name
        void tellPage(() => onUncertain?.());
      }
    } finally {
      setBusy(null);
    }
  }

  async function saveChanges() {
    if (!form || !editing || busy === "test" || busy === "save") {
      return;
    }
    const result = check(form, false);
    if (!result.ok) {
      refuse(result.errors, "save");
      return;
    }
    // why: saving is the newer wish, so a test still on its way is dropped instead of holding the save back
    cancelPreview();
    setPreview(null);
    setChecked("save");
    setBusy("save");
    setSaveErr(null);
    try {
      // why: only what was changed here is sent, so a change made elsewhere while the dialog was open is not undone; the credential is the exception, because the form shows the one stored now
      const body = buildUpdateSandboxProfileRequest(
        form,
        { ...(opened ?? editing), has_secret: editing.has_secret },
        kinds,
      );
      if (Object.keys(body).length > 0) {
        const saved = await client.updateSandboxProfile(editing.id, body);
        // why: the dialog closes on a page that already shows the change
        await tellPage(() => onSaved(saved));
      }
      onClose();
    } catch (eObj) {
      const problem = describeSandboxError(eObj, "Could not save the sandbox profile.");
      setSaveErr(
        withOutcome(
          problem,
          "Nothing was changed.",
          "The changes may have been saved all the same, so look at the profile before trying again.",
        ),
      );
      if (problem.definite === false) {
        // why: a request that gave up waiting may still have changed the profile, so the list is read again
        void tellPage(() => onUncertain?.());
      }
    } finally {
      setBusy(null);
    }
  }

  async function testConnection() {
    if (!form || !editing || busy || cliMissing) {
      return;
    }
    const result = check(form, true);
    if (!result.ok) {
      refuse(result.errors, "test");
      return;
    }
    cancelPreview();
    const seq = previewSeqRef.current;
    const controller = new AbortController();
    previewAbortRef.current = controller;
    setChecked("test");
    setBusy("preview");
    setSaveErr(null);
    setPreview(null);
    try {
      const answer = await client.probeSandboxPreview(
        buildSandboxProbePreviewRequest(form, editing, kinds),
        controller.signal,
      );
      if (previewSeqRef.current !== seq) {
        return;
      }
      setPreview(answer);
      if (!answer.ok && sandboxFailureKind(answer.detail) === "credential") {
        revealRefusedCredential(form);
      }
    } catch (eObj) {
      // why: an answer to settings that have changed since, or to a test that was dropped, says nothing about what is on screen
      const cancelled =
        typeof eObj === "object" &&
        eObj !== null &&
        (eObj as { readonly code?: unknown }).code === REQUEST_CANCELLED_CODE;
      if (previewSeqRef.current !== seq || cancelled) {
        return;
      }
      const problem = describeSandboxError(eObj, "Could not test the connection.");
      // why: a test stores nothing, whatever became of the request, so there is nothing to look up before trying again
      setSaveErr({ ...problem, hint: `Nothing was changed. ${problem.hint}`.trim() });
    } finally {
      if (previewSeqRef.current === seq) {
        previewAbortRef.current = null;
        setBusy(null);
      }
    }
  }

  /** Stores the CLI login sync of the profile that was just saved. A refusal is the caller's to show. */
  async function setCreatedLoginSync(enabled: boolean) {
    if (!created) {
      return;
    }
    // why: the list holds what the daemon said last about the profile, so a setting changed elsewhere since it was saved here is not written over
    const current = profiles.find((p) => p.id === created.profile.id) ?? created.profile;
    const next = writeSandboxCliLoginSync(
      current.extra_config_json,
      enabled
        ? { enabled: true, providers: readSandboxCliLoginSync(current.extra_config_json).providers }
        : SANDBOX_CLI_LOGIN_SYNC_OFF,
    );
    if (next === current.extra_config_json) {
      setCreated((cur) => (cur ? { ...cur, profile: current } : cur));
      return;
    }
    const saved = await client.updateSandboxProfile(current.id, { extra_config_json: next });
    setCreated((cur) => (cur ? { ...cur, profile: saved } : cur));
    void tellPage(() => onSaved(saved));
  }

  function handleSubmit(e: FormEvent) {
    e.preventDefault();
    if (editing) {
      void saveChanges();
    } else {
      void connect(true);
    }
  }

  // Where the keyboard starts on each step: the first provider, the button that connects when nothing is left to
  // fill in, else the first input that needs something. The step after a save decides for itself.
  useEffect(() => {
    focusStepRef.current = () => {
      const root = stepRef.current;
      if (root === null) {
        return;
      }
      if (step === "choose") {
        root.querySelector<HTMLElement>("[data-sandbox-provider]")?.focus({ preventScroll: true });
        return;
      }
      if (step !== "connect" || !form) {
        return;
      }
      if (editing) {
        if (focusInputId) {
          reveal(focusInputId);
        }
        return;
      }
      const primary = root.querySelector<HTMLElement>('[data-action="save-sandbox-profile"]');
      const result = check(form, form.kind !== "local");
      // why: with nothing left to fill in, Enter connects straight away
      if (result.ok && primary !== null && !primary.hasAttribute("disabled")) {
        primary.focus({ preventScroll: true });
        return;
      }
      const inputId = sandboxFirstErrorInputId(result.errors, form.kind);
      const input = inputId ? document.getElementById(inputId) : null;
      const target = input ? focusTarget(input) : (tabbableElements(root)[0] ?? root);
      target.focus({ preventScroll: true });
    };
  });

  useEffect(() => {
    focusStepRef.current();
  }, [step]);

  // why: the form can be taller than the dialog, so a refused save moves to the first mistake instead of leaving it off screen
  useEffect(() => {
    if (!focusRequest) {
      return;
    }
    const input = document.getElementById(focusRequest.inputId);
    if (!input) {
      return;
    }
    input.focus({ preventScroll: true });
    // why: the buttons stay pinned over the bottom of the form, so the mistake goes to the middle, clear of them
    input.scrollIntoView({ block: "center" });
  }, [focusRequest]);

  // why: once the missing program is found its notice goes, and the button that looked again goes with it; the test it was holding back is the next thing to press
  const wasCliMissingRef = useRef(cliMissing);
  useEffect(() => {
    const was = wasCliMissingRef.current;
    wasCliMissingRef.current = cliMissing;
    const root = stepRef.current;
    if (!was || cliMissing || root === null || step !== "connect") {
      return;
    }
    // why: while "Check again" was switched off, the frame of the dialog held the keyboard for it
    const active = document.activeElement;
    const parked = active === root || active === root.closest('[role="dialog"]');
    if (keyboardIsStranded() || parked) {
      root
        .querySelector<HTMLElement>(
          editing ? '[data-action="test-sandbox-connection"]' : '[data-action="save-sandbox-profile"]',
        )
        ?.focus({ preventScroll: true });
    }
  }, [cliMissing, step, editing]);

  const isLocal = form?.kind === "local";
  const providerTitle = form ? sandboxProviderTitle(form.kind) : "";

  let title = "Choose a provider";
  let subtitle = "Where should your agents' MicroVMs run?";
  if (step === "connected" && created) {
    const made = created.profile;
    if (made.kind === "local") {
      title = "Keep a Captain on this machine";
    } else if (made.kind === "custom_cli") {
      title = "Use your CLI driver";
    } else {
      title = `Use ${sandboxProviderTitle(made.kind)}`;
    }
    subtitle = `Saved as ${made.name}`;
  } else if (editing) {
    title = "Edit sandbox profile";
    subtitle = sandboxProfileCaption(editing);
  } else if (step === "connect" && form) {
    const card = SANDBOX_PROVIDER_CARDS.find((c) => c.kind === form.kind);
    if (form.kind === "local") {
      title = "Run agents on this machine";
    } else if (form.kind === "custom_cli") {
      title = "Connect a custom CLI driver";
    } else {
      title = `Connect ${providerTitle}`;
    }
    subtitle = (card?.tagline ?? "").replaceAll("`", "");
  }

  const strayError = form ? sandboxStrayFormError(errors, form.kind, editing !== null) : null;
  const showMistakes = checked !== null && hasSandboxFormErrors(errors);
  // why: nothing typed while a profile is tested or saved would be part of that request, so nothing can be typed
  const frozen = busy === "test" || busy === "save";

  let status = "";
  if (busy === "test" || busy === "preview") {
    status =
      form?.kind === "custom_cli"
        ? "Testing the connection through your driver…"
        : `Testing connection to ${providerTitle}…`;
  } else if (busy === "save") {
    status = "Saving…";
  }

  let failedPreview: SandboxErrorText | null = null;
  if (preview !== null && !preview.ok) {
    const { lead, detail } = splitSandboxProviderMessage(preview.detail);
    failedPreview = {
      message: lead || "The provider did not answer.",
      hint: "Nothing was changed. Check the settings above, then test again.",
      conflict: false,
      ...(detail.length > 0 ? { detail } : {}),
    };
  }

  return (
    <Modal
      open
      title={title}
      subtitle={subtitle}
      wide
      closeDisabled={frozen}
      scrollKey={step}
      onClose={onClose}
    >
      <div ref={stepRef} className="sbx-dialog" tabIndex={-1}>
        {step === "choose" && (
          <div data-sandbox-step="choose">
            <SandboxProviderGallery kinds={kinds} detect={detect} onChoose={chooseKind} />
          </div>
        )}

        {step === "connect" && form && (
          <form
            className="modal-form sbx-form sbx-connect"
            data-sandbox-step="connect"
            data-sandbox-profile-form={editing ? "edit" : "create"}
            data-sandbox-kind={form.kind}
            onSubmit={handleSubmit}
            noValidate
          >
            {/* why: only the fields are busy; the status line below must stay outside, or a screen reader would hold its words back until the wait is over */}
            <fieldset className="sbx-fieldset" disabled={frozen} aria-busy={frozen || undefined}>
              <SandboxProfileFields
                form={form}
                errors={fieldErrors}
                patch={patch}
                kinds={kinds}
                profiles={profiles}
                detection={detection}
                cliLogins={detect?.cli_logins}
                editing={editing}
                moreOpen={moreOpen}
                onToggleMore={() => setMoreOpen((cur) => !cur)}
                advancedOpen={advancedOpen}
                onToggleAdvanced={() => setAdvancedOpen((cur) => !cur)}
                onExtraBlocked={showBrokenExtra}
                onRecheckCli={onRecheckDetect}
              />
            </fieldset>

            {/* why: a long form scrolls inside the dialog, so what the provider said and the buttons stay in view */}
            <div className="sbx-foot">
              {showMistakes && (
                <div className="m-banner m-banner-err" role="alert">
                  {strayError ?? "Fix the marked fields, then try again."}
                </div>
              )}
              {/* why: an answer about settings that are now marked as mistaken would contradict the line above it */}
              {!showMistakes && preview?.ok && (
                <div
                  className="m-banner m-banner-ok sbx-error"
                  role="status"
                  data-sandbox-preview="ok"
                >
                  <span>The connection works.</span>
                  {preview.detail && <span className="sbx-error-hint">{preview.detail}</span>}
                </div>
              )}
              {!showMistakes && failedPreview && (
                <div data-sandbox-preview="failed">
                  <SandboxErrorBanner error={failedPreview} />
                </div>
              )}
              {saveErr && <SandboxErrorBanner error={saveErr} />}
              {cliMissing && (
                <span className="sbx-foot-note" id="sbx-test-blocked">
                  A test needs the <code className="sbx-code">boxd</code> CLI on this machine.
                  Install it, then press Check again.
                </span>
              )}
              {/* why: the wait is said here in full contrast, never only on a button that is dimmed while it runs */}
              <div className="sbx-status" role="status" aria-live="polite" data-sandbox-status>
                {status}
              </div>

              <div className="modal-actions sbx-actions">
                {editing ? (
                  <>
                    <button
                      type="button"
                      className="btn-pill btn-pill-ghost sbx-actions-start"
                      disabled={frozen}
                      onClick={onClose}
                    >
                      Cancel
                    </button>
                    {!isLocal && (
                      <button
                        type="button"
                        className="btn-pill"
                        data-action="test-sandbox-connection"
                        disabled={busy !== null || cliMissing}
                        aria-describedby={cliMissing ? "sbx-test-blocked" : undefined}
                        onClick={() => void testConnection()}
                      >
                        Test connection
                      </button>
                    )}
                    <button
                      type="submit"
                      className="btn-pill btn-pill-accent"
                      data-action="save-sandbox-profile"
                      disabled={frozen}
                    >
                      Save changes
                    </button>
                  </>
                ) : (
                  <>
                    <button
                      type="button"
                      className="btn-pill btn-pill-ghost sbx-actions-start"
                      data-action="sandbox-providers"
                      disabled={busy !== null}
                      onClick={() => setStep("choose")}
                    >
                      ← Providers
                    </button>
                    {!isLocal && (
                      <button
                        type="button"
                        className="sbx-quiet-btn"
                        data-action="save-sandbox-profile-untested"
                        disabled={busy !== null}
                        onClick={() => void connect(false)}
                      >
                        Save without testing
                      </button>
                    )}
                    <button
                      type="submit"
                      className="btn-pill btn-pill-accent"
                      data-action="save-sandbox-profile"
                      disabled={busy !== null || (cliMissing && !isLocal)}
                      aria-describedby={cliMissing ? "sbx-test-blocked" : undefined}
                    >
                      {isLocal ? "Add profile" : "Test & Connect"}
                    </button>
                  </>
                )}
              </div>
            </div>
          </form>
        )}

        {step === "connected" && created && (
          <SandboxConnectedStep
            profile={created.profile}
            verified={created.verified}
            profiles={profiles}
            projects={projects}
            missions={missions}
            accounts={accounts}
            logins={detect?.cli_logins}
            onSetLoginSync={setCreatedLoginSync}
            onAssignProject={onAssignProject}
            onAssignCaptain={onAssignCaptain}
            onOpenAccounts={onOpenAccounts}
            onSelectMission={onSelectMission}
            onEditProfile={onEditProfile}
            onDone={onClose}
          />
        )}
      </div>
    </Modal>
  );
}
