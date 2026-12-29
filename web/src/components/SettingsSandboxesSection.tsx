import { useEffect, useMemo, useRef, useState, type FormEvent, type ReactNode } from "react";
import type { CaptainClient } from "../api/client";
import type {
  Mission,
  Project,
  SandboxInstance,
  SandboxKind,
  SandboxKindInfo,
  SandboxProfile,
  Worker,
} from "../api/types";
import {
  SANDBOX_CUSTOM_CLI_PREFIX,
  SANDBOX_KINDS,
  buildCreateSandboxProfileRequest,
  buildUpdateSandboxProfileRequest,
  countSandboxProfileUsage,
  describeSandboxError,
  emptySandboxProfileForm,
  formatSandboxAge,
  formatSandboxDuration,
  formatSandboxProfileUsage,
  hasSandboxFormErrors,
  isSandboxKind,
  listSandboxProfileUsers,
  liveSandboxInstances,
  parseSandboxNumberField,
  sandboxCapabilitiesForKind,
  sandboxCapabilityChips,
  sandboxExtraConfigKeys,
  sandboxKindFields,
  sandboxKindLabel,
  sandboxProbeStatus,
  sandboxProfileToForm,
  sandboxSecretIntent,
  sandboxSecretStatus,
  sandboxTopologyLabel,
  validateSandboxProfileForm,
  type SandboxErrorText,
  type SandboxProfileFormErrors,
  type SandboxProfileFormField,
  type SandboxProfileFormValues,
} from "../utils/sandboxes";
import { Modal } from "./Modal";
import { SandboxErrorBanner, SandboxInstanceCard, sandboxOwnerLabel } from "./SandboxControlsModal";
import { SandboxIcon, SandboxStateDot } from "./SandboxPicker";

const KIND_HINTS: Record<SandboxKind, string> = {
  local:
    "No VM. An explicit choice to run on the Helmroom host, which overrides a sandbox set on the project or Captain above.",
  rackbay: "Your own Rackbay rack. Needs the rack's address.",
  boxd: "boxd, driven through its CLI on the Helmroom host.",
  boat: "boat sandboxes.",
  e2b: "E2B cloud sandboxes.",
  daytona: "Daytona sandboxes.",
  fly_sprites: "Fly Sprites. A sprite sleeps by itself and wakes on the next command.",
  custom_cli: `A driver program you write, named ${SANDBOX_CUSTOM_CLI_PREFIX}<name>.`,
};

const TOPOLOGY_HINTS = {
  shared_captain:
    "One VM per Captain. The Captain and all of its crewmates run in it and share its files.",
  isolated_per_agent:
    "One VM per agent. A crewmate's VM starts as a fork of its parent's VM when the backend can fork.",
} as const;

// The fields in the order they appear, each with the id of its input, so the first mistake can be brought into view.
const FIELD_INPUTS: readonly (readonly [SandboxProfileFormField, string])[] = [
  ["name", "sbx-name"],
  ["endpointUrl", "sbx-endpoint"],
  ["cliCommand", "sbx-cli"],
  ["secretValue", "sbx-secret"],
  ["authEnvVar", "sbx-env"],
  ["defaultImage", "sbx-image"],
  ["vcpu", "sbx-vcpu"],
  ["memoryMib", "sbx-memory"],
  ["diskGib", "sbx-disk"],
  ["idlePauseSecs", "sbx-idle"],
  ["ttlSecs", "sbx-ttl"],
  ["callbackUrl", "sbx-callback"],
  ["extraConfigJson", "sbx-extra"],
];

function FormField({
  id,
  label,
  optional = false,
  required = false,
  error,
  hint,
  children,
}: {
  readonly id: string;
  readonly label: string;
  readonly optional?: boolean;
  readonly required?: boolean;
  readonly error?: string | undefined;
  readonly hint?: ReactNode;
  readonly children: ReactNode;
}) {
  return (
    <div className="m-field">
      <label htmlFor={id} className="m-label">
        {label}
        {required && (
          <span className="sbx-req" title="Required">
            {" "}
            *
          </span>
        )}
        {optional && <span className="m-opt"> (optional)</span>}
      </label>
      {children}
      {error ? (
        <span className="sbx-field-error" role="alert">
          {error}
        </span>
      ) : (
        hint && <span className="m-hint">{hint}</span>
      )}
    </div>
  );
}

function inputClass(base: string, error: string | undefined): string {
  return error ? `${base} sbx-input-invalid` : base;
}

interface ProfileModalProps {
  /** The profile being changed; null adds a new one. */
  readonly editing: SandboxProfile | null;
  readonly kinds: readonly SandboxKindInfo[];
  readonly client: CaptainClient;
  readonly onClose: () => void;
  readonly onSaved: () => void | Promise<void>;
}

/**
 * The add and edit dialog.
 *
 * It is mounted only while it is open, so the form starts from the profile each time and a typed credential
 * is dropped from memory when it closes. A live refresh of the list never wipes what is being typed, because
 * the form is read from the profile once.
 */
