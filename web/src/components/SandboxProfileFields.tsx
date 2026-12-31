import {
  cloneElement,
  useEffect,
  useRef,
  useState,
  type ReactElement,
  type ReactNode,
  type RefObject,
} from "react";
import type {
  SandboxCliLogins,
  SandboxKindInfo,
  SandboxProfile,
  SandboxProviderDetection,
} from "../api/types";
import {
  SANDBOX_CLI_LOGIN_PROVIDERS,
  SANDBOX_CLI_LOGIN_SYNC_OFF,
  SANDBOX_CUSTOM_CLI_PREFIX,
  parseSandboxExtraConfig,
  readSandboxCliLoginSync,
  readSandboxNativeSettings,
  sandboxCapabilitiesForKind,
  sandboxExtraConfigKeys,
  sandboxRackbayCpuClass,
  sandboxRackbayCpuSetting,
  sandboxSecretIntent,
  toggleSandboxCliLoginProvider,
  writeSandboxCliLoginSync,
  writeSandboxNativeSettings,
  type SandboxCliLoginSync,
  type SandboxNativeSettings,
  type SandboxProfileFormErrors,
  type SandboxProfileFormValues,
  type SandboxSpritesApiVersion,
} from "../utils/sandboxes";
import {
  SANDBOX_BOAT_SIZES,
  SANDBOX_BOXD_INSTALL_COMMAND,
  SANDBOX_CLI_LOGIN_SYNC_HELP,
  SANDBOX_CLI_LOGIN_SYNC_LABEL,
  SANDBOX_BOXD_LOGIN_COMMAND,
  SANDBOX_BOXD_SITE_URL,
  autoSandboxProfileName,
  resolveSandboxBoatSize,
  sandboxCliDisplayName,
  sandboxCliLoginNotes,
  sandboxCliLoginProviderLabel,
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
  type SandboxCredentialCopy,
  type SandboxDurationPresetId,
} from "../utils/sandboxOnboarding";
import { CopyButton } from "./SandboxControlsModal";
import { SandboxCheckGlyph } from "./SandboxProviderGallery";
import { SandboxInlineText } from "./SandboxProviderIcons";

/** What a field tells its input, so the mistake or the hint under it is read out together with it. */
interface FieldAriaProps {
  readonly "aria-invalid"?: true | undefined;
  readonly "aria-describedby"?: string | undefined;
}

/** The text under an input belongs to it: `<id>-error` while there is a mistake, else `<id>-hint`. */
function fieldAria(id: string, error: string | undefined, hasHint: boolean): FieldAriaProps {
  if (error) {
    return { "aria-invalid": true, "aria-describedby": `${id}-error` };
  }
  return hasHint ? { "aria-describedby": `${id}-hint` } : {};
}

/**
 * Keeps the keyboard when one control gives way to another.
 *
 * A button that swaps what is shown is gone once it is pressed, and the keyboard would be left on nothing. After
 * `shown` changes, a keyboard in that state moves to the first control inside the element the returned ref is on.
 */
