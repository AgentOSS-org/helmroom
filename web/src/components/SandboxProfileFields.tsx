import { useState, type ReactNode } from "react";
import type { SandboxKindInfo, SandboxProfile, SandboxProviderDetection } from "../api/types";
import {
  SANDBOX_CUSTOM_CLI_PREFIX,
  parseSandboxExtraConfig,
  readSandboxNativeSettings,
  sandboxCapabilitiesForKind,
  sandboxExtraConfigKeys,
  sandboxRackbayCpuClass,
  sandboxRackbayCpuSetting,
  sandboxSecretIntent,
  writeSandboxNativeSettings,
  type SandboxNativeSettings,
  type SandboxProfileFormErrors,
  type SandboxProfileFormValues,
  type SandboxSpritesApiVersion,
} from "../utils/sandboxes";
import {
  SANDBOX_BOAT_SIZES,
  autoSandboxProfileName,
  resolveSandboxBoatSize,
  sandboxCliDisplayName,
  sandboxCredentialCopy,
  sandboxCredentialEnvVar,
  sandboxCredentialNoun,
  sandboxDurationField,
  sandboxDurationPresets,
  sandboxDurationSelected,
  sandboxEnvCredentialReady,
  sandboxExtraSettingError,
  sandboxKindNeedsSecret,
  sandboxKindSettings,
  sandboxTopologyChoiceLabel,
  type SandboxDurationPresetId,
} from "../utils/sandboxOnboarding";
import { SandboxCheckGlyph } from "./SandboxProviderGallery";
import { SandboxInlineText } from "./SandboxProviderIcons";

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

interface PillOption<T extends string> {
  readonly value: T;
  readonly label: string;
  readonly title?: string | undefined;
}

function ChoicePills<T extends string>({
  id,
  label,
  options,
  value,
  onChoose,
  hint,
}: {
  readonly id: string;
  readonly label: string;
  readonly options: readonly PillOption<T>[];
  readonly value: T;
  readonly onChoose: (value: T) => void;
  readonly hint?: ReactNode;
}) {
  return (
    <div className="m-field">
      <span className="m-label" id={`${id}-label`}>
        {label}
      </span>
      <div className="sbx-pills" role="group" aria-labelledby={`${id}-label`} data-sandbox-pills={id}>
        {options.map((option) => (
          <button
            key={option.value}
            type="button"
            className={`sbx-pill ${option.value === value ? "sbx-pill-on" : ""}`}
            aria-pressed={option.value === value}
            title={option.title}
            data-sandbox-choice={option.value}
            onClick={() => onChoose(option.value)}
          >
            {option.label}
          </button>
        ))}
      </div>
      {hint && <span className="m-hint">{hint}</span>}
    </div>
  );
}

function DurationPills({
  id,
  label,
  presetId,
  value,
  onChange,
  hint,
  clearable = false,
}: {
  readonly id: string;
  readonly label: string;
  readonly presetId: SandboxDurationPresetId;
  /** The form field, in seconds as text; empty for no time. */
  readonly value: string;
  readonly onChange: (next: string) => void;
  readonly hint?: ReactNode;
  /** Choosing the selected pill again clears it. For a control with no pill that means "none". */
  readonly clearable?: boolean;
}) {
  const presets = sandboxDurationPresets(presetId, value);
  return (
    <div className="m-field">
      <span className="m-label" id={`${id}-label`}>
        {label}
      </span>
      <div className="sbx-pills" role="group" aria-labelledby={`${id}-label`} data-sandbox-pills={id}>
        {presets.map((preset) => {
          const selected = sandboxDurationSelected(preset, value);
          return (
            <button
              key={preset.secs ?? "none"}
              type="button"
              className={`sbx-pill ${selected ? "sbx-pill-on" : ""}`}
              aria-pressed={selected}
              data-sandbox-choice={preset.secs ?? "none"}
              onClick={() => onChange(clearable && selected ? "" : sandboxDurationField(preset))}
            >
              {preset.label}
            </button>
          );
        })}
      </div>
      {hint && <span className="m-hint">{hint}</span>}
    </div>
  );
}

function Disclosure({
  id,
  label,
  open,
  onToggle,
  note,
  children,
}: {
  readonly id: string;
  readonly label: string;
  readonly open: boolean;
  readonly onToggle: () => void;
  /** A few words shown next to the label while it is closed. */
  readonly note?: string | undefined;
  readonly children: ReactNode;
}) {
  return (
    <div className="sbx-advanced" data-sandbox-disclosure={id}>
      <button
        type="button"
        className="sbx-advanced-toggle"
        aria-expanded={open}
        aria-controls={`${id}-body`}
        onClick={onToggle}
      >
        <span className="sbx-advanced-caret" aria-hidden="true">
          {open ? "▾" : "▸"}
        </span>
        {label}
        {note && !open && <span className="sub-count-pill">{note}</span>}
      </button>
      {open && (
        <div id={`${id}-body`} className="sbx-advanced-body">
          {children}
        </div>
      )}
    </div>
  );
}