function SandboxProfileModal({ editing, kinds, client, onClose, onSaved }: ProfileModalProps) {
  const [form, setForm] = useState<SandboxProfileFormValues>(() =>
    editing ? sandboxProfileToForm(editing) : emptySandboxProfileForm(),
  );
  const [showErrors, setShowErrors] = useState(false);
  const [busy, setBusy] = useState(false);
  const [saveErr, setSaveErr] = useState<SandboxErrorText | null>(null);
  const [advancedOpen, setAdvancedOpen] = useState(() =>
    Boolean(editing && editing.extra_config_json.trim().length > 0),
  );
  const [focusRequest, setFocusRequest] = useState<{ readonly inputId: string } | null>(null);

  // why: the form is taller than the dialog, so a refused save moves to the first mistake instead of leaving it off screen
  useEffect(() => {
    if (focusRequest) {
      document.getElementById(focusRequest.inputId)?.focus();
    }
  }, [focusRequest]);

  const kindOptions = useMemo(() => {
    const fromDaemon = kinds.map((k) => ({ kind: k.kind, label: k.display_name || k.kind }));
    return fromDaemon.length > 0
      ? fromDaemon
      : SANDBOX_KINDS.map((kind) => ({ kind, label: sandboxKindLabel(kind) }));
  }, [kinds]);

  const kindInfo = kinds.find((k) => k.kind === form.kind);
  const fields = sandboxKindFields(form.kind, kinds);
  const errors: SandboxProfileFormErrors = showErrors
    ? validateSandboxProfileForm(form, kinds)
    : {};
  const hasStoredSecret = Boolean(editing?.has_secret);
  const secretIntent = sandboxSecretIntent(form, hasStoredSecret);
  const envVarName = form.authEnvVar.trim() || kindInfo?.default_auth_env_var || "";
  const capabilityChips = sandboxCapabilityChips(sandboxCapabilitiesForKind(form.kind, kinds));
  const extraKeys = sandboxExtraConfigKeys(form.kind);
  const idleText = formatSandboxDuration(parseSandboxNumberField(form.idlePauseSecs));
  const ttlText = formatSandboxDuration(parseSandboxNumberField(form.ttlSecs));
  const disablingInUse = Boolean(editing?.enabled) && !form.enabled && form.kind !== "local";

  function patch(next: Partial<SandboxProfileFormValues>) {
    setForm((cur) => ({ ...cur, ...next }));
    setSaveErr(null);
  }

  async function handleSubmit(e: FormEvent) {
    e.preventDefault();
    const problems = validateSandboxProfileForm(form, kinds);
    if (hasSandboxFormErrors(problems)) {
      setShowErrors(true);
      if (problems.extraConfigJson) {
        setAdvancedOpen(true);
      }
      const first = FIELD_INPUTS.find(([field]) => Boolean(problems[field]));
      if (first) {
        setFocusRequest({ inputId: first[1] });
      }
      return;
    }
    setBusy(true);
    setSaveErr(null);
    try {
      if (editing) {
        const body = buildUpdateSandboxProfileRequest(form, editing, kinds);
        if (Object.keys(body).length > 0) {
          await client.updateSandboxProfile(editing.id, body);
        }
      } else {
        await client.createSandboxProfile(buildCreateSandboxProfileRequest(form, kinds));
      }
      await onSaved();
      onClose();
    } catch (eObj) {
      setSaveErr(describeSandboxError(eObj, "Could not save the sandbox profile."));
    } finally {
      setBusy(false);
    }
  }

  let secretPlaceholder = "Paste the provider token";
  if (secretIntent === "clear") {
    secretPlaceholder = "Will be removed when you save";
  } else if (hasStoredSecret) {
    secretPlaceholder = "Stored. Type a new one to replace it";
  }

  return (
    <Modal
      open
      title={editing ? "Edit sandbox profile" : "Add sandbox profile"}
      subtitle={
        editing
          ? `${editing.name} · ${sandboxKindLabel(editing.kind)}`
          : "Which MicroVM backend to use, and how to reach it."
      }
      wide
      onClose={() => {
        if (!busy) {
          onClose();
        }
      }}
    >
      <form
        className="modal-form sbx-form"
        data-sandbox-profile-form={editing ? "edit" : "create"}
        onSubmit={(e) => void handleSubmit(e)}
        noValidate
      >
        <div className="m-grid-2">
          <FormField id="sbx-name" label="Name" required error={errors.name}>
            <input
              id="sbx-name"
              className={inputClass("m-input", errors.name)}
              value={form.name}
              onChange={(e) => patch({ name: e.target.value })}
              placeholder="Rack one"
              autoFocus
              autoComplete="off"
            />
          </FormField>
          <FormField
            id="sbx-kind"
            label="Backend"
            hint={editing ? "The backend cannot be changed after the profile is created." : undefined}
          >
            <select
              id="sbx-kind"
              className="m-select"
              value={form.kind}
              disabled={editing !== null}
              onChange={(e) => {
                if (isSandboxKind(e.target.value)) {
                  patch({ kind: e.target.value });
                }
              }}
            >
              {kindOptions.map((opt) => (
                <option key={opt.kind} value={opt.kind}>
                  {opt.label}
                </option>
              ))}
            </select>
          </FormField>
        </div>

        <div className="sbx-kind-note">
          <span>{KIND_HINTS[form.kind]}</span>
          {fields.provider && (
            <span className="sbx-chips" aria-label="What this backend can do">
              {capabilityChips.length > 0 ? (
                capabilityChips.map((chip) => (
                  <span key={chip.key} className="sbx-chip" title={chip.title}>
                    {chip.label}
                  </span>
                ))
              ) : (
                <span className="m-hint">
                  {form.kind === "custom_cli"
                    ? "Your driver reports what it can do when the profile is probed."
                    : "No VM controls."}
                </span>
              )}
            </span>
          )}
        </div>

        {fields.provider && (
          <>
            <fieldset className="sbx-form-section">
              <legend className="sbx-form-section-title">Connection</legend>
              {fields.endpointUrl && (
                <FormField
                  id="sbx-endpoint"
                  label="Endpoint URL"
                  required={fields.endpointRequired}
                  optional={!fields.endpointRequired}
                  error={errors.endpointUrl}
                  hint={
                    fields.endpointRequired
                      ? "The base address of your rack's API. https only, except http to 127.0.0.1, [::1] or localhost."
                      : "Leave empty for the provider's default address. https only, except http to 127.0.0.1, [::1] or localhost."
                  }
                >
                  <input
                    id="sbx-endpoint"
                    className={inputClass("m-input mono", errors.endpointUrl)}
                    value={form.endpointUrl}
                    onChange={(e) => patch({ endpointUrl: e.target.value })}
                    placeholder={kindInfo?.default_endpoint_url ?? "https://rack.internal:7610"}
                    autoComplete="off"
                    spellCheck={false}
                  />
                </FormField>
              )}
              {fields.cliCommand && (
                <FormField
                  id="sbx-cli"
                  label="Driver program"
                  required={fields.cliRequired}
                  optional={!fields.cliRequired}
                  error={errors.cliCommand}
                  hint="One bare program name or one absolute path on the Helmroom host. No arguments."
                >
                  <input
                    id="sbx-cli"
                    className={inputClass("m-input mono", errors.cliCommand)}
                    value={form.cliCommand}
                    onChange={(e) => patch({ cliCommand: e.target.value })}
                    placeholder={
                      form.kind === "custom_cli" ? `${SANDBOX_CUSTOM_CLI_PREFIX}mycloud` : "boxd"
                    }
                    autoComplete="off"
                    spellCheck={false}
                  />
                </FormField>
              )}
              <FormField
                id="sbx-secret"
                label="Credential"
                optional
                error={errors.secretValue}
                hint="Write-only. It is stored encrypted and never shown again."
              >
                <input
                  id="sbx-secret"
                  type="password"
                  className={inputClass("m-input mono", errors.secretValue)}
                  value={form.secretValue}
                  // why: typing a new credential replaces the stored one, so it also withdraws a pending clear
                  onChange={(e) => patch({ secretValue: e.target.value, clearSecret: false })}
                  placeholder={secretPlaceholder}
                  autoComplete="new-password"
                  spellCheck={false}
                />
              </FormField>
              {editing && hasStoredSecret && (
                <div className="sbx-secret-row" data-sandbox-secret={secretIntent}>
                  {secretIntent === "clear" ? (
                    <>
                      <span className="sbx-secret-status sbx-secret-status-warn">
                        The stored credential is removed when you save.
                        {envVarName
                          ? ` The daemon then reads it from its ${envVarName} environment variable.`
                          : ""}
                      </span>
                      <button
                        type="button"
                        className="btn-pill btn-pill-subtle"
                        onClick={() => patch({ clearSecret: false })}
                      >
                        Keep stored secret
                      </button>
                    </>
                  ) : (
                    <>
                      <span className="sbx-secret-status">
                        {secretIntent === "set"
                          ? "The stored credential is replaced when you save."
                          : "A credential is stored. Leave the field empty to keep it."}
                      </span>
                      <button
                        type="button"
                        className="btn-pill btn-pill-subtle btn-pill-danger-subtle"
                        data-action="clear-sandbox-secret"
                        onClick={() => patch({ secretValue: "", clearSecret: true })}
                      >
                        Clear stored secret
                      </button>
                    </>
                  )}
                </div>
              )}
              <FormField
                id="sbx-env"
                label="Credential environment variable"
                optional
                error={errors.authEnvVar}
                hint="Read from the daemon's environment when no credential is stored on the profile."
              >
                <input
                  id="sbx-env"
                  className={inputClass("m-input mono", errors.authEnvVar)}
                  value={form.authEnvVar}
                  onChange={(e) => patch({ authEnvVar: e.target.value })}
                  placeholder={kindInfo?.default_auth_env_var || "RACKBAY_TOKEN"}
                  autoComplete="off"
                  spellCheck={false}
                />
              </FormField>
            </fieldset>

            <fieldset className="sbx-form-section">
              <legend className="sbx-form-section-title">VM size and lifecycle</legend>
              <FormField
                id="sbx-image"
                label="Image"
                optional
                error={errors.defaultImage}
                hint="Image, template or snapshot new VMs start from. It must already hold the agent's CLI."
              >
                <input
                  id="sbx-image"
                  className={inputClass("m-input mono", errors.defaultImage)}
                  value={form.defaultImage}
                  onChange={(e) => patch({ defaultImage: e.target.value })}
                  placeholder="Provider default"
                  autoComplete="off"
                  spellCheck={false}
                />
              </FormField>
              <div className="m-grid-3">
                <FormField id="sbx-vcpu" label="vCPU" error={errors.vcpu}>
                  <input
                    id="sbx-vcpu"
                    className={inputClass("m-input mono", errors.vcpu)}
                    inputMode="numeric"
                    value={form.vcpu}
                    onChange={(e) => patch({ vcpu: e.target.value })}
                    placeholder="Default"
                  />
                </FormField>
                <FormField id="sbx-memory" label="Memory (MiB)" error={errors.memoryMib}>
                  <input
                    id="sbx-memory"
                    className={inputClass("m-input mono", errors.memoryMib)}
                    inputMode="numeric"
                    value={form.memoryMib}
                    onChange={(e) => patch({ memoryMib: e.target.value })}
                    placeholder="Default"
                  />
                </FormField>
                <FormField id="sbx-disk" label="Disk (GiB)" error={errors.diskGib}>
                  <input
                    id="sbx-disk"
                    className={inputClass("m-input mono", errors.diskGib)}
                    inputMode="numeric"
                    value={form.diskGib}
                    onChange={(e) => patch({ diskGib: e.target.value })}
                    placeholder="Default"
                  />
                </FormField>
              </div>
              <div className="m-grid-2">
                <FormField
                  id="sbx-idle"
                  label="Pause when idle for (seconds)"
                  error={errors.idlePauseSecs}
                  hint={idleText ? `${idleText}. Empty leaves it to the provider.` : "Empty leaves it to the provider."}
                >
                  <input
                    id="sbx-idle"
                    className={inputClass("m-input mono", errors.idlePauseSecs)}
                    inputMode="numeric"
                    value={form.idlePauseSecs}
                    onChange={(e) => patch({ idlePauseSecs: e.target.value })}
                    placeholder="900"
                  />
                </FormField>
                <FormField
                  id="sbx-ttl"
                  label="End after (seconds)"
                  error={errors.ttlSecs}
                  hint={ttlText ? `${ttlText}. Empty means no fixed limit.` : "Empty means no fixed limit."}
                >
                  <input
                    id="sbx-ttl"
                    className={inputClass("m-input mono", errors.ttlSecs)}
                    inputMode="numeric"
                    value={form.ttlSecs}
                    onChange={(e) => patch({ ttlSecs: e.target.value })}
                    placeholder="86400"
                  />
                </FormField>
              </div>
            </fieldset>

            <fieldset className="sbx-form-section">
              <legend className="sbx-form-section-title">Isolation</legend>
              <div className="m-field">
                <span className="m-label" id="sbx-topology-label">
                  Topology
                </span>
                <div className="seg-control" role="group" aria-labelledby="sbx-topology-label">
                  {(["shared_captain", "isolated_per_agent"] as const).map((topology) => (
                    <button
                      key={topology}
                      type="button"
                      className={`seg-btn ${form.topology === topology ? "seg-btn-active" : ""}`}
                      aria-pressed={form.topology === topology}
                      data-sandbox-topology={topology}
                      onClick={() => patch({ topology })}
                    >
                      {sandboxTopologyLabel(topology)}
                    </button>
                  ))}
                </div>
                <span className="m-hint">{TOPOLOGY_HINTS[form.topology]}</span>
              </div>
              <label className="toggle-card">
                <div className="toggle-copy">
                  <span className="toggle-title">No outbound network</span>
                  <span className="toggle-sub">
                    Ask the provider for a VM with no outbound network.
                  </span>
                </div>
                <input
                  type="checkbox"
                  className="toggle-check"
                  checked={form.networkIsolated}
                  onChange={(e) => patch({ networkIsolated: e.target.checked })}
                />
              </label>
              <FormField
                id="sbx-callback"
                label="Callback URL"
                optional
                error={errors.callbackUrl}
                hint="The address of this Helmroom daemon as seen from inside the VM. Leave empty when VMs cannot reach the daemon."
              >
                <input
                  id="sbx-callback"
                  className={inputClass("m-input mono", errors.callbackUrl)}
                  value={form.callbackUrl}
                  onChange={(e) => patch({ callbackUrl: e.target.value })}
                  placeholder="https://helmroom.internal:7447"
                  autoComplete="off"
                  spellCheck={false}
                />
              </FormField>
            </fieldset>
          </>
        )}

        <fieldset className="sbx-form-section">
          <legend className="sbx-form-section-title">Availability</legend>
          <label className="toggle-card">
            <div className="toggle-copy">
              <span className="toggle-title">Enabled</span>
              <span className="toggle-sub">
                {form.kind === "local"
                  ? "A disabled profile cannot be assigned. Agents already assigned to a local profile keep running on the Helmroom host."
                  : "A disabled profile cannot be assigned, and agents assigned to it do not run. Helmroom never falls back to the host."}
              </span>
            </div>
            <input
              type="checkbox"
              className="toggle-check"
              checked={form.enabled}
              onChange={(e) => patch({ enabled: e.target.checked })}
            />
          </label>
          {disablingInUse && (
            <div className="m-banner m-banner-warn" role="status">
              Saving this stops every agent assigned to the profile: their turns are refused until
              it is enabled again. They are not moved to the host.
            </div>
          )}
          <label className="toggle-card">
            <div className="toggle-copy">
              <span className="toggle-title">CLI default</span>
              <span className="toggle-sub">
                The profile <span className="mono">--sandbox default</span> resolves to in the
                helmroom CLI. It is not applied to anything by itself.
              </span>
            </div>
            <input
              type="checkbox"
              className="toggle-check"
              checked={form.isDefault}
              onChange={(e) => patch({ isDefault: e.target.checked })}
            />
          </label>
        </fieldset>

        {fields.provider && (
          <div className="sbx-advanced">
            <button
              type="button"
              className="sbx-advanced-toggle"
              aria-expanded={advancedOpen}
              aria-controls="sbx-advanced-body"
              onClick={() => setAdvancedOpen((cur) => !cur)}
            >
              <span className="sbx-advanced-caret" aria-hidden="true">
                {advancedOpen ? "▾" : "▸"}
              </span>
              Advanced
              {form.extraConfigJson.trim().length > 0 && !advancedOpen && (
                <span className="sub-count-pill">driver settings set</span>
              )}
            </button>
            {advancedOpen && (
              <div id="sbx-advanced-body" className="sbx-advanced-body">
                <FormField
                  id="sbx-extra"
                  label="Driver settings (JSON object)"
                  optional
                  error={errors.extraConfigJson}
                  hint={
                    <>
                      Keys this backend reads:{" "}
                      <span className="mono">{extraKeys.join(", ")}</span>. A key that ends in{" "}
                      <span className="mono">_url</span> follows the endpoint rules.
                    </>
                  }
                >
                  <textarea
                    id="sbx-extra"
                    className={inputClass("m-textarea mono", errors.extraConfigJson)}
                    rows={5}
                    value={form.extraConfigJson}
                    onChange={(e) => patch({ extraConfigJson: e.target.value })}
                    placeholder={`{"workspace_dir": "${kindInfo?.default_workspace_dir || "/workspace"}"}`}
                    spellCheck={false}
                  />
                </FormField>
              </div>
            )}
          </div>
        )}

        {showErrors && hasSandboxFormErrors(errors) && (
          <div className="m-banner m-banner-err" role="alert">
            Fix the marked fields, then save again.
          </div>
        )}
        {saveErr && <SandboxErrorBanner error={saveErr} />}

        <div className="modal-actions">
          <button type="button" className="btn-pill btn-pill-ghost" disabled={busy} onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            className="btn-pill btn-pill-accent"
            data-action="save-sandbox-profile"
            disabled={busy}
          >
            {busy ? "Saving..." : editing ? "Save changes" : "Add profile"}
          </button>
        </div>
      </form>
    </Modal>
  );
}

