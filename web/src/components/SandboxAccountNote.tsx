import type { ProviderPlan } from "../api/types";
import {
  SANDBOX_NO_ACCOUNTS_TEXT,
  sandboxAccountConnectHelps,
  sandboxProviderWithArticle,
  type SandboxAccountReadiness,
  type SandboxProviderReadiness,
} from "../utils/sandboxOnboarding";
import { SandboxInlineText } from "./SandboxProviderIcons";

/** What the button that leads to one provider's fix says. Empty when adding an account would not help. */
export function sandboxAccountFixLabel(entry: Pick<SandboxProviderReadiness, "provider" | "label">): string {
  // why: Codex, Gemini and Grok only sign in through their CLI on this machine, so the dialog has no account to add that a VM could use, and a button to it would lead in a circle
  if (!sandboxAccountConnectHelps(entry.provider)) {
    return "";
  }
  return entry.provider === "claude"
    ? "Add a Claude setup token"
    : `Add ${sandboxProviderWithArticle(entry.label)} account`;
}

interface SandboxAccountNoteProps {
  readonly readiness: SandboxAccountReadiness;
  /** The heading. Left out, it follows what the accounts say. */
  readonly title?: string | undefined;
  /** Also drawn when every provider is ready, so a fix made a moment ago is seen to have worked. */
  readonly showReady?: boolean | undefined;
  /** Opens where accounts are connected, for that provider when one is named. */
  readonly onOpenAccounts?: ((provider?: ProviderPlan) => void) | undefined;
}

/**
 * Which connected accounts can sign an agent in inside a MicroVM, one line per provider.
 *
 * Each provider is judged on its own, so a usable account of one never hides that another has none. Nothing is
 * drawn when every provider is ready and there is nothing to do, unless `showReady` asks for it.
 */
export function SandboxAccountNote({
  readiness,
  title,
  showReady = false,
  onOpenAccounts,
}: SandboxAccountNoteProps) {
  if (readiness.state === "ready" && !showReady) {
    return null;
  }
  const none = readiness.state === "no_accounts";
  // why: a provider with nothing to add in the console gets its advice in words only
  const fixes = readiness.blocked
    .map((entry) => ({ entry, label: sandboxAccountFixLabel(entry) }))
    .filter((fix) => fix.label.length > 0);
  const heading = title ?? (none ? SANDBOX_NO_ACCOUNTS_TEXT : "Agent accounts inside a MicroVM");
  return (
    <div className="sbx-note sbx-accounts" role="note" data-sandbox-accounts={readiness.state}>
      <span className="sbx-note-title">{heading}</span>
      {none ? (
        <span>
          An agent signs in inside a MicroVM with an account that carries its own token. Connect one
          before an agent takes a turn there.
        </span>
      ) : (
        <ul className="sbx-account-list">
          {readiness.providers.map((entry) => (
            <li
              key={entry.provider}
              className="sbx-account"
              data-sandbox-account={entry.provider}
              data-state={entry.state}
            >
              <span className="sbx-account-mark" aria-hidden="true">
                {entry.state === "ready" ? "✓" : "✗"}
              </span>{" "}
              <span className="sbx-account-name">{entry.label}</span>{" "}
              <span className="sbx-account-status">
                <SandboxInlineText text={entry.status} />
              </span>
            </li>
          ))}
        </ul>
      )}
      {readiness.blocked.map((entry) => (
        <span key={entry.provider} className="sbx-account-fix">
          <SandboxInlineText text={entry.fix} />
        </span>
      ))}
      {onOpenAccounts && (none || fixes.length > 0) && (
        <span className="sbx-account-actions">
          {none && (
            <button
              type="button"
              className="sbx-link-btn"
              data-action="open-sandbox-accounts"
              onClick={() => onOpenAccounts()}
            >
              Open Plans &amp; Usage
            </button>
          )}
          {fixes.map(({ entry, label }) => (
            <button
              key={entry.provider}
              type="button"
              className="sbx-link-btn"
              data-action="open-sandbox-accounts"
              data-provider={entry.provider}
              onClick={() => onOpenAccounts(entry.provider)}
            >
              {label}
            </button>
          ))}
        </span>
      )}
    </div>
  );
}