/**
 * The text box of one driver setting.
 *
 * A setting is stored trimmed, so the box shows what was typed for as long as that is the stored text with
 * spaces around it. Showing the stored text itself would drop a space typed in the middle of a path before the
 * next letter arrived.
 */
function SettingTextInput({
  id,
  value,
  onChange,
  placeholder,
  error,
}: {
  readonly id: string;
  /** The setting as stored. */
  readonly value: string;
  readonly onChange: (next: string) => void;
  readonly placeholder: string;
  readonly error: string | undefined;
}) {
  const [typed, setTyped] = useState(value);
  return (
    <input
      id={id}
      className={inputClass("m-input mono", error)}
      value={typed.trim() === value ? typed : value}
      onChange={(e) => {
        setTyped(e.target.value);
        onChange(e.target.value);
      }}
      placeholder={placeholder}
      autoComplete="off"
      spellCheck={false}
    />
  );
}

interface CredentialFieldProps {
  readonly form: SandboxProfileFormValues;
  readonly errors: SandboxProfileFormErrors;
  readonly patch: (next: Partial<SandboxProfileFormValues>) => void;
  readonly kinds: readonly SandboxKindInfo[];
  readonly detection: SandboxProviderDetection | null;
  readonly hasStoredSecret: boolean;
  /** The person asked to type a credential in place of the one the daemon already has. */
  readonly typing: boolean;
  readonly onTyping: (typing: boolean) => void;
  readonly autoFocus?: boolean;
}

/**
 * The credential of a profile, asked for only when the daemon has none.
 *
 * A credential the daemon already holds, in its environment or stored with the profile, is shown as one line
 * with the way to change it. Nothing here ever reads a credential back: the field is write-only.
 */
function CredentialField({
  form,
  errors,
  patch,
  kinds,
  detection,
  hasStoredSecret,
  typing,
  onTyping,
  autoFocus = false,
}: CredentialFieldProps) {
  const copy = sandboxCredentialCopy(form.kind);
  const noun = sandboxCredentialNoun(form.kind);
  const shortNoun = noun === "API key" ? "key" : "token";
  const intent = sandboxSecretIntent(form, hasStoredSecret);
  const envReady = sandboxEnvCredentialReady(form, detection);
  const envVar = sandboxCredentialEnvVar(form, kinds, detection);
  const typed = form.secretValue.length > 0;
  const ownVariable = form.authEnvVar.trim();
  // why: the host reports only each kind's usual variable, so one of the person's own choosing is taken on trust
  const readsOwnVariable = ownVariable.length > 0 && ownVariable !== detection?.auth_env_var;
  const optional = !sandboxKindNeedsSecret(form.kind) || readsOwnVariable;

  let face: "clear" | "stored" | "env" | "input" = "input";
  if (intent === "clear") {
    face = "clear";
  } else if (!typing && !typed && hasStoredSecret) {
    face = "stored";
  } else if (!typing && !typed && envReady) {
    face = "env";
  }

  function stopTyping() {
    onTyping(false);
    patch({ secretValue: "" });
  }

  let inputHint: ReactNode = <SandboxInlineText text={copy.helper} />;
  if (hasStoredSecret) {
    inputHint = (
      <>
        Replaces the stored {noun} when you save.{" "}
        <button type="button" className="sbx-link-btn" onClick={stopTyping}>
          Keep the stored {shortNoun}
        </button>
      </>
    );
  } else if (envReady) {
    inputHint = (
      <>
        Stored encrypted with this profile.{" "}
        <button type="button" className="sbx-link-btn" onClick={stopTyping}>
          Use {envVar} instead
        </button>
      </>
    );
  } else if ((detection === null || readsOwnVariable) && envVar) {
    inputHint = (
      <>
        <SandboxInlineText text={copy.helper} /> Left empty, the daemon reads{" "}
        <code className="sbx-code">{envVar}</code> from its environment.
      </>
    );
  }

  return (
    <div className="m-field" data-sandbox-secret={face}>
      {face === "input" ? (
        <label htmlFor="sbx-secret" className="m-label">
          {copy.label}
          {optional && <span className="m-opt"> (optional)</span>}
        </label>
      ) : (
        <span className="m-label">{copy.label}</span>
      )}

      {face === "clear" && (
        <div className="sbx-cred sbx-cred-warn">
          <span className="sbx-cred-text">
            The stored {noun} is removed when you save.
            {envVar && (
              <>
                {" "}
                The daemon then reads it from <code className="sbx-code">{envVar}</code>.
              </>
            )}
          </span>
          <button
            type="button"
            // why: there is no box to type in here, so a refused test moves to the button that takes the removal back
            id="sbx-secret"
            className="btn-pill btn-pill-subtle"
            onClick={() => patch({ clearSecret: false })}
          >
            Keep stored {shortNoun}
          </button>
        </div>
      )}

      {face === "stored" && (
        <div className="sbx-cred sbx-cred-ok">
          <span className="sbx-cred-mark">
            <SandboxCheckGlyph />
          </span>
          <span className="sbx-cred-text">
            {noun === "API key" ? "API key" : "Token"} stored encrypted. It is never shown again.
          </span>
          <span className="sbx-cred-actions">
            <button
              type="button"
              className="btn-pill btn-pill-subtle"
              data-action="replace-sandbox-secret"
              onClick={() => onTyping(true)}
            >
              Replace
            </button>
            <button
              type="button"
              className="btn-pill btn-pill-subtle btn-pill-danger-subtle"
              data-action="clear-sandbox-secret"
              onClick={() => patch({ secretValue: "", clearSecret: true })}
            >
              Remove
            </button>
          </span>
        </div>
      )}

      {face === "env" && (
        <div className="sbx-cred sbx-cred-ok">
          <span className="sbx-cred-mark">
            <SandboxCheckGlyph />
          </span>
          <span className="sbx-cred-text">
            Using <code className="sbx-code">{envVar}</code> from daemon environment
          </span>
          <button
            type="button"
            className="btn-pill btn-pill-subtle"
            data-action="type-sandbox-secret"
            onClick={() => onTyping(true)}
          >
            Use a different {shortNoun}
          </button>
        </div>
      )}

      {face === "input" && (
        <input
          id="sbx-secret"
          type="password"
          className={inputClass("m-input mono", errors.secretValue)}
          value={form.secretValue}
          // why: typing a new credential replaces the stored one, so it also withdraws a pending removal
          onChange={(e) => patch({ secretValue: e.target.value, clearSecret: false })}
          placeholder={copy.placeholder}
          autoComplete="new-password"
          spellCheck={false}
          autoFocus={autoFocus || typing}
        />
      )}

      {errors.secretValue ? (
        <span className="sbx-field-error" role="alert">
          {errors.secretValue}
        </span>
      ) : (
        face === "input" && <span className="m-hint">{inputHint}</span>
      )}
    </div>
  );
}