interface ProfileCardProps {
  readonly profile: SandboxProfile;
  readonly kinds: readonly SandboxKindInfo[];
  readonly client: CaptainClient;
  readonly projects: readonly Project[];
  readonly missions: readonly Mission[];
  readonly workers: readonly Worker[];
  readonly instances: readonly SandboxInstance[];
  readonly nowSecs: number;
  readonly onEdit: (profile: SandboxProfile) => void;
  readonly onChanged: () => void | Promise<void>;
}

type CardBusy = "probe" | "toggle" | "delete";

function SandboxProfileCard({
  profile,
  kinds,
  client,
  projects,
  missions,
  workers,
  instances,
  nowSecs,
  onEdit,
  onChanged,
}: ProfileCardProps) {
  const [busy, setBusy] = useState<CardBusy | null>(null);
  const [confirm, setConfirm] = useState<"disable" | "delete" | null>(null);
  const [error, setError] = useState<SandboxErrorText | null>(null);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const isLocal = profile.kind === "local";
  const usage = countSandboxProfileUsage(profile.id, projects, missions, workers, instances);
  const users = listSandboxProfileUsers(profile.id, projects, missions, workers, instances);
  const usageText = formatSandboxProfileUsage(usage);
  const secret = sandboxSecretStatus(profile, kinds);
  const probe = sandboxProbeStatus(profile);
  const probedAgo = formatSandboxAge(profile.last_probed_at, nowSecs);
  const chips = sandboxCapabilityChips(profile.capabilities);
  const where = profile.endpoint_url || profile.cli_command;

  async function run(kind: CardBusy, task: () => Promise<void>, fallback: string) {
    setBusy(kind);
    setError(null);
    try {
      await task();
      if (mountedRef.current) {
        setConfirm(null);
      }
    } catch (eObj) {
      if (mountedRef.current) {
        setError(describeSandboxError(eObj, fallback));
      }
    } finally {
      if (mountedRef.current) {
        setBusy(null);
      }
      void onChanged();
    }
  }

  function setEnabled(enabled: boolean) {
    void run(
      "toggle",
      async () => {
        await client.updateSandboxProfile(profile.id, { enabled });
      },
      enabled ? "Could not enable the profile." : "Could not disable the profile.",
    );
  }

  function handleToggle(next: boolean) {
    setError(null);
    // why: turning a MicroVM profile off stops its agents, so that direction asks first; turning it on never does
    if (!next && !isLocal) {
      setConfirm("disable");
      return;
    }
    setEnabled(next);
  }

  function handleProbe() {
    void run(
      "probe",
      async () => {
        await client.probeSandboxProfile(profile.id);
      },
      "Could not probe the profile.",
    );
  }

  function handleDelete() {
    void run(
      "delete",
      async () => {
        await client.deleteSandboxProfile(profile.id);
      },
      "Could not delete the profile.",
    );
  }

  return (
    <article
      className={`sp-card sbx-profile ${profile.enabled ? "" : "sbx-profile-disabled"}`}
      data-sandbox-profile={profile.id}
      data-sandbox-kind={profile.kind}
    >
      <header className="sbx-profile-head">
        <div className="sbx-profile-title">
          <span className="sbx-profile-name" title={profile.name}>
            {profile.name}
          </span>
          <span className="sbx-kind-badge">{sandboxKindLabel(profile.kind)}</span>
          {!isLocal && (
            <span className="sbx-tag" title={TOPOLOGY_HINTS[profile.topology]}>
              {sandboxTopologyLabel(profile.topology)}
            </span>
          )}
          {profile.network_isolated && (
            <span className="sbx-tag" title="VMs are requested with no outbound network.">
              No outbound network
            </span>
          )}
          {profile.is_default && (
            <span
              className="sbx-tag sbx-tag-accent"
              title="--sandbox default in the helmroom CLI resolves to this profile."
            >
              Default
            </span>
          )}
          {!profile.enabled && <span className="sbx-badge sbx-badge-danger">Disabled</span>}
        </div>
        <div className="sbx-profile-actions">
          <label
            className="sbx-profile-toggle"
            title={
              isLocal
                ? "A disabled profile cannot be assigned."
                : "A disabled profile cannot be assigned, and agents assigned to it do not run."
            }
          >
            <input
              type="checkbox"
              className="toggle-check"
              checked={profile.enabled}
              disabled={busy !== null}
              aria-label={`Enabled: ${profile.name}`}
              data-action="toggle-sandbox-profile"
              onChange={(e) => handleToggle(e.target.checked)}
            />
            <span>{profile.enabled ? "Enabled" : "Disabled"}</span>
          </label>
          {!isLocal && (
            <button
              type="button"
              className="btn-pill btn-pill-subtle"
              data-action="probe-sandbox-profile"
              disabled={busy !== null}
              onClick={handleProbe}
            >
              {busy === "probe" ? "Probing..." : "Probe"}
            </button>
          )}
          <button
            type="button"
            className="btn-pill btn-pill-subtle"
            data-action="edit-sandbox-profile"
            disabled={busy !== null}
            onClick={() => onEdit(profile)}
          >
            Edit
          </button>
          <button
            type="button"
            className="btn-pill btn-pill-subtle btn-pill-danger-subtle"
            data-action="delete-sandbox-profile"
            disabled={busy !== null}
            aria-expanded={confirm === "delete"}
            onClick={() => {
              setError(null);
              setConfirm((cur) => (cur === "delete" ? null : "delete"));
            }}
          >
            Delete
          </button>
        </div>
      </header>

      {isLocal ? (
        <div className="sp-row-sub">
          Runs on the Helmroom host. Assign it to a Captain or crewmate to opt out of a sandbox set
          higher up.
        </div>
      ) : (
        <>
          {where && (
            <div className="sbx-profile-endpoint mono" title={where}>
              {where}
            </div>
          )}
          <div className="sbx-chips" aria-label="What this backend can do">
            {chips.length > 0 ? (
              chips.map((chip) => (
                <span key={chip.key} className="sbx-chip" title={chip.title}>
                  {chip.label}
                </span>
              ))
            ) : (
              <span className="m-hint">
                {profile.kind === "custom_cli"
                  ? "No VM controls reported yet. Probe the profile to ask the driver."
                  : "No VM controls."}
              </span>
            )}
          </div>
        </>
      )}

      <dl className="sbx-profile-meta">
        {!isLocal && (
          <div className="sbx-profile-meta-item">
            <dt>Credential</dt>
            <dd title={secret.title}>
              <span className={secret.stored ? "sbx-secret-pill sbx-secret-pill-stored" : "sbx-secret-pill"}>
                {secret.label}
              </span>
            </dd>
          </div>
        )}
        {!isLocal && (
          <div className="sbx-profile-meta-item sbx-profile-meta-probe">
            <dt>Last probe</dt>
            <dd>
              <SandboxStateDot tone={probe.tone} />
              <span>{probe.label}</span>
              {probedAgo && <span className="sbx-profile-meta-dim">{probedAgo}</span>}
            </dd>
          </div>
        )}
        <div className="sbx-profile-meta-item">
          <dt>Used by</dt>
          <dd title={users.names.join(", ")}>{usageText}</dd>
        </div>
      </dl>

      {!isLocal && profile.last_probe_detail && profile.last_probed_at !== null && (
        <div
          className={`sbx-profile-probe-detail ${profile.last_probe_ok === false ? "sbx-profile-probe-detail-bad" : ""}`}
        >
          {profile.last_probe_detail}
        </div>
      )}

      {!profile.enabled && confirm !== "disable" && (
        <div className="m-banner m-banner-warn" role="status">
          {isLocal
            ? "Disabled: it can no longer be assigned. Agents already assigned to it keep running on the Helmroom host."
            : `Disabled: agents assigned to this profile cannot run. Their turns are refused until it is enabled again, and Helmroom never falls back to the host.${
                usage.total > 0 ? ` In use by ${usageText}.` : ""
              }`}
        </div>
      )}

      {confirm === "disable" && (
        <div className="sbx-vm-panel sbx-vm-panel-danger" role="alertdialog" aria-label="Disable profile">
          <p className="sbx-vm-confirm-copy">
            Disable <strong>{profile.name}</strong>? Agents assigned to it stop running: their turns
            are refused until the profile is enabled again. Helmroom never falls back to the host.
            {usage.total > 0 ? ` In use by ${usageText}.` : " Nothing is assigned to it right now."}
          </p>
          <div className="sbx-vm-panel-row sbx-vm-panel-row-end">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              disabled={busy !== null}
              onClick={() => setConfirm(null)}
            >
              Keep enabled
            </button>
            <button
              type="button"
              className="btn-pill btn-pill-danger"
              data-action="confirm-disable-sandbox-profile"
              disabled={busy !== null}
              onClick={() => setEnabled(false)}
            >
              {busy === "toggle" ? "Disabling..." : "Disable profile"}
            </button>
          </div>
        </div>
      )}

      {confirm === "delete" && (
        <div className="sbx-vm-panel sbx-vm-panel-danger" role="alertdialog" aria-label="Delete profile">
          <p className="sbx-vm-confirm-copy">
            Delete <strong>{profile.name}</strong>?{" "}
            {usage.total > 0
              ? "It is still in use, and a profile in use cannot be deleted. Move these to another profile and destroy its VMs first:"
              : "Nothing is assigned to it. Its stored credential is deleted with it."}
          </p>
          {users.names.length > 0 && (
            <ul className="sbx-user-list">
              {users.names.map((name, idx) => (
                <li key={`${name}:${idx}`}>{name}</li>
              ))}
              {users.more > 0 && <li>and {users.more} more</li>}
            </ul>
          )}
          <div className="sbx-vm-panel-row sbx-vm-panel-row-end">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              disabled={busy !== null}
              onClick={() => setConfirm(null)}
            >
              Cancel
            </button>
            <button
              type="button"
              className="btn-pill btn-pill-danger"
              data-action="confirm-delete-sandbox-profile"
              disabled={busy !== null}
              onClick={handleDelete}
            >
              {busy === "delete" ? "Deleting..." : "Delete profile"}
            </button>
          </div>
        </div>
      )}

      {error && (
        <div data-sandbox-conflict={error.conflict ? "true" : undefined}>
          <SandboxErrorBanner error={error} />
        </div>
      )}
    </article>
  );
}