function useKeyboardHandover<T extends HTMLElement>(shown: string): RefObject<T | null> {
  const ref = useRef<T | null>(null);
  const shownRef = useRef(shown);
  useEffect(() => {
    if (shownRef.current === shown) {
      return;
    }
    shownRef.current = shown;
    const active = document.activeElement;
    if (active === null || active === document.body || !active.isConnected) {
      ref.current?.querySelector<HTMLElement>("input, button")?.focus({ preventScroll: true });
    }
  }, [shown]);
  return ref;
}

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
  /** The one input of the field. It is told which text under it describes it. */
  readonly children: ReactElement<FieldAriaProps>;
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
      {cloneElement(children, fieldAria(id, error, Boolean(hint)))}
      {error ? (
        <span id={`${id}-error`} className="sbx-field-error" role="alert">
          {error}
        </span>
      ) : (
        hint && (
          <span id={`${id}-hint`} className="m-hint">
            {hint}
          </span>
        )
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
      <div
        className="sbx-pills"
        role="group"
        aria-labelledby={`${id}-label`}
        aria-describedby={hint ? `${id}-hint` : undefined}
        data-sandbox-pills={id}
      >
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
      {hint && (
        <span id={`${id}-hint`} className="m-hint">
          {hint}
        </span>
      )}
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
  emptyLabel,
  emptyTitle,
}: {
  readonly id: string;
  readonly label: string;
  readonly presetId: SandboxDurationPresetId;
  /** The form field, in seconds as text; empty for no time. */
  readonly value: string;
  readonly onChange: (next: string) => void;
  /** Says what starts the clock. */
  readonly hint?: ReactNode;
  /** What the provider does with no time set, for a control whose presets all set one. It is shown as a choice of its own. */
  readonly emptyLabel?: string;
  readonly emptyTitle?: string;
}) {
  const listed = sandboxDurationPresets(presetId, value);
  // why: one pill is always the chosen one, so what applies with nothing set is never left to guesswork
  const presets =
    emptyLabel !== undefined && !listed.some((preset) => preset.secs === null)
      ? [{ secs: null, label: emptyLabel }, ...listed]
      : listed;
  return (
    <div className="m-field">
      <span className="m-label" id={`${id}-label`}>
        {label}
      </span>
      <div
        className="sbx-pills"
        role="group"
        aria-labelledby={`${id}-label`}
        aria-describedby={hint ? `${id}-hint` : undefined}
        data-sandbox-pills={id}
      >
        {presets.map((preset) => {
          const selected = sandboxDurationSelected(preset, value);
          return (
            <button
              key={preset.secs ?? "none"}
              type="button"
              className={`sbx-pill ${selected ? "sbx-pill-on" : ""}`}
              aria-pressed={selected}
              title={preset.secs === null ? emptyTitle : undefined}
              data-sandbox-choice={preset.secs ?? "none"}
              onClick={() => onChange(sandboxDurationField(preset))}
            >
              {preset.label}
            </button>
          );
        })}
      </div>
      {hint && (
        <span id={`${id}-hint`} className="m-hint">
          {hint}
        </span>
      )}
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
  "aria-invalid": ariaInvalid,
  "aria-describedby": ariaDescribedBy,
}: FieldAriaProps & {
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
      aria-invalid={ariaInvalid}
      aria-describedby={ariaDescribedBy}
    />
  );
}

/**
 * Where a credential comes from, in one line: the provider's own site as a link that opens in the browser, and
 * the command that makes a credential with a button that copies it.
 */
function CredentialHelper({ copy }: { readonly copy: SandboxCredentialCopy }) {
  const link = copy.link;
  const at = link ? copy.helper.indexOf(link.label) : -1;
  const anchor = link && (
    <a
      className="sbx-ext-link"
      href={link.href}
      target="_blank"
      rel="noopener noreferrer"
      title={`Opens ${link.href} in your browser`}
    >
      {link.label}
    </a>
  );
  return (
    <>
      {link && at !== -1 ? (
        <>
          <SandboxInlineText text={copy.helper.slice(0, at)} />
          {anchor}
          <SandboxInlineText text={copy.helper.slice(at + link.label.length)} />
        </>
      ) : (
        <>
          <SandboxInlineText text={copy.helper} />
          {anchor && <> {anchor}</>}
        </>
      )}
      {copy.command && (
        <span className="sbx-inline-copy">
          <CopyButton text={copy.command} ariaLabel={`Copy the command ${copy.command}`} />
        </span>
      )}
    </>
  );
}

/**
 * What stands in for the boxd sign-in while the machine has no `boxd` program: how to install it, and a way to
 * look again. A token is named only as a way to sign in afterwards, because it never replaces the program.
 */
