import type { SandboxDetectResponse, SandboxKind, SandboxKindInfo } from "../api/types";
import {
  findSandboxDetection,
  sandboxProviderCards,
  sandboxProviderHighlights,
  sandboxProviderRequirement,
  sandboxReadyBadge,
  type SandboxProviderCard,
} from "../utils/sandboxOnboarding";
import { SandboxInlineText, SandboxProviderIcon } from "./SandboxProviderIcons";

export function SandboxCheckGlyph({ size = 11 }: { readonly size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 12 12"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="m2.6 6.4 2.3 2.3 4.6-5.2" />
    </svg>
  );
}

interface GalleryProps {
  readonly kinds: readonly SandboxKindInfo[];
  /** What the host already has for each provider; null while that is not known. */
  readonly detect: SandboxDetectResponse | null;
  readonly onChoose: (kind: SandboxKind) => void;
  readonly disabled?: boolean;
}

// why: a daemon older than this console may not know every kind, and a card it would refuse is not offered
function offered(card: SandboxProviderCard, kinds: readonly SandboxKindInfo[]): boolean {
  return kinds.length === 0 || kinds.some((k) => k.kind === card.kind);
}

/**
 * The provider chooser: one card per MicroVM provider, and a slim row for the two kinds that are not one.
 *
 * A provider the machine already has a key or a program for is shown first and marked ready.
 */
export function SandboxProviderGallery({ kinds, detect, onChoose, disabled = false }: GalleryProps) {
  // why: a provider this machine is already set up for leads the list, so the quickest start is the first card
  const primary = sandboxProviderCards("primary", detect).filter((card) => offered(card, kinds));
  const utility = sandboxProviderCards("utility").filter((card) => offered(card, kinds));

  return (
    <div className="sbx-gallery" data-sandbox-gallery>
      <div className="sbx-gallery-grid" role="list">
        {primary.map((card) => {
          const badge = sandboxReadyBadge(findSandboxDetection(detect, card.kind));
          const highlights = sandboxProviderHighlights(card.kind, kinds);
          return (
            <div key={card.kind} role="listitem" className="sbx-gallery-cell">
              <button
                type="button"
                className={`sbx-provider-card ${badge ? "sbx-provider-card-ready" : ""}`}
                data-sandbox-provider={card.kind}
                data-sandbox-ready={badge ? "true" : undefined}
                disabled={disabled}
                onClick={() => onChoose(card.kind)}
              >
                <span className="sbx-provider-head">
                  <span className="sbx-provider-icon">
                    <SandboxProviderIcon kind={card.kind} size={20} />
                  </span>
                  <span className="sbx-provider-title">{card.title}</span>
                  <span className="sbx-provider-go" aria-hidden="true">
                    →
                  </span>
                </span>
                <span className="sbx-provider-tagline">
                  <SandboxInlineText text={card.tagline} />
                </span>
                {highlights.length > 0 && (
                  <span className="sbx-provider-caps">
                    {highlights.map((chip) => (
                      <span key={chip.key} className="sbx-cap" title={chip.title}>
                        {chip.label}
                      </span>
                    ))}
                  </span>
                )}
                {badge ? (
                  <span className="sbx-ready-badge" title={badge.title}>
                    <SandboxCheckGlyph />
                    {badge.label}
                  </span>
                ) : (
                  <span className="sbx-provider-need">{sandboxProviderRequirement(card.kind)}</span>
                )}
              </button>
            </div>
          );
        })}
      </div>
      {utility.length > 0 && (
        <div className="sbx-gallery-utility" role="list">
          {utility.map((card) => {
            const badge = sandboxReadyBadge(findSandboxDetection(detect, card.kind));
            return (
              <div key={card.kind} role="listitem" className="sbx-gallery-cell">
                <button
                  type="button"
                  className="sbx-utility-card"
                  data-sandbox-provider={card.kind}
                  data-sandbox-ready={badge ? "true" : undefined}
                  disabled={disabled}
                  onClick={() => onChoose(card.kind)}
                >
                  <span className="sbx-utility-icon">
                    <SandboxProviderIcon kind={card.kind} size={16} />
                  </span>
                  <span className="sbx-utility-copy">
                    <span className="sbx-utility-title">
                      {card.title}
                      {badge && (
                        <span className="sbx-ready-badge sbx-ready-badge-slim" title={badge.title}>
                          {badge.label}
                        </span>
                      )}
                    </span>
                    <span className="sbx-utility-sub">
                      <SandboxInlineText text={card.tagline} />
                    </span>
                  </span>
                </button>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
