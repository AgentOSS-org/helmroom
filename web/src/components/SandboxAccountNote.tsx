import { useId } from "react";
import type { ProviderPlan } from "../api/types";
import {
  SANDBOX_NO_ACCOUNTS_TEXT,
  sandboxAccountConnectHelps,
  sandboxCliLoginSyncOffer,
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

/** The profile whose CLI login sync the note can switch, and how the last switch went. */
export interface SandboxLoginSyncControl {
  /** The profile, as its card names it. */
  readonly profileName: string;
  /** True while the profile copies CLI logins into its VMs. */
  readonly enabled: boolean;
  /** True while a switch is on its way to the daemon. */
  readonly busy: boolean;
  /** Why the last switch did not go through; empty when it did, or when none was tried. */
  readonly error: string;
  readonly onEnable: () => void;
  /** Turns it off again. Left out where the profile's own form is the place for that. */
  readonly onDisable?: (() => void) | undefined;
}

interface SandboxAccountNoteProps {
  readonly readiness: SandboxAccountReadiness;
  /** The heading. Left out, it follows what the accounts say. */
  readonly title?: string | undefined;
  /** Also drawn when every provider is ready, so a fix made a moment ago is seen to have worked. */
  readonly showReady?: boolean | undefined;
  /** Opens where accounts are connected, for that provider when one is named. */
  readonly onOpenAccounts?: ((provider?: ProviderPlan) => void) | undefined;
  /** Lets the note turn CLI login sync on for one profile, where that would sign a provider in. */
  readonly loginSync?: SandboxLoginSyncControl | undefined;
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
  loginSync,
}: SandboxAccountNoteProps) {
  // why: one page can hold a note per profile card, and each button names its own hint
  const offerHintId = useId();
  if (readiness.state === "ready" && !showReady) {
    return null;
  }
  const none = readiness.state === "no_accounts";
  // why: a provider with nothing to add in the console gets its advice in words only
  const fixes = readiness.blocked
    .map((entry) => ({ entry, label: sandboxAccountFixLabel(entry) }))
    .filter((fix) => fix.label.length > 0);
  const offer = loginSync && !loginSync.enabled ? sandboxCliLoginSyncOffer(readiness) : null;
  // why: a provider that is ready with only some of its accounts still has something to say about the rest; and where the button below turns the sync on, the advice to turn it on is left to the button
  const advice = readiness.providers.filter(
    (entry) =>
      entry.fix.length > 0 &&
      (entry.state === "ready" || readiness.blocked.includes(entry)) &&
      !(offer !== null && entry.syncWouldHelp === true),
  );
  const synced = readiness.providers.some((entry) => entry.via === "cli_login_sync");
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
      {advice.map((entry) => (
        <span key={entry.provider} className="sbx-account-fix" data-sandbox-account-fix={entry.provider}>
          <SandboxInlineText text={entry.fix} />
        </span>
      ))}
      {loginSync && offer && (
        <div className="sbx-login-offer" data-sandbox-login-offer>
          {/* why: copying a login is a choice to make with open eyes, so the button is plain; the filled one stays the step's own next action */}
          <button
            type="button"
            className="btn-pill"
            data-action="enable-sandbox-login-sync"
            aria-describedby={offerHintId}
            // why: a button that is switched off loses the keyboard, so while the request runs it only says it is busy
            aria-disabled={loginSync.busy || undefined}
            onClick={() => {
              if (!loginSync.busy) {
                loginSync.onEnable();
              }
            }}
          >
            {loginSync.busy ? "Enabling…" : `Enable CLI login sync on ${loginSync.profileName}`}
          </button>
          <span className="sbx-login-offer-hint" id={offerHintId}>
            <SandboxInlineText text={offer.hint} />
          </span>
        </div>
      )}
      {loginSync?.enabled && synced && (
        <span className="sbx-login-on" data-sandbox-login-on>
          <span role="status">
            CLI login sync is on for <strong>{loginSync.profileName}</strong>: the login file is
            copied one way into its VMs before a turn.
          </span>
          {loginSync.onDisable && (
            <button
              type="button"
              className="sbx-link-btn"
              data-action="disable-sandbox-login-sync"
              aria-disabled={loginSync.busy || undefined}
              onClick={() => {
                if (!loginSync.busy) {
                  loginSync.onDisable?.();
                }
              }}
            >
              {loginSync.busy ? "Turning off…" : "Turn off"}
            </button>
          )}
        </span>
      )}
      {loginSync && loginSync.error.length > 0 && (
        <span className="sbx-field-error" role="alert" data-sandbox-login-error>
          {loginSync.error}
        </span>
      )}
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