function BoxdCliMissingNotice({
  onRecheck,
}: {
  readonly onRecheck: (() => Promise<void>) | undefined;
}) {
  const [looked, setLooked] = useState<"no" | "looking" | "yes">("no");

  async function recheck() {
    if (!onRecheck || looked === "looking") {
      return;
    }
    setLooked("looking");
    try {
      await onRecheck();
    } finally {
      // why: when the program was found this notice is already gone, and the line below is never seen
      setLooked("yes");
    }
  }

  let progress = "";
  if (looked === "looking") {
    progress = "Looking for boxd on this machine…";
  } else if (looked === "yes") {
    progress =
      "Not found yet. Helmroom looks on its own PATH, so restart it if boxd went into a new folder, or name the program under More options.";
  }

  return (
    <div
      className="sbx-cred sbx-cred-warn sbx-cli-missing"
      id="sbx-cli-notice"
      data-sandbox-cli="missing"
    >
      <span className="sbx-cred-text">
        <strong>
          <code className="sbx-code">boxd</code> CLI required on this machine.
        </strong>{" "}
        Install <code className="sbx-code">boxd</code> first, then run{" "}
        <code className="sbx-code">{SANDBOX_BOXD_LOGIN_COMMAND}</code> or paste a token.
      </span>
      <span className="sbx-cli-install">
        <code className="sbx-code sbx-cli-command">{SANDBOX_BOXD_INSTALL_COMMAND}</code>
        <CopyButton text={SANDBOX_BOXD_INSTALL_COMMAND} ariaLabel="Copy the install command" />
      </span>
      <span className="sbx-cli-actions">
        <span className="sbx-cli-other">
          Other systems:{" "}
          <a
            className="sbx-ext-link"
            href={SANDBOX_BOXD_SITE_URL}
            target="_blank"
            rel="noopener noreferrer"
            title={`Opens ${SANDBOX_BOXD_SITE_URL} in your browser`}
          >
            boxd.sh
          </a>
        </span>
        {onRecheck && (
          <button
            type="button"
            className="btn-pill btn-pill-subtle"
            data-action="recheck-sandbox-cli"
            disabled={looked === "looking"}
            onClick={() => void recheck()}
          >
            Check again
          </button>
        )}
      </span>
      <span className="sbx-cli-progress" role="status" aria-live="polite">
        {progress}
      </span>
    </div>
  );
}

/** One headed part of More options: the VM an agent gets, how its agents sign in, or how Helmroom and the provider reach each other. */
function MoreGroup({
  id,
  title,
  children,
}: {
  readonly id: "vm" | "logins" | "connection";
  readonly title: string;
  readonly children: ReactNode;
}) {
  return (
    <div
      className="sbx-more-group"
      role="group"
      aria-labelledby={`sbx-more-${id}`}
      data-sandbox-more-group={id}
    >
      <h3 className="sbx-more-title" id={`sbx-more-${id}`}>
        {title}
      </h3>
      {children}
    </div>
  );
}

/**
 * The switch that copies this machine's CLI logins into the VMs of a profile, and the providers it covers.
 *
 * It is off until someone turns it on. A provider whose login cannot be copied from this machine has a chip that
 * does nothing when pressed, and the reason is written under the chips.
 */
