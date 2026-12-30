import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import type { CaptainClient } from "../api/client";
import type {
  Mission,
  Project,
  ProviderAccount,
  SandboxDetectResponse,
  SandboxKind,
  SandboxKindInfo,
  SandboxProbePreviewResponse,
  SandboxProfile,
} from "../api/types";
import {
  buildUpdateSandboxProfileRequest,
  describeSandboxError,
  hasSandboxFormErrors,
  sandboxProfileToForm,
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
  sandboxFirstErrorInputId,
  sandboxProfileCaption,
  sandboxProviderTitle,
  sandboxStrayFormError,
  type SandboxAssignTarget,
} from "../utils/sandboxOnboarding";
import { Modal } from "./Modal";
import { SandboxErrorBanner } from "./SandboxControlsModal";
import { SandboxProfileFields } from "./SandboxProfileFields";
import { SandboxCheckGlyph, SandboxProviderGallery } from "./SandboxProviderGallery";
import { SandboxProviderIcon } from "./SandboxProviderIcons";

function targetKey(target: SandboxAssignTarget): string {
  return `${target.type}:${target.id}`;
}

interface ConnectedStepProps {
  readonly profile: SandboxProfile;
  /** The provider answered before the profile was saved. */
  readonly verified: boolean;
  readonly profiles: readonly SandboxProfile[];
  readonly projects: readonly Project[];
  readonly missions: readonly Mission[];
  readonly accounts: readonly ProviderAccount[];
  readonly onAssignProject: (projectId: string, profileId: string | null) => Promise<void>;
  readonly onAssignCaptain: (missionId: string, profileId: string | null) => Promise<void>;
  readonly onOpenAccounts?: (() => void) | undefined;
  readonly onDone: () => void;
}

/** What follows a saved profile: what the provider said, and the one thing left to do, which is to use it. */
function SandboxConnectedStep({
  profile,
  verified,
  profiles,
  projects,
  missions,
  accounts,
  onAssignProject,
  onAssignCaptain,
  onOpenAccounts,
  onDone,
}: ConnectedStepProps) {
  const [chosenKey, setChosenKey] = useState("");
  const [assigning, setAssigning] = useState(false);
  const [assignedKeys, setAssignedKeys] = useState<readonly string[]>([]);
  const [assignErr, setAssignErr] = useState<SandboxErrorText | null>(null);

  const isLocal = profile.kind === "local";
  const title = sandboxProviderTitle(profile.kind);
  const targets = useMemo(
    () =>
      sandboxAssignTargets(projects, missions).filter(
        // why: a local profile on a project would only say what a project without a profile already does
        (target) => !isLocal || target.type === "captain",
      ),
    [projects, missions, isLocal],
  );
  const isAssigned = (target: SandboxAssignTarget) =>
    assignedKeys.includes(targetKey(target)) || target.currentProfileId === profile.id;
  const assigned = targets.filter(isAssigned);
  const chosen = targets.find((target) => targetKey(target) === chosenKey) ?? null;
  const projectTargets = targets.filter((target) => target.type === "project");
  const captainTargets = targets.filter((target) => target.type === "captain");
  const readiness = sandboxAccountReadiness(accounts);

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
      setAssignedKeys((cur) => (cur.includes(chosenKey) ? cur : [...cur, chosenKey]));
      setChosenKey("");
    } catch (eObj) {
      setAssignErr(describeSandboxError(eObj, "Could not assign the profile."));
    } finally {
      setAssigning(false);
    }
  }

  let headline = `${title} profile saved`;
  let detail = "It was not tested. Use Probe on its card once the provider is ready.";
  if (verified) {
    headline = `Connected to ${title}`;
    detail = profile.last_probe_detail || "The provider answered and accepted the credential.";
  } else if (isLocal) {
    headline = "Local host profile added";
    detail = "An agent with this profile runs on this machine, whatever its project says.";
  }

  function option(target: SandboxAssignTarget) {
    return (
      <option key={targetKey(target)} value={targetKey(target)} disabled={isAssigned(target)}>
        {sandboxAssignTargetLabel(target, profile.id, profiles)}
      </option>
    );
  }

  return (
    <div className="sbx-connected" data-sandbox-connected={verified ? "verified" : "saved"}>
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
          <span className="sbx-connected-detail">{detail}</span>
        </div>
      </div>

      <div className="sbx-assign">
        <label htmlFor="sbx-assign-target" className="m-label">
          {isLocal ? "Keep a Captain on this machine" : "Use it for"}
          <span className="m-opt"> (optional)</span>
        </label>
        {targets.length === 0 ? (
          <span className="m-hint">
            There is no project or Captain yet. Assign this profile later from a project in
            Settings or from a Captain&apos;s room.
          </span>
        ) : (
          <>
            <div className="sbx-assign-row">
              <select
                id="sbx-assign-target"
                className="m-select"
                value={chosenKey}
                disabled={assigning}
                onChange={(e) => {
                  setChosenKey(e.target.value);
                  setAssignErr(null);
                }}
              >
                <option value="">
                  {isLocal ? "Choose a Captain…" : "Choose a project or Captain…"}
                </option>
                {projectTargets.length > 0 && (
                  <optgroup label="Projects">{projectTargets.map(option)}</optgroup>
                )}
                {captainTargets.length > 0 && (
                  <optgroup label="Captains">{captainTargets.map(option)}</optgroup>
                )}
              </select>
              <button
                type="button"
                className="btn-pill"
                data-action="assign-sandbox-profile"
                disabled={!chosen || assigning}
                onClick={() => void assign()}
              >
                {assigning ? "Assigning..." : "Assign"}
              </button>
            </div>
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
            <span className="m-hint">
              {isLocal
                ? "It takes effect on the Captain's next turn."
                : "A project's profile applies to each of its Captains that has none of its own. It takes effect on an agent's next turn."}
            </span>
          </>
        )}
        {assignErr && <SandboxErrorBanner error={assignErr} />}
      </div>

      {!isLocal && readiness.state === "host_only" && (
        <div className="sbx-note" role="note" data-sandbox-accounts="host_only">
          <span className="sbx-note-title">One more thing before agents run in a MicroVM</span>
          <span>
            Your connected accounts sign in through this machine, and that sign-in stays here. A
            MicroVM needs an account that brings its own API key or token. Add one under Settings
            → Plans &amp; Usage.
          </span>
          {onOpenAccounts && (
            <button
              type="button"
              className="sbx-link-btn"
              data-action="open-sandbox-accounts"
              onClick={onOpenAccounts}
            >
              Open Plans &amp; Usage
            </button>
          )}
        </div>
      )}

      <div className="modal-actions">
        <button
          type="button"
          className="btn-pill btn-pill-accent"
          data-action="sandbox-connect-done"
          autoFocus
          onClick={onDone}
        >
          Done
        </button>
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
  readonly accounts: readonly ProviderAccount[];
  readonly onClose: () => void;
  readonly onSaved: () => void | Promise<void>;
  readonly onAssignProject: (projectId: string, profileId: string | null) => Promise<void>;
  readonly onAssignCaptain: (missionId: string, profileId: string | null) => Promise<void>;
  readonly onOpenAccounts?: (() => void) | undefined;
}