const TOPOLOGIES = ["shared_captain", "isolated_per_agent"] as const;

const SPRITES_API_VERSIONS: readonly PillOption<SandboxSpritesApiVersion>[] = [
  { value: "auto", label: "Auto", title: "Ask each sprite which generation it is." },
  { value: "1", label: "v1", title: "Hold every sprite of this profile to Sprites 1." },
  { value: "2", label: "v2", title: "Hold every sprite of this profile to Sprites 2." },
];

export interface SandboxProfileFieldsProps {
  readonly form: SandboxProfileFormValues;
  /** The mistakes to show; empty until a save was refused. */
  readonly errors: SandboxProfileFormErrors;
  readonly patch: (next: Partial<SandboxProfileFormValues>) => void;
  readonly kinds: readonly SandboxKindInfo[];
  readonly profiles: readonly SandboxProfile[];
  /** What the host has for this kind; null while that is not known. */
  readonly detection: SandboxProviderDetection | null;
  /** The profile being changed; null while a new one is set up. */
  readonly editing: SandboxProfile | null;
  readonly moreOpen: boolean;
  readonly onToggleMore: () => void;
  readonly advancedOpen: boolean;
  readonly onToggleAdvanced: () => void;
  /** A control tried to change a driver setting while the settings are not valid JSON. */
  readonly onExtraBlocked: () => void;
}

/**
 * The form of one provider: the few things that provider needs up front, and the rest under More options.
 *
 * Every control writes a plain profile field or one driver setting. Driver settings live in the form's
 * `extraConfigJson` and are changed key by key, so a setting this form has no control for is never lost.
 */
