const PATHS = {
  monitor: "M2 4H22V17H2ZM12 17V21M7 21H17",
  folder: "M2 5H10L12 7H22V20H2Z",
  plus: "M5 12H19M12 5V19",
  down: "M6 9L12 15L18 9",
  kill: "M3 6H21M9 6V3H15V6M5 6L6 21H18L19 6M10 10V17M14 10V17",
  maximize: "M4 10V4H10M14 4H20V10M20 14V20H14M10 20H4V14",
  restore: "M10 4V10H4M14 4V10H20M4 14H10V20M20 14H14V20",
  hide: "M5 5L19 19M19 5L5 19",
  check: "M4 13L9 18L20 6",
} as const;

export type TerminalIconName = keyof typeof PATHS;

interface Props {
  readonly name: TerminalIconName;
  readonly size?: number;
}

/** One of the drawer's line icons. It takes the color of the text around it. */
export function TerminalIcon({ name, size = 16 }: Props) {
  return (
    <svg
      className="terminal-icon"
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      <path d={PATHS[name]} />
    </svg>
  );
}
