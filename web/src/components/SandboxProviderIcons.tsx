import type { ReactNode } from "react";
import type { SandboxKind } from "../api/types";
import { splitSandboxInlineCode } from "../utils/sandboxOnboarding";

// why: one small line drawing per provider, in the console's own stroke weight, instead of eight foreign logos in eight styles
const PROVIDER_GLYPHS: Record<SandboxKind, ReactNode> = {
  boat: (
    <>
      <path d="M10 2.8v10" />
      <path d="M10 4.2 15.6 12.8H10" />
      <path d="M8 7.2 4.9 12.8H8" />
      <path d="M2.8 14.8h14.4l-1.9 2.6H4.7l-1.9-2.6Z" />
    </>
  ),
  boxd: (
    <>
      <path d="M10 2.6 16.6 6.3v7.4L10 17.4 3.4 13.7V6.3L10 2.6Z" />
      <path d="M3.6 6.4 10 10l6.4-3.6" />
      <path d="M10 10v7.2" />
    </>
  ),
  e2b: (
    <>
      <path d="M6.6 5.6 2.8 10l3.8 4.4" />
      <path d="M13.4 5.6 17.2 10l-3.8 4.4" />
      <path d="M10.9 5.8 8.6 10.4h2.8l-2.3 3.8" />
    </>
  ),
  daytona: (
    <>
      <path d="M10 3 3.2 6.5 10 10l6.8-3.5L10 3Z" />
      <path d="M3.2 10 10 13.5l6.8-3.5" />
      <path d="M3.2 13.5 10 17l6.8-3.5" />
    </>
  ),
  fly_sprites: (
    <>
      <path d="M8.4 3.2c.55 3.3 2.1 4.85 5.4 5.4-3.3.55-4.85 2.1-5.4 5.4-.55-3.3-2.1-4.85-5.4-5.4 3.3-.55 4.85-2.1 5.4-5.4Z" />
      <path d="M14.8 11.8c.26 1.5.94 2.18 2.4 2.4-1.46.22-2.14.9-2.4 2.4-.26-1.5-.94-2.18-2.4-2.4 1.46-.22 2.14-.9 2.4-2.4Z" />
    </>
  ),
  rackbay: (
    <>
      <rect x="3.4" y="2.8" width="13.2" height="14.4" rx="2" />
      <path d="M3.4 7.6h13.2M3.4 12.4h13.2" />
      <path d="M6.2 5.2h.01M6.2 10h.01M6.2 14.8h.01" />
      <path d="M9.4 5.2h4.4M9.4 10h4.4M9.4 14.8h4.4" />
    </>
  ),
  custom_cli: (
    <>
      <rect x="2.6" y="3.8" width="14.8" height="12.4" rx="2.2" />
      <path d="m6 8 2.6 2L6 12" />
      <path d="M10.6 12.2H14" />
    </>
  ),
  local: (
    <>
      <path d="M5.2 4.6h9.6a1 1 0 0 1 1 1v6.9H4.2V5.6a1 1 0 0 1 1-1Z" />
      <path d="M2.4 12.5h15.2l-.9 2.9H3.3l-.9-2.9Z" />
    </>
  ),
};

export function SandboxProviderIcon({
  kind,
  size = 20,
  className,
}: {
  readonly kind: SandboxKind;
  readonly size?: number;
  readonly className?: string;
}) {
  return (
    <svg
      className={className}
      width={size}
      height={size}
      viewBox="0 0 20 20"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {PROVIDER_GLYPHS[kind]}
    </svg>
  );
}

/** A line of text whose parts between backticks are shown as code. */
export function SandboxInlineText({ text }: { readonly text: string }) {
  return (
    <>
      {splitSandboxInlineCode(text).map((part, index) =>
        part.code ? (
          <code key={index} className="sbx-code">
            {part.text}
          </code>
        ) : (
          <span key={index}>{part.text}</span>
        ),
      )}
    </>
  );
}
