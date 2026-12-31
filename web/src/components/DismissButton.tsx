interface Props {
  /** What the button does, for a screen reader and the tooltip: "Dismiss error", "Dismiss notice". */
  readonly label: string;
  readonly onDismiss: () => void;
}

/**
 * The × that takes a notice or an error away. It is drawn as a shape, not typed as a character, so it
 * is equally sharp in every font, size, and theme, and it takes the colour of the text beside it.
 */
export function DismissButton({ label, onDismiss }: Props) {
  return (
    <button
      type="button"
      className="dismiss-btn"
      data-action="dismiss"
      aria-label={label}
      title={`${label} (Esc)`}
      onClick={onDismiss}
    >
      <svg viewBox="0 0 12 12" width="12" height="12" fill="none" aria-hidden="true">
        <path d="M2.5 2.5l7 7M9.5 2.5l-7 7" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" />
      </svg>
    </button>
  );
}
