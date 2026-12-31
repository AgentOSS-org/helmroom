import { useEffect, useState } from "react";
import type { Project, SandboxProfile } from "../api/types";
import {
  NO_SANDBOX_LABEL,
  buildSandboxPickerOptions,
  describeSandboxError,
  disabledSandboxProfileWarning,
  type SandboxTone,
} from "../utils/sandboxes";

export function SandboxIcon({
  size = 12,
  className,
}: {
  readonly size?: number;
  readonly className?: string;
}) {
  return (
    <svg
      className={className}
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.4"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M8 1.6 13.6 4.8v6.4L8 14.4 2.4 11.2V4.8L8 1.6Z" />
      <path d="M2.6 4.9 8 8l5.4-3.1M8 8v6.2" />
    </svg>
  );
}

export function SandboxStateDot({ tone }: { readonly tone: SandboxTone }) {
  return <span className={`sbx-dot sbx-dot-${tone}`} aria-hidden="true" />;
}

interface SandboxPickerFieldProps {
  readonly id: string;
  readonly label: string;
  readonly profiles: readonly SandboxProfile[];
  /** The profile assigned at this level; null inherits. */
  readonly value: string | null;
  /** The text of the entry that stands for no profile at this level. */
  readonly inheritLabel: string;
  readonly onChange: (next: string | null) => void;
  /**
   * "row" matches the compact Captain dialogs, where the picker takes a row of its own under its label;
   * "field" matches the labelled forms.
   */
  readonly variant?: "field" | "row";
  readonly disabled?: boolean;
  readonly hint?: string;
  /** What the one-line stand-in says when no profile is configured. */
  readonly emptyText?: string;
  readonly onOpenSandboxSettings?: (() => void) | undefined;
}

/** A sandbox profile select. With no profiles configured it shrinks to one line that points at Settings. */
export function SandboxPickerField({
  id,
  label,
  profiles,
  value,
  inheritLabel,
  onChange,
  variant = "field",
  disabled = false,
  hint,
  emptyText = "Runs on this machine.",
  onOpenSandboxSettings,
}: SandboxPickerFieldProps) {
  if (profiles.length === 0 && !value) {
    return (
      <div className={`sbx-picker-empty sbx-picker-empty-${variant}`} data-sandbox-picker="empty">
        <SandboxIcon size={12} className="sbx-picker-empty-icon" />
        <span>{emptyText}</span>
        {onOpenSandboxSettings && (
          <button type="button" className="sbx-link-btn" onClick={onOpenSandboxSettings}>
            Set up MicroVM sandboxes
          </button>
        )}
      </div>
    );
  }

  const options = buildSandboxPickerOptions(profiles, value, inheritLabel);
  const selected = value ? profiles.find((p) => p.id === value) : undefined;
  const warning =
    selected && !selected.enabled && selected.kind !== "local"
      ? disabledSandboxProfileWarning(selected.name)
      : null;
  const current = options.find((opt) => opt.value === (value ?? ""));
  const select = (
    <select
      id={id}
      className={variant === "row" ? "capy-row-select sbx-row-select" : "m-select"}
      value={value ?? ""}
      disabled={disabled}
      // why: a choice longer than the picker is cut at its end, so the full text stays readable on hover
      title={current?.label}
      onChange={(e) => onChange(e.target.value === "" ? null : e.target.value)}
    >
      {options.map((opt) => (
        <option key={opt.value} value={opt.value} disabled={opt.disabled}>
          {opt.label}
        </option>
      ))}
    </select>
  );

  if (variant === "row") {
    return (
      <div className="sbx-picker-row-wrap" data-sandbox-picker="row">
        {/* why: beside its label the picker had room for some twenty characters, and the sandbox at the end of
            "what this inherits" was what got cut off; under its label it has the whole width of the dialog */}
        <div className="capy-field-row sbx-picker-full-row" data-sandbox-picker-layout="full-row">
          <label htmlFor={id} className="capy-row-label">
            {label}
          </label>
          {select}
        </div>
        {warning && <div className="m-banner m-banner-warn">{warning}</div>}
      </div>
    );
  }

  return (
    <div className="m-field" data-sandbox-picker="field">
      <label htmlFor={id} className="m-label">
        {label}
      </label>
      {select}
      {hint && <span className="m-hint">{hint}</span>}
      {warning && <div className="m-banner m-banner-warn">{warning}</div>}
    </div>
  );
}

/** The text of the entry that stands for no profile on a project. */
export const PROJECT_NO_SANDBOX_LABEL = NO_SANDBOX_LABEL;

interface ProjectSandboxRowProps {
  readonly project: Pick<Project, "id" | "name" | "sandbox_profile_id">;
  readonly profiles: readonly SandboxProfile[];
  readonly onApply: (projectId: string, profileId: string | null) => Promise<void>;
}

/** The default sandbox of one project, as a compact row with an explicit Apply. */
export function ProjectSandboxRow({ project, profiles, onApply }: ProjectSandboxRowProps) {
  const ownId = project.sandbox_profile_id ?? null;
  const [draft, setDraft] = useState<string | null>(ownId);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    setDraft(ownId);
    setErr(null);
  }, [ownId, project.id]);

  const options = buildSandboxPickerOptions(profiles, draft, PROJECT_NO_SANDBOX_LABEL);
  const selected = draft ? profiles.find((p) => p.id === draft) : undefined;
  const warning =
    selected && !selected.enabled && selected.kind !== "local"
      ? disabledSandboxProfileWarning(selected.name)
      : null;
  const dirty = draft !== ownId;
  const selectId = `sbx-project-${project.id}`;

  async function handleApply() {
    setBusy(true);
    setErr(null);
    try {
      await onApply(project.id, draft);
    } catch (eObj) {
      setErr(describeSandboxError(eObj, "Could not change the project's sandbox.").message);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="sbx-project-row" data-sandbox-picker="project">
      <div className="sbx-project-row-main">
        <label htmlFor={selectId} className="sbx-project-row-label">
          <SandboxIcon size={12} />
          Default sandbox
        </label>
        <select
          id={selectId}
          className="m-select sbx-project-select"
          value={draft ?? ""}
          disabled={busy}
          title="Applies to Captains directly in this project that have no sandbox of their own."
          onChange={(e) => {
            setDraft(e.target.value === "" ? null : e.target.value);
            setErr(null);
          }}
        >
          {options.map((opt) => (
            <option key={opt.value} value={opt.value} disabled={opt.disabled}>
              {opt.label}
            </option>
          ))}
        </select>
        {dirty && (
          <>
            <button
              type="button"
              className="btn-pill btn-pill-subtle"
              disabled={busy}
              onClick={() => {
                setDraft(ownId);
                setErr(null);
              }}
            >
              Revert
            </button>
            <button
              type="button"
              className="btn-pill btn-pill-accent sbx-project-apply"
              data-action="apply-project-sandbox"
              disabled={busy}
              onClick={() => void handleApply()}
            >
              {busy ? "Applying..." : "Apply"}
            </button>
          </>
        )}
      </div>
      {dirty && !err && (
        <span className="m-hint">
          Applies from the next turn of every Captain in {project.name} that has no sandbox of its
          own.
        </span>
      )}
      {warning && <div className="m-banner m-banner-warn">{warning}</div>}
      {err && (
        <div className="m-banner m-banner-err" role="alert">
          {err}
        </div>
      )}
    </div>
  );
}