interface SectionProps {
  readonly client: CaptainClient;
  readonly profiles: readonly SandboxProfile[];
  readonly kinds: readonly SandboxKindInfo[];
  readonly instances: readonly SandboxInstance[];
  readonly projects: readonly Project[];
  readonly missions: readonly Mission[];
  readonly workersByMission: ReadonlyMap<string, readonly Worker[]>;
  /** Why the last read of profiles or VMs failed; null when it worked. */
  readonly loadError: SandboxErrorText | null;
  /** False until the first read has finished, so an empty list is not shown too early. */
  readonly loaded: boolean;
  /** Reads profiles, kinds and VMs again. */
  readonly onRefresh: () => Promise<void>;
  /** Tells the page that a dialog of this section is open, so Escape closes the dialog and not Settings. */
  readonly onModalOpenChange?: ((open: boolean) => void) | undefined;
}

/** Settings → Sandboxes: the profiles, and every live VM across Captains. */
export function SettingsSandboxesSection({
  client,
  profiles,
  kinds,
  instances,
  projects,
  missions,
  workersByMission,
  loadError,
  loaded,
  onRefresh,
  onModalOpenChange,
}: SectionProps) {
  const [modalOpen, setModalOpen] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [nowSecs, setNowSecs] = useState(() => Date.now() / 1000);

  useEffect(() => {
    onModalOpenChange?.(modalOpen);
  }, [modalOpen, onModalOpenChange]);

  useEffect(
    () => () => {
      onModalOpenChange?.(false);
    },
    [onModalOpenChange],
  );

  // why: "5m ago" labels drift, so the clock they are measured against moves once a minute
  useEffect(() => {
    const timer = window.setInterval(() => setNowSecs(Date.now() / 1000), 60_000);
    return () => window.clearInterval(timer);
  }, []);

  const allWorkers = useMemo(() => [...workersByMission.values()].flat(), [workersByMission]);
  const liveVms = useMemo(() => liveSandboxInstances(instances), [instances]);
  const vmGroups = useMemo(() => {
    const byMission = new Map<string, SandboxInstance[]>();
    for (const vm of liveVms) {
      const list = byMission.get(vm.mission_id) ?? [];
      list.push(vm);
      byMission.set(vm.mission_id, list);
    }
    const ordered: { readonly missionId: string; readonly vms: readonly SandboxInstance[] }[] = [];
    for (const m of missions) {
      const vms = byMission.get(m.id);
      if (vms) {
        ordered.push({ missionId: m.id, vms });
        byMission.delete(m.id);
      }
    }
    for (const [missionId, vms] of byMission) {
      ordered.push({ missionId, vms });
    }
    return ordered;
  }, [liveVms, missions]);

  const editing = editingId ? (profiles.find((p) => p.id === editingId) ?? null) : null;
  // why: a profile deleted elsewhere while its dialog is open must not turn the dialog into "add a new one"
  const editingGone = editingId !== null && editing === null;

  useEffect(() => {
    if (modalOpen && editingGone) {
      setModalOpen(false);
    }
  }, [modalOpen, editingGone]);

  async function handleRefresh() {
    setRefreshing(true);
    try {
      await onRefresh();
      setNowSecs(Date.now() / 1000);
    } finally {
      setRefreshing(false);
    }
  }

  function openCreate() {
    setEditingId(null);
    setModalOpen(true);
  }

  function openEdit(profile: SandboxProfile) {
    setEditingId(profile.id);
    setModalOpen(true);
  }

  return (
    <div className="sp-stack" data-settings-section="sandboxes">
      <div className="sp-header sp-header-row">
        <div>
          <h1 className="sp-title">Sandboxes</h1>
          <p className="sp-subtitle">
            Run Captains and crewmates inside MicroVMs instead of on this machine.
          </p>
        </div>
        <div className="sp-header-actions">
          <button
            type="button"
            className="btn-pill btn-pill-ghost"
            disabled={refreshing}
            onClick={() => void handleRefresh()}
          >
            {refreshing ? "Refreshing..." : "↻ Refresh"}
          </button>
          <button
            type="button"
            className="btn-pill btn-pill-accent"
            data-action="add-sandbox-profile"
            onClick={openCreate}
          >
            + Add Sandbox Profile
          </button>
        </div>
      </div>

      {loadError && <SandboxErrorBanner error={loadError} />}

      <section className="sp-section" aria-label="Sandbox profiles">
        <div className="sp-sec-head">
          <div>
            <div className="sp-sec-label">
              Profiles <span className="sub-count-pill mono">{profiles.length}</span>
            </div>
            <p className="sp-sec-hint">
              A profile says which backend to use and how to reach it. Assign one to a project, a
              Captain or a crewmate; the nearest one applies, and with none an agent runs on the
              Helmroom host.
            </p>
          </div>
        </div>
        <div className="sp-list-stack">
          {profiles.length === 0 ? (
            <div className="sp-card sp-empty sbx-empty-card">
              <SandboxIcon size={16} className="sbx-empty-icon" />
              <span>
                {loaded || loadError
                  ? "No sandbox profiles yet. Every agent runs on the Helmroom host. Add a profile to run agents in a MicroVM."
                  : "Loading sandbox profiles..."}
              </span>
            </div>
          ) : (
            profiles.map((profile) => (
              <SandboxProfileCard
                key={profile.id}
                profile={profile}
                kinds={kinds}
                client={client}
                projects={projects}
                missions={missions}
                workers={allWorkers}
                instances={instances}
                nowSecs={nowSecs}
                onEdit={openEdit}
                onChanged={onRefresh}
              />
            ))
          )}
        </div>
      </section>

      <section className="sp-section" aria-label="Active sandbox VMs">
        <div className="sp-sec-head">
          <div>
            <div className="sp-sec-label">
              Active Sandbox VMs <span className="sub-count-pill mono">{liveVms.length}</span>
            </div>
            <p className="sp-sec-hint">
              Every VM Helmroom started, across all Captains. A VM is created on an agent&apos;s
              first turn and reused after that.
            </p>
          </div>
        </div>
        {vmGroups.length === 0 ? (
          <div className="sp-card sp-empty">
            {profiles.length === 0
              ? "No VMs. They appear here once an agent with a sandbox profile takes a turn."
              : "No VMs are running. One starts on the next turn of an agent that has a sandbox profile."}
          </div>
        ) : (
          <div className="sbx-fleet">
            {vmGroups.map((group) => {
              const mission = missions.find((m) => m.id === group.missionId) ?? null;
              const project = mission?.project_id
                ? (projects.find((p) => p.id === mission.project_id) ?? null)
                : null;
              const crew = workersByMission.get(group.missionId) ?? [];
              return (
                <div key={group.missionId} className="sbx-fleet-group" data-sandbox-mission={group.missionId}>
                  <div className="sbx-fleet-group-head">
                    <span className="sbx-fleet-group-title">
                      {mission ? `Captain ${mission.captain_name}` : "Captain no longer listed"}
                    </span>
                    <span className="sbx-fleet-group-sub">
                      {project ? project.name : mission ? "No project" : group.missionId}
                    </span>
                    <span className="sub-count-pill mono">{group.vms.length}</span>
                  </div>
                  <div className="sbx-vm-list">
                    {group.vms.map((vm) => (
                      <SandboxInstanceCard
                        key={vm.id}
                        instance={vm}
                        profiles={profiles}
                        kinds={kinds}
                        client={client}
                        ownerLabel={sandboxOwnerLabel(vm, mission, crew, profiles)}
                        onChanged={onRefresh}
                      />
                    ))}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>

      {modalOpen && !editingGone && (
        <SandboxProfileModal
          key={editingId ?? "new"}
          editing={editing}
          kinds={kinds}
          client={client}
          onClose={() => setModalOpen(false)}
          onSaved={onRefresh}
        />
      )}
    </div>
  );
}