export function SandboxProfileFields({
  form,
  errors,
  patch,
  kinds,
  profiles,
  detection,
  editing,
  moreOpen,
  onToggleMore,
  advancedOpen,
  onToggleAdvanced,
  onExtraBlocked,
}: SandboxProfileFieldsProps) {
  const [typingDriver, setTypingDriver] = useState(false);
  // why: boxd shows its token up front or under More options, and moving between the two must not forget that the person asked to replace it
  const [typingSecret, setTypingSecret] = useState(false);
  const kind = form.kind;
  const kindInfo = kinds.find((k) => k.kind === kind);
  const native = readSandboxNativeSettings(form.extraConfigJson);
  const uses = sandboxKindSettings(kind, form.extraConfigJson);
  const hasStoredSecret = Boolean(editing?.has_secret);
  const isEdit = editing !== null;
  const autoName = autoSandboxProfileName(kind, form.cliCommand, profiles);
  const canFork = sandboxCapabilitiesForKind(kind, kinds).fork;
  const defaultEndpoint = kindInfo?.default_endpoint_url ?? "";

  function setNative(
    change: Partial<SandboxNativeSettings>,
    also: Partial<SandboxProfileFormValues> = {},
  ) {
    // why: a setting is changed inside the JSON text, and text that is not valid JSON has no setting to change; the fields that go with the setting stay as they are too, and the text is shown with its mistake
    if (parseSandboxExtraConfig(form.extraConfigJson) === null) {
      onExtraBlocked();
      return;
    }
    patch({
      ...also,
      extraConfigJson: writeSandboxNativeSettings(kind, form.extraConfigJson, change),
    });
  }

  function extraError(key: string): string | undefined {
    return sandboxExtraSettingError(errors.extraConfigJson, key);
  }

  const credentialField = (autoFocus: boolean) => (
    <CredentialField
      form={form}
      errors={errors}
      patch={patch}
      kinds={kinds}
      detection={detection}
      hasStoredSecret={hasStoredSecret}
      typing={typingSecret}
      onTyping={setTypingSecret}
      autoFocus={autoFocus}
    />
  );

  const nameField = (
    <FormField
      id="sbx-name"
      label="Profile name"
      required={isEdit}
      error={errors.name}
      hint={isEdit ? undefined : `Left empty, the profile is called ${autoName}.`}
    >
      <input
        id="sbx-name"
        className={inputClass("m-input", errors.name)}
        value={form.name}
        onChange={(e) => patch({ name: e.target.value })}
        placeholder={isEdit ? "" : autoName}
        autoComplete="off"
      />
    </FormField>
  );

  function imageField(label: string, placeholder: string, hint?: ReactNode) {
    return (
      <FormField id="sbx-image" label={label} optional error={errors.defaultImage} hint={hint}>
        <input
          id="sbx-image"
          className={inputClass("m-input mono", errors.defaultImage)}
          value={form.defaultImage}
          onChange={(e) => patch({ defaultImage: e.target.value })}
          placeholder={placeholder}
          autoComplete="off"
          spellCheck={false}
        />
      </FormField>
    );
  }

  function setVcpu(value: string) {
    // why: a dedicated Rackbay class names its core count, so it follows the vCPU field instead of drifting from it
    if (kind === "rackbay" && sandboxRackbayCpuClass(native.rackbayCpu) === "dedicated") {
      setNative({ rackbayCpu: sandboxRackbayCpuSetting("dedicated", value) }, { vcpu: value });
      return;
    }
    patch({ vcpu: value });
  }

  /** The size of a new VM. The disk has a box where the provider can be told one, and for as long as one is set. */
  function sizeFields(vcpuPlaceholder = "Default") {
    // why: a size that is stored stays in view, so it can be taken out and never hides a mistake in it
    const showDisk = uses.disk || form.diskGib.trim().length > 0;
    return (
      <div className={showDisk ? "m-grid-3" : "m-grid-2"}>
        <FormField id="sbx-vcpu" label="vCPU" error={errors.vcpu}>
          <input
            id="sbx-vcpu"
            className={inputClass("m-input mono", errors.vcpu)}
            inputMode="numeric"
            value={form.vcpu}
            onChange={(e) => setVcpu(e.target.value)}
            placeholder={vcpuPlaceholder}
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
        {showDisk && (
          <FormField
            id="sbx-disk"
            label="Disk (GiB)"
            error={errors.diskGib}
            hint={uses.disk ? undefined : "Not passed on to this provider."}
          >
            <input
              id="sbx-disk"
              className={inputClass("m-input mono", errors.diskGib)}
              inputMode="numeric"
              value={form.diskGib}
              onChange={(e) => patch({ diskGib: e.target.value })}
              placeholder="Default"
            />
          </FormField>
        )}
      </div>
    );
  }

  const topologyField = (
    <div className="m-field">
      <span className="m-label" id="sbx-topology-label">
        Topology
      </span>
      <div className="seg-control" role="group" aria-labelledby="sbx-topology-label">
        {TOPOLOGIES.map((topology) => (
          <button
            key={topology}
            type="button"
            className={`seg-btn ${form.topology === topology ? "seg-btn-active" : ""}`}
            aria-pressed={form.topology === topology}
            data-sandbox-topology={topology}
            onClick={() => patch({ topology })}
          >
            {sandboxTopologyChoiceLabel(topology, kind, kinds)}
          </button>
        ))}
      </div>
      <span className="m-hint">
        {form.topology === "shared_captain"
          ? "One VM per Captain. The Captain and all of its crewmates run in it and share its files."
          : canFork
            ? "One VM per agent. A crewmate's VM starts as a fork of its parent's VM."
            : "One VM per agent. This provider cannot fork, so each VM starts fresh from the profile's image."}
      </span>
    </div>
  );

  const networkToggle = (
    <label className="toggle-card">
      <div className="toggle-copy">
        <span className="toggle-title">No outbound network</span>
        <span className="toggle-sub">Ask the provider for a VM with no outbound network.</span>
      </div>
      <input
        type="checkbox"
        className="toggle-check"
        checked={form.networkIsolated}
        onChange={(e) => patch({ networkIsolated: e.target.checked })}
      />
    </label>
  );

  function endpointField(
    label: string,
    placeholder: string,
    hint: ReactNode,
    required = false,
    autoFocus = false,
  ) {
    return (
      <FormField
        id="sbx-endpoint"
        label={label}
        required={required}
        optional={!required}
        error={errors.endpointUrl}
        hint={hint}
      >
        <input
          id="sbx-endpoint"
          className={inputClass("m-input mono", errors.endpointUrl)}
          value={form.endpointUrl}
          onChange={(e) => patch({ endpointUrl: e.target.value })}
          placeholder={placeholder}
          autoComplete="off"
          spellCheck={false}
          autoFocus={autoFocus}
        />
      </FormField>
    );
  }

  const callbackField = (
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
  );

  const cliDefaultToggle = (
    <label className="toggle-card">
      <div className="toggle-copy">
        <span className="toggle-title">CLI default</span>
        <span className="toggle-sub">
          The profile <span className="mono">--sandbox default</span> resolves to in the helmroom
          CLI. It is not applied to anything by itself.
        </span>
      </div>
      <input
        type="checkbox"
        className="toggle-check"
        checked={form.isDefault}
        onChange={(e) => patch({ isDefault: e.target.checked })}
      />
    </label>
  );

  const envVarField = (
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
        placeholder={kindInfo?.default_auth_env_var || detection?.auth_env_var || "RACKBAY_TOKEN"}
        autoComplete="off"
        spellCheck={false}
      />
    </FormField>
  );

  function extraTextField(
    id: string,
    label: string,
    settingKey: string,
    value: string,
    onChange: (next: string) => void,
    placeholder: string,
    hint?: ReactNode,
  ) {
    const error = extraError(settingKey);
    return (
      <FormField id={id} label={label} optional error={error} hint={hint}>
        <SettingTextInput
          id={id}
          value={value}
          onChange={onChange}
          placeholder={placeholder}
          error={error}
        />
      </FormField>
    );
  }

  const idlePills = (
    <DurationPills
      id="sbx-idle"
      label="Pause when idle"
      presetId="idle_pause"
      value={form.idlePauseSecs}
      onChange={(next) => patch({ idlePauseSecs: next })}
      hint="The provider stops an idle VM after this long. The next turn wakes it."
    />
  );

  const ttlPills = (
    <DurationPills
      id="sbx-ttl"
      label="End after"
      presetId="ttl"
      value={form.ttlSecs}
      onChange={(next) => patch({ ttlSecs: next })}
      hint="The provider ends a VM this long after it started."
    />
  );

  const advancedJson = isEdit && kind !== "local" && (
    <Disclosure
      id="sbx-advanced-json"
      label="Advanced JSON overrides"
      open={advancedOpen}
      onToggle={onToggleAdvanced}
    >
      <FormField
        id="sbx-extra"
        label="Driver settings (JSON object)"
        optional
        error={errors.extraConfigJson}
        hint={
          <>
            The same settings the controls above write, plus the ones they have no control for.
            Keys this provider reads:{" "}
            <span className="mono">{sandboxExtraConfigKeys(kind).join(", ")}</span>.
          </>
        }
      >
        <textarea
          id="sbx-extra"
          className={inputClass("m-textarea mono", errors.extraConfigJson)}
          rows={4}
          value={form.extraConfigJson}
          onChange={(e) => patch({ extraConfigJson: e.target.value })}
          placeholder={`{"workspace_dir": "${kindInfo?.default_workspace_dir || "/workspace"}"}`}
          spellCheck={false}
        />
      </FormField>
    </Disclosure>
  );

  function more(children: ReactNode) {
    return (
      <Disclosure id="sbx-more" label="More options" open={moreOpen} onToggle={onToggleMore}>
        {!isEdit && nameField}
        {children}
        {advancedJson}
      </Disclosure>
    );
  }

  const endpointRules = "https only, except http to 127.0.0.1, [::1] or localhost.";

  if (kind === "local") {
    return (
      <>
        {nameField}
        <p className="sbx-form-lead">
          No VM. An agent with this profile runs on this machine, even when its project or Captain
          has a sandbox.
        </p>
        {isEdit && cliDefaultToggle}
      </>
    );
  }

  if (kind === "boat") {
    const size = resolveSandboxBoatSize(form);
    const unknownType = native.boatType.length > 0 && size === null;
    return (
      <>
        {isEdit && nameField}
        {credentialField(!isEdit)}
        <div className="m-field">
          <span className="m-label" id="sbx-size-label">
            Machine size
          </span>
          <div className="sbx-size-grid" role="group" aria-labelledby="sbx-size-label">
            {SANDBOX_BOAT_SIZES.map((option) => {
              const selected = size?.type === option.type;
              return (
                <button
                  key={option.type}
                  type="button"
                  className={`sbx-size-card ${selected ? "sbx-size-card-on" : ""}`}
                  aria-pressed={selected}
                  data-sandbox-size={option.type}
                  // why: the machine type alone decides the size, so numbers left over from before are dropped with it
                  onClick={() => setNative({ boatType: option.type }, { vcpu: "", memoryMib: "" })}
                >
                  <span className="sbx-size-name">{option.label}</span>
                  <span className="sbx-size-spec">{option.spec}</span>
                </button>
              );
            })}
          </div>
          {unknownType && (
            <span className="m-hint">
              This profile asks boat for the machine type{" "}
              <code className="sbx-code">{native.boatType}</code>. Pick a size to replace it.
            </span>
          )}
          {!unknownType && size === null && (
            <span className="m-hint">No size is set, so boat uses its own default.</span>
          )}
        </div>
        <DurationPills
          id="sbx-ttl"
          label="Auto-stop"
          presetId="boat_auto_stop"
          value={form.ttlSecs}
          onChange={(next) => patch({ ttlSecs: next })}
        />
        {more(
          <>
            {imageField(
              "Starting snapshot",
              "boat's base image",
              "A boat snapshot new sandboxes start from.",
            )}
            {topologyField}
            {networkToggle}
            {endpointField(
              "Custom API URL",
              defaultEndpoint || "https://boat.dev/api/v1",
              `Leave empty for boat's own API. ${endpointRules}`,
            )}
            {callbackField}
            {envVarField}
            {cliDefaultToggle}
          </>,
        )}
      </>
    );
  }

  if (kind === "boxd") {
    const ownProgram = form.cliCommand.trim();
    const cliMissing = detection !== null && !detection.cli_installed;
    // why: with no boxd program to sign in with, a token is the only way in, so its field moves up beside the notice
    const tokenUpFront = cliMissing && ownProgram.length === 0;
    let notice: ReactNode;
    if (ownProgram.length > 0) {
      notice = (
        <div className="sbx-cred" data-sandbox-cli="custom">
          <span className="sbx-cred-text">
            Helmroom runs <code className="sbx-code">{ownProgram}</code> on this machine and uses
            its sign-in.
          </span>
        </div>
      );
    } else if (detection === null) {
      notice = (
        <div className="sbx-cred" data-sandbox-cli="unknown">
          <span className="sbx-cred-text">
            Helmroom runs the <code className="sbx-code">boxd</code> CLI on this machine and uses
            its sign-in.
          </span>
        </div>
      );
    } else if (detection.cli_installed) {
      notice = (
        <div className="sbx-cred sbx-cred-ok" data-sandbox-cli="found">
          <span className="sbx-cred-mark">
            <SandboxCheckGlyph />
          </span>
          <span className="sbx-cred-text">boxd CLI detected — uses your local boxd sign-in</span>
        </div>
      );
    } else {
      notice = (
        <div className="sbx-cred sbx-cred-warn" data-sandbox-cli="missing">
          <span className="sbx-cred-text">
            boxd CLI not found on PATH — install boxd and run{" "}
            <code className="sbx-code">boxd login</code>, or paste a token below
          </span>
        </div>
      );
    }
    return (
      <>
        {isEdit && nameField}
        {notice}
        {tokenUpFront && credentialField(false)}
        {extraTextField(
          "sbx-region",
          "Region",
          "region",
          native.boxdRegion,
          (next) => setNative({ boxdRegion: next }),
          "boxd's default region",
        )}
        {more(
          <>
            {!tokenUpFront && credentialField(false)}
            {envVarField}
            {sizeFields()}
            {imageField("Starting snapshot", "boxd's base image")}
            {idlePills}
            {ttlPills}
            {topologyField}
            {networkToggle}
            <FormField
              id="sbx-cli"
              label="Custom CLI path"
              optional
              error={errors.cliCommand}
              hint="One program name or absolute path on this machine, with no arguments. Empty runs boxd from the daemon's PATH."
            >
              <input
                id="sbx-cli"
                className={inputClass("m-input mono", errors.cliCommand)}
                value={form.cliCommand}
                onChange={(e) => patch({ cliCommand: e.target.value })}
                placeholder="boxd"
                autoComplete="off"
                spellCheck={false}
              />
            </FormField>
            {endpointField(
              "Custom endpoint",
              "boxd's own address",
              `Leave empty for the address boxd itself uses. ${endpointRules}`,
            )}
            {callbackField}
            {cliDefaultToggle}
          </>,
        )}
      </>
    );
  }

  if (kind === "e2b") {
    const idleSet = form.idlePauseSecs.trim().length > 0;
    return (
      <>
        {isEdit && nameField}
        {credentialField(!isEdit)}
        <div className="m-grid-2 sbx-pair">
          {imageField("Template", "base")}
          <DurationPills
            id="sbx-ttl"
            label="Lifetime"
            presetId="e2b_lifetime"
            value={form.ttlSecs}
            onChange={(next) => patch({ ttlSecs: next })}
            clearable
            hint={
              idleSet
                ? "Not used while an idle pause is set under More options."
                : "E2B ends a sandbox this long after it starts. With none chosen: one hour after its last command."
            }
          />
        </div>
        {more(
          <>
            {extraTextField(
              "sbx-e2b-user",
              "Guest user",
              "user",
              native.e2bUser,
              (next) => setNative({ e2bUser: next }),
              "user",
              "The user commands run as inside the sandbox.",
            )}
            {sizeFields()}
            <DurationPills
              id="sbx-idle"
              label="Pause when idle"
              presetId="e2b_idle_pause"
              value={form.idlePauseSecs}
              onChange={(next) => patch({ idlePauseSecs: next })}
              hint="E2B pauses the sandbox after this long without a command, in place of the lifetime above."
            />
            {topologyField}
            {networkToggle}
            {endpointField(
              "Custom endpoint",
              defaultEndpoint || "https://api.e2b.app",
              `Leave empty for E2B's own API. ${endpointRules}`,
            )}
            {extraTextField(
              "sbx-envd-url",
              "envd URL",
              "envd_url",
              native.e2bEnvdUrl,
              (next) => setNative({ e2bEnvdUrl: next }),
              "From the sandbox's own address",
              "Where the daemon inside a sandbox is reached. Only for a self-hosted E2B.",
            )}
            {callbackField}
            {envVarField}
            {cliDefaultToggle}
          </>,
        )}
      </>
    );
  }

  if (kind === "daytona") {
    return (
      <>
        {isEdit && nameField}
        {credentialField(!isEdit)}
        <div className="m-grid-2 sbx-pair">
          {imageField("Image / Snapshot", "Daytona's default")}
          <DurationPills
            id="sbx-idle"
            label="Auto-stop"
            presetId="daytona_auto_stop"
            value={form.idlePauseSecs}
            onChange={(next) => patch({ idlePauseSecs: next })}
            hint="Daytona stops an idle sandbox after this long."
          />
        </div>
        {more(
          <>
            {sizeFields()}
            {ttlPills}
            {topologyField}
            {networkToggle}
            {endpointField(
              "Self-hosted API URL",
              defaultEndpoint || "https://app.daytona.io/api",
              `Leave empty for Daytona's cloud. ${endpointRules}`,
            )}
            {extraTextField(
              "sbx-toolbox-url",
              "Toolbox URL",
              "toolbox_url",
              native.daytonaToolboxUrl,
              (next) => setNative({ daytonaToolboxUrl: next }),
              "From the Daytona API",
              "Where a sandbox's toolbox is reached. Only when your Daytona does not report it.",
            )}
            {callbackField}
            {envVarField}
            {cliDefaultToggle}
          </>,
        )}
      </>
    );
  }

  if (kind === "fly_sprites") {
    const apiVersion = native.spritesApiVersion;
    // why: Sprites uses these only for a profile held to v2, and they stay in view for as long as one is set, so a value never hides with a mistake in it
    const sprites2Set = [
      form.defaultImage,
      form.vcpu,
      form.memoryMib,
      form.diskGib,
      form.idlePauseSecs,
    ].some((value) => value.trim().length > 0);
    return (
      <>
        {isEdit && nameField}
        {credentialField(!isEdit)}
        <p className="sbx-form-lead">Sprites sleep automatically and wake on the next command.</p>
        {more(
          <>
            <ChoicePills
              id="sbx-api-version"
              label="API version"
              options={
                apiVersion === "other"
                  ? [
                      ...SPRITES_API_VERSIONS,
                      {
                        value: "other",
                        label: "As set",
                        title: "A version this console does not know, set in the JSON overrides.",
                      },
                    ]
                  : SPRITES_API_VERSIONS
              }
              value={apiVersion}
              onChoose={(next) => {
                if (next !== "other") {
                  setNative({ spritesApiVersion: next });
                }
              }}
              hint="Auto asks each sprite which generation it is. Only v2 takes an image, a size and an idle time from a profile."
            />
            {(uses.image || sprites2Set) && (
              <>
                {!uses.image && (
                  <p className="sbx-form-lead">
                    Sprites uses the image, size and idle time below only while the profile is held
                    to v2.
                  </p>
                )}
                {imageField("Image", "The default image of your Sprites account")}
                {sizeFields()}
                <DurationPills
                  id="sbx-idle"
                  label="Sleep when idle"
                  presetId="sprites_idle"
                  value={form.idlePauseSecs}
                  onChange={(next) => patch({ idlePauseSecs: next })}
                  hint="A sprite goes to sleep after this long without a command."
                />
              </>
            )}
            {topologyField}
            {networkToggle}
            {endpointField(
              "Custom endpoint",
              defaultEndpoint || "https://api.sprites.dev/v1",
              `Leave empty for the Sprites API. ${endpointRules}`,
            )}
            {callbackField}
            {envVarField}
            {cliDefaultToggle}
          </>,
        )}
      </>
    );
  }

  if (kind === "rackbay") {
    const cpuClass = sandboxRackbayCpuClass(native.rackbayCpu);
    const dedicatedCores = cpuClass === "dedicated" ? (native.rackbayCpu.split(":")[1] ?? "") : "";
    const cpuOptions: PillOption<string>[] = [
      { value: "shared", label: "Shared", title: "vCPUs shared with other VMs on the rack." },
      { value: "dedicated", label: "Dedicated", title: "Whole cores reserved for the VM." },
    ];
    if (cpuClass === "other") {
      cpuOptions.push({
        value: "other",
        label: native.rackbayCpu,
        title: "A CPU class set in the JSON overrides.",
      });
    }
    return (
      <>
        {isEdit && nameField}
        {endpointField(
          "Rack URL",
          "https://rack.internal:7610",
          `The address of your rack's API. ${endpointRules}`,
          true,
          !isEdit,
        )}
        {credentialField(false)}
        <ChoicePills
          id="sbx-cpu-class"
          label="CPU class"
          options={cpuOptions}
          value={cpuClass}
          onChoose={(next) => {
            // why: choosing the class a profile already has would rewrite a core count that was set by hand
            if (next !== cpuClass && (next === "shared" || next === "dedicated")) {
              setNative({ rackbayCpu: sandboxRackbayCpuSetting(next, form.vcpu) });
            }
          }}
        />
        {sizeFields(dedicatedCores || "Default")}
        {more(
          <>
            {imageField("Image / Snapshot", "The rack's default image")}
            {idlePills}
            {ttlPills}
            {topologyField}
            {networkToggle}
            {callbackField}
            {envVarField}
            {cliDefaultToggle}
          </>,
        )}
      </>
    );
  }

  // custom_cli
  const discovered = detection?.discovered_clis ?? [];
  const chosen = form.cliCommand.trim();
  const ownProgram = chosen.length > 0 && !discovered.includes(chosen);
  const showChips = discovered.length > 0 && !typingDriver && !ownProgram;
  return (
    <>
      {isEdit && nameField}
      {showChips ? (
        <div className="m-field">
          <span className="m-label" id="sbx-driver-label">
            Driver program
            <span className="sbx-req" title="Required">
              {" "}
              *
            </span>
          </span>
          <div
            // why: the chips stand in for the driver input, so they carry its id and a refused save can move to them
            id="sbx-cli"
            tabIndex={-1}
            className="sbx-pills"
            role="group"
            aria-labelledby="sbx-driver-label"
            data-sandbox-pills="sbx-driver"
          >
            {discovered.map((program) => (
              <button
                key={program}
                type="button"
                className={`sbx-pill sbx-pill-mono ${chosen === program ? "sbx-pill-on" : ""}`}
                aria-pressed={chosen === program}
                title={program}
                data-sandbox-choice={program}
                onClick={() => patch({ cliCommand: program })}
              >
                {sandboxCliDisplayName(program)}
              </button>
            ))}
            <button
              type="button"
              className="sbx-pill sbx-pill-quiet"
              data-sandbox-choice="other"
              onClick={() => setTypingDriver(true)}
            >
              Another program…
            </button>
          </div>
          {errors.cliCommand ? (
            <span className="sbx-field-error" role="alert">
              {errors.cliCommand}
            </span>
          ) : (
            <span className="m-hint">Found on the daemon&apos;s PATH.</span>
          )}
        </div>
      ) : (
        <FormField
          id="sbx-cli"
          label="Driver program"
          required
          error={errors.cliCommand}
          hint={
            <>
              A program on the daemon&apos;s PATH named{" "}
              <code className="sbx-code">{SANDBOX_CUSTOM_CLI_PREFIX}&lt;name&gt;</code>, or its
              absolute path. No arguments.
              {discovered.length > 0 && (
                <>
                  {" "}
                  <button
                    type="button"
                    className="sbx-link-btn"
                    onClick={() => {
                      setTypingDriver(false);
                      if (ownProgram) {
                        patch({ cliCommand: "" });
                      }
                    }}
                  >
                    Pick a detected driver
                  </button>
                </>
              )}
            </>
          }
        >
          <input
            id="sbx-cli"
            className={inputClass("m-input mono", errors.cliCommand)}
            value={form.cliCommand}
            onChange={(e) => {
              // why: a box that was emptied is still being typed in, so it does not turn back into the list of found drivers
              setTypingDriver(true);
              patch({ cliCommand: e.target.value });
            }}
            placeholder={`${SANDBOX_CUSTOM_CLI_PREFIX}mycloud`}
            autoComplete="off"
            spellCheck={false}
            autoFocus={!isEdit}
          />
        </FormField>
      )}
      {credentialField(false)}
      {more(
        <>
          <DurationPills
            id="sbx-cli-timeout"
            label="CLI timeout"
            presetId="cli_timeout"
            value={native.cliTimeoutSecs}
            onChange={(next) => setNative({ cliTimeoutSecs: next })}
            hint="How long one call to your driver may take."
          />
          <div className="m-grid-2 sbx-pair">
            {extraTextField(
              "sbx-workspace-dir",
              "Workspace folder",
              "workspace_dir",
              native.workspaceDir,
              (next) => setNative({ workspaceDir: next }),
              kindInfo?.default_workspace_dir || "/workspace",
              "Where the crew's files live inside a VM.",
            )}
            {extraTextField(
              "sbx-state-dir",
              "State folder",
              "state_dir",
              native.stateDir,
              (next) => setNative({ stateDir: next }),
              "/var/lib/helmroom",
              "Where Helmroom keeps its own files inside a VM.",
            )}
          </div>
          {imageField("Image", "Your driver's default")}
          {sizeFields()}
          {idlePills}
          {ttlPills}
          {topologyField}
          {networkToggle}
          {endpointField(
            "Endpoint URL",
            "https://cloud.example.com",
            `Handed to your driver with every call. ${endpointRules}`,
          )}
          {callbackField}
          {envVarField}
          {cliDefaultToggle}
        </>,
      )}
    </>
  );
}