type Step = "choose" | "connect" | "connected";
type Busy = "test" | "save" | "preview";

/**
 * The dialog that sets up a sandbox profile, and the one that changes it.
 *
 * A new profile goes through three steps: choose a provider, connect it, and see it connected. It is mounted
 * only while it is open, so the form starts fresh each time and a typed credential is dropped from memory when
 * it closes. A live refresh of the list never wipes what is being typed, because the form is read from the
 * profile once.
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
  onAssignProject,
  onAssignCaptain,
  onOpenAccounts,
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

  // why: a step with nothing to type in would leave the keyboard on the page behind the dialog
  useEffect(() => {
    const body = stepRef.current;
    if (body && !body.contains(document.activeElement)) {
      body.focus({ preventScroll: true });
    }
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

  const hasStoredSecret = Boolean(editing?.has_secret);
  const detection = form ? findSandboxDetection(detect, form.kind) : null;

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

  function patch(next: Partial<SandboxProfileFormValues>) {
    setForm((cur) => (cur ? { ...cur, ...next } : cur));
    setSaveErr(null);
    setPreview(null);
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
      void onSaved();
    } catch (eObj) {
      const problem = describeSandboxError(
        eObj,
        testing ? "Could not reach the provider." : "Could not save the sandbox profile.",
      );
      setSaveErr(problem);
      if (problem.conflict) {
        // why: a new profile collides with another only by its name, and that box is under More options
        reveal("sbx-name");
      }
      // why: a request that gave up waiting may still have saved the profile, so the list is read again before the next try picks a name
      void onSaved();
    } finally {
      setBusy(null);
    }
  }

  async function saveChanges() {
    if (!form || !editing || busy) {
      return;
    }
    const result = check(form, false);
    if (!result.ok) {
      refuse(result.errors, "save");
      return;
    }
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
        await client.updateSandboxProfile(editing.id, body);
      }
      await onSaved();
      onClose();
    } catch (eObj) {
      setSaveErr(describeSandboxError(eObj, "Could not save the sandbox profile."));
    } finally {
      setBusy(null);
    }
  }

  async function testConnection() {
    if (!form || !editing || busy) {
      return;
    }
    const result = check(form, true);
    if (!result.ok) {
      refuse(result.errors, "test");
      return;
    }
    setChecked("test");
    setBusy("preview");
    setSaveErr(null);
    setPreview(null);
    try {
      setPreview(
        await client.probeSandboxPreview(buildSandboxProbePreviewRequest(form, editing, kinds)),
      );
    } catch (eObj) {
      setSaveErr(describeSandboxError(eObj, "Could not test the connection."));
    } finally {
      setBusy(null);
    }
  }

  function handleSubmit(e: FormEvent) {
    e.preventDefault();
    if (editing) {
      void saveChanges();
    } else {
      void connect(true);
    }
  }

  let title = "Choose a provider";
  let subtitle = "Where should your agents' MicroVMs run?";
  if (step === "connected" && created) {
    title = created.verified ? "Connected!" : "Profile saved";
    subtitle = `Saved as ${created.profile.name}`;
  } else if (editing) {
    title = "Edit sandbox profile";
    subtitle = sandboxProfileCaption(editing);
  } else if (step === "connect" && form) {
    const card = SANDBOX_PROVIDER_CARDS.find((c) => c.kind === form.kind);
    if (form.kind === "local") {
      title = "Add a local host opt-out";
    } else if (form.kind === "custom_cli") {
      title = "Connect a custom CLI driver";
    } else {
      title = `Connect ${sandboxProviderTitle(form.kind)}`;
    }
    subtitle = (card?.tagline ?? "").replaceAll("`", "");
  }

  const isLocal = form?.kind === "local";
  const strayError = form ? sandboxStrayFormError(errors, form.kind, editing !== null) : null;

  return (
    <Modal
      open
      title={title}
      subtitle={subtitle}
      wide
      onClose={() => {
        if (!busy) {
          onClose();
        }
      }}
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
            <SandboxProfileFields
              form={form}
              errors={errors}
              patch={patch}
              kinds={kinds}
              profiles={profiles}
              detection={detection}
              editing={editing}
              moreOpen={moreOpen}
              onToggleMore={() => setMoreOpen((cur) => !cur)}
              advancedOpen={advancedOpen}
              onToggleAdvanced={() => setAdvancedOpen((cur) => !cur)}
              onExtraBlocked={showBrokenExtra}
            />

            {/* why: a long form scrolls inside the dialog, so what the provider said and the buttons stay in view */}
            <div className="sbx-foot">
              {checked && hasSandboxFormErrors(errors) && (
                <div className="m-banner m-banner-err" role="alert">
                  {strayError ?? "Fix the marked fields, then try again."}
                </div>
              )}
              {preview &&
                (preview.ok ? (
                  <div
                    className="m-banner m-banner-ok sbx-error"
                    role="status"
                    data-sandbox-preview="ok"
                  >
                    <span>The connection works.</span>
                    {preview.detail && <span className="sbx-error-hint">{preview.detail}</span>}
                  </div>
                ) : (
                  <div
                    className="m-banner m-banner-err sbx-error"
                    role="alert"
                    data-sandbox-preview="failed"
                  >
                    <span>{preview.detail || "The provider did not answer."}</span>
                    <span className="sbx-error-hint">
                      Nothing was changed. Check the settings above, then test again.
                    </span>
                  </div>
                ))}
              {saveErr && <SandboxErrorBanner error={saveErr} />}

              <div className="modal-actions sbx-actions">
                {editing ? (
                  <>
                    <button
                      type="button"
                      className="btn-pill btn-pill-ghost sbx-actions-start"
                      disabled={busy !== null}
                      onClick={onClose}
                    >
                      Cancel
                    </button>
                    {!isLocal && (
                      <button
                        type="button"
                        className="btn-pill"
                        data-action="test-sandbox-connection"
                        disabled={busy !== null}
                        onClick={() => void testConnection()}
                      >
                        {busy === "preview" ? "Testing connection..." : "Test connection"}
                      </button>
                    )}
                    <button
                      type="submit"
                      className="btn-pill btn-pill-accent"
                      data-action="save-sandbox-profile"
                      disabled={busy !== null}
                    >
                      {busy === "save" ? "Saving..." : "Save changes"}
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
                        {busy === "save" ? "Saving..." : "Save without testing"}
                      </button>
                    )}
                    <button
                      type="submit"
                      className="btn-pill btn-pill-accent"
                      data-action="save-sandbox-profile"
                      disabled={busy !== null}
                    >
                      {isLocal && (busy === "save" ? "Adding..." : "Add profile")}
                      {!isLocal && (busy === "test" ? "Testing connection..." : "Test & Connect")}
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
            onAssignProject={onAssignProject}
            onAssignCaptain={onAssignCaptain}
            onOpenAccounts={onOpenAccounts}
            onDone={onClose}
          />
        )}
      </div>
    </Modal>
  );
}