function CliLoginSyncField({
  sync,
  logins,
  onChange,
}: {
  readonly sync: SandboxCliLoginSync;
  /** What the daemon found on this machine; null while that is not known, and then no chip is held back. */
  readonly logins: SandboxCliLogins | null | undefined;
  readonly onChange: (next: SandboxCliLoginSync) => void;
}) {
  const every = sync.providers.length === 0;
  const notes = sandboxCliLoginNotes(logins);
  // why: taking the last provider out turns the copy off, and the chips go together with the one that was pressed
  const cardRef = useKeyboardHandover<HTMLLabelElement>(sync.enabled ? "on" : "off");
  return (
    <>
      <label
        ref={cardRef}
        className="toggle-card"
        data-sandbox-login-sync={sync.enabled ? "on" : "off"}
      >
        <div className="toggle-copy">
          <span className="toggle-title">{SANDBOX_CLI_LOGIN_SYNC_LABEL}</span>
          <span className="toggle-sub" id="sbx-login-sync-help">
            <SandboxInlineText text={SANDBOX_CLI_LOGIN_SYNC_HELP} />
          </span>
        </div>
        <input
          id="sbx-login-sync"
          type="checkbox"
          className="toggle-check"
          checked={sync.enabled}
          aria-describedby="sbx-login-sync-help"
          data-action="toggle-sandbox-login-sync"
          onChange={(e) =>
            onChange(e.target.checked ? { enabled: true, providers: [] } : SANDBOX_CLI_LOGIN_SYNC_OFF)
          }
        />
      </label>
      {sync.enabled && (
        <div className="m-field">
          <span className="m-label" id="sbx-login-providers-label">
            Copy the login of
          </span>
          <div
            className="sbx-pills"
            role="group"
            aria-labelledby="sbx-login-providers-label"
            aria-describedby="sbx-login-providers-hint"
            data-sandbox-pills="sbx-login-providers"
          >
            <button
              type="button"
              className={`sbx-pill ${every ? "sbx-pill-on" : ""}`}
              aria-pressed={every}
              data-sandbox-choice="all"
              onClick={() => onChange({ enabled: true, providers: [] })}
            >
              All supported
            </button>
            {SANDBOX_CLI_LOGIN_PROVIDERS.map((provider) => {
              const chosen = !every && sync.providers.includes(provider);
              const status = logins?.[provider];
              // why: a provider that is in the list can always be taken out of it, whatever this machine holds for it now
              const held = status !== undefined && !status.syncable && !chosen;
              return (
                <button
                  key={provider}
                  type="button"
                  className={`sbx-pill ${chosen ? "sbx-pill-on" : ""} ${held ? "sbx-pill-quiet" : ""}`}
                  aria-pressed={chosen}
                  // why: a chip that is switched off is passed over by Tab, so its reason would never be heard, and it drops the keyboard when it is the one that was just taken out; it stays in reach and says that it cannot be pressed
                  aria-disabled={held || undefined}
                  aria-describedby={held ? `sbx-login-note-${provider}` : undefined}
                  title={held ? status.reason || undefined : undefined}
                  data-sandbox-choice={provider}
                  onClick={() => {
                    if (!held) {
                      onChange(toggleSandboxCliLoginProvider(sync, provider));
                    }
                  }}
                >
                  {sandboxCliLoginProviderLabel(provider)}
                </button>
              );
            })}
          </div>
          <span className="m-hint" id="sbx-login-providers-hint">
            {every
              ? "Every provider whose login is a file on this machine. Pick one to copy only some."
              : "Only the providers picked here. A turn copies the login of its own provider and account, never another one."}
          </span>
          {notes.length > 0 && (
            <ul className="sbx-login-notes" data-sandbox-login-notes>
              {notes.map((note) => (
                <li
                  key={note.provider}
                  id={`sbx-login-note-${note.provider}`}
                  data-sandbox-login-note={note.provider}
                >
                  <span className="sbx-login-note-name">{note.label}</span>{" "}
                  <SandboxInlineText text={note.text} />
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </>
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

  const fieldRef = useKeyboardHandover<HTMLDivElement>(face);

  function stopTyping() {
    onTyping(false);
    patch({ secretValue: "" });
  }

  const refused = errors.secretValue;
  // why: a line that is not an input cannot be marked invalid, so the control next to it is tied to the mistake instead
  const describedBy = refused ? "sbx-secret-error" : undefined;

  let inputHint: ReactNode = <CredentialHelper copy={copy} />;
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
        <CredentialHelper copy={copy} /> Left empty, the daemon reads{" "}
        <code className="sbx-code">{envVar}</code> from its environment.
      </>
    );
  }

  return (
    <div ref={fieldRef} className="m-field" data-sandbox-secret={face}>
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
            aria-describedby={describedBy}
            onClick={() => patch({ clearSecret: false })}
          >
            Keep stored {shortNoun}
          </button>
        </div>
      )}

      {face === "stored" && (
        <div className={`sbx-cred ${refused ? "sbx-cred-bad" : "sbx-cred-ok"}`}>
          {/* why: a tick beside a credential the provider just refused would say the opposite */}
          {!refused && (
            <span className="sbx-cred-mark">
              <SandboxCheckGlyph />
            </span>
          )}
          <span className="sbx-cred-text">
            {noun === "API key" ? "API key" : "Token"} stored encrypted. It is never shown again.
          </span>
          <span className="sbx-cred-actions">
            <button
              type="button"
              className="btn-pill btn-pill-subtle"
              data-action="replace-sandbox-secret"
              aria-describedby={describedBy}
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
        <div className={`sbx-cred ${refused ? "sbx-cred-bad" : "sbx-cred-ok"}`}>
          {/* why: a tick beside a credential the provider just refused would say the opposite */}
          {!refused && (
            <span className="sbx-cred-mark">
              <SandboxCheckGlyph />
            </span>
          )}
          <span className="sbx-cred-text">
            Using <code className="sbx-code">{envVar}</code> from daemon environment
          </span>
          <button
            type="button"
            className="btn-pill btn-pill-subtle"
            data-action="type-sandbox-secret"
            aria-describedby={describedBy}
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
          aria-invalid={refused ? true : undefined}
          aria-describedby={refused ? "sbx-secret-error" : "sbx-secret-hint"}
        />
      )}

      {refused ? (
        <span id="sbx-secret-error" className="sbx-field-error" role="alert">
          {refused}
        </span>
      ) : (
        face === "input" && (
          <span id="sbx-secret-hint" className="m-hint">
            {inputHint}
          </span>
        )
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
  /** The local CLI logins the daemon found on this machine; left out while that is not known. */
  readonly cliLogins?: SandboxCliLogins | null | undefined;
  /** The profile being changed; null while a new one is set up. */
  readonly editing: SandboxProfile | null;
  readonly moreOpen: boolean;
  readonly onToggleMore: () => void;
  readonly advancedOpen: boolean;
  readonly onToggleAdvanced: () => void;
  /** A control tried to change a driver setting while the settings are not valid JSON. */
  readonly onExtraBlocked: () => void;
  /** Looks at the machine again for the provider's program; absent when nothing can look. */
  readonly onRecheckCli?: (() => Promise<void>) | undefined;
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
  cliLogins,
  editing,
  moreOpen,
  onToggleMore,
  advancedOpen,
  onToggleAdvanced,
  onExtraBlocked,
  onRecheckCli,
}: SandboxProfileFieldsProps) {
  const [typingDriver, setTypingDriver] = useState(false);
  // why: the boxd token sits under More options, and closing and opening them must not forget that the person asked to replace it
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

  // A custom driver: the programs found on this machine are offered as a list, until one is typed instead.
  const discovered = detection?.discovered_clis ?? [];
  const chosenDriver = form.cliCommand.trim();
  const ownDriver = chosenDriver.length > 0 && !discovered.includes(chosenDriver);
  const showDriverChips = discovered.length > 0 && !typingDriver && !ownDriver;
  // why: the list and the box to type in stand in for each other, and the keyboard follows the swap
  const driverChipsRef = useKeyboardHandover<HTMLDivElement>(showDriverChips ? "list" : "box");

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

  function setLoginSync(next: SandboxCliLoginSync) {
    // why: the switch is one more setting inside the JSON text, and text that is not valid JSON has no setting to change
    if (parseSandboxExtraConfig(form.extraConfigJson) === null) {
      onExtraBlocked();
      return;
    }
    patch({ extraConfigJson: writeSandboxCliLoginSync(form.extraConfigJson, next) });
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
        Who shares a VM
      </span>
      <div
        className="seg-control"
        role="group"
        aria-labelledby="sbx-topology-label"
        aria-describedby="sbx-topology-hint"
      >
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
      <span id="sbx-topology-hint" className="m-hint">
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
      hint="The address of this Helmroom daemon as seen from inside the VM. Left empty, agents in the VM work in Solo mode: they cannot spawn crewmates or message others."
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
      hint="Counts from the VM's last activity. The provider pauses it then, and the next turn wakes it."
    />
  );

  const ttlPills = (
    <DurationPills
      id="sbx-ttl"
      label="End after"
      presetId="ttl"
      value={form.ttlSecs}
      onChange={(next) => patch({ ttlSecs: next })}
      hint="Counts from when the VM starts (even while busy). The provider ends it then."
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

  /** More options, in three parts: everyday choices about the VM, how its agents sign in, then how Helmroom and the provider reach each other. */
  function more(vm: ReactNode, connection: ReactNode) {
    return (
      <Disclosure id="sbx-more" label="More options" open={moreOpen} onToggle={onToggleMore}>
        {!isEdit && nameField}
        <MoreGroup id="vm" title="VM">
          {vm}
        </MoreGroup>
        <MoreGroup id="logins" title="Agent logins">
          <CliLoginSyncField
            sync={readSandboxCliLoginSync(form.extraConfigJson)}
            logins={cliLogins}
            onChange={setLoginSync}
          />
        </MoreGroup>
        <MoreGroup id="connection" title="Connection">
          {connection}
        </MoreGroup>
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
          label="Stop after"
          presetId="boat_auto_stop"
          value={form.ttlSecs}
          onChange={(next) => patch({ ttlSecs: next })}
          hint="Counts from when the VM starts (even while busy). With Never, it runs until paused or destroyed."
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
          </>,
          <>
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
      // why: a token replaces the sign-in, never the program, so nothing here offers one in place of installing
      notice = <BoxdCliMissingNotice onRecheck={onRecheckCli} />;
    }
    return (
      <>
        {isEdit && nameField}
        {notice}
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
            {sizeFields()}
            {imageField("Starting snapshot", "boxd's base image")}
            {idlePills}
            {ttlPills}
            {topologyField}
            {networkToggle}
          </>,
          <>
            {credentialField(false)}
            {envVarField}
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
    // why: E2B has one timer. With no time set it runs an hour from the last command; a set time runs from the start and is not pushed back
    let lifetimeHint =
      "Counts from the sandbox's last command: E2B ends it an hour later. A fixed time counts from when it starts instead.";
    if (idleSet) {
      lifetimeHint = "Not used while an idle pause is set under More options.";
    } else if (form.ttlSecs.trim().length > 0) {
      lifetimeHint = "Counts from when the sandbox starts (even while busy). E2B ends it then.";
    }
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
            emptyLabel="1h idle"
            emptyTitle="E2B's own default: the sandbox ends one hour after its last command."
            hint={lifetimeHint}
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
              hint="Counts from the sandbox's last command. E2B pauses it then, in place of the lifetime above."
            />
            {topologyField}
            {networkToggle}
          </>,
          <>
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
            label="Stop when idle"
            presetId="daytona_auto_stop"
            value={form.idlePauseSecs}
            onChange={(next) => patch({ idlePauseSecs: next })}
            hint="Counts from the sandbox's last activity. Daytona stops it then, and the next turn starts it again."
          />
        </div>
        {more(
          <>
            {sizeFields()}
            {ttlPills}
            {topologyField}
            {networkToggle}
          </>,
          <>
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
                  hint="Counts from the sprite's last command. It goes to sleep then, and wakes on the next one."
                />
              </>
            )}
            {topologyField}
            {networkToggle}
          </>,
          <>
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
          </>,
          <>
            {callbackField}
            {envVarField}
            {cliDefaultToggle}
          </>,
        )}
      </>
    );
  }

  // custom_cli
  return (
    <>
      {isEdit && nameField}
      {showDriverChips ? (
        <div ref={driverChipsRef} className="m-field">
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
            aria-describedby={errors.cliCommand ? "sbx-cli-error" : "sbx-cli-hint"}
            data-sandbox-pills="sbx-driver"
          >
            {discovered.map((program) => (
              <button
                key={program}
                type="button"
                className={`sbx-pill sbx-pill-mono ${chosenDriver === program ? "sbx-pill-on" : ""}`}
                aria-pressed={chosenDriver === program}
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
            <span id="sbx-cli-error" className="sbx-field-error" role="alert">
              {errors.cliCommand}
            </span>
          ) : (
            <span id="sbx-cli-hint" className="m-hint">
              Found on the daemon&apos;s PATH.
            </span>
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
                      if (ownDriver) {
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
            // why: asked for in place of the list, the box takes the keyboard from the button that is now gone
            autoFocus={!isEdit || typingDriver}
          />
        </FormField>
      )}
      {credentialField(false)}
      {more(
        <>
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
        </>,
        <>
          <DurationPills
            id="sbx-cli-timeout"
            label="CLI timeout"
            presetId="cli_timeout"
            value={native.cliTimeoutSecs}
            onChange={(next) => setNative({ cliTimeoutSecs: next })}
            hint="Counts from the start of each call to your driver. A call that takes longer is ended."
          />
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
