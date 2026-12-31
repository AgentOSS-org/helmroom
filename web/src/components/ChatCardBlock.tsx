import { memo, useState } from "react";
import type {
  CardAction,
  ChatCard,
  RespondChatCardRequest,
} from "../api/types";
import { toneClassSuffix } from "../lib/progress";
import { WorkspacePicture } from "./WorkspacePicture";

interface Props {
  readonly card: ChatCard;
  readonly resolveWorkspaceRawUrl?: ((relPath: string) => string) | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
  readonly onRespondCard?:
    | ((card: ChatCard, payload: RespondChatCardRequest) => Promise<void>)
    | undefined;
}

function actionStyleClass(style: CardAction["style"]): string {
  switch (style) {
    case "primary":
      return "chat-card-btn-primary";
    case "ghost":
      return "chat-card-btn-ghost";
    case "danger":
      return "chat-card-btn-danger";
    default:
      return "";
  }
}

export const ChatCardBlock = memo(function ChatCardBlock({
  card,
  resolveWorkspaceRawUrl,
  onOpenWorkspaceFile,
  onRespondCard,
}: Props) {
  const [detailsOpen, setDetailsOpen] = useState(false);
  const [frameIdx, setFrameIdx] = useState(0);
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [errMsg, setErrMsg] = useState<string | null>(null);

  const tone = toneClassSuffix(card.tone);
  const isOpen = card.status === "open";
  const hasDetails = Boolean(card.technical_details && card.technical_details.trim().length > 0);
  const frames = card.frames ?? [];
  const activeFrame = frames[Math.min(frameIdx, Math.max(0, frames.length - 1))];
  const options = card.options ?? [];
  const actions = card.actions ?? [];

  const handleRespond = async (key: string, payload: RespondChatCardRequest) => {
    if (!onRespondCard || busyKey !== null) {
      return;
    }
    setErrMsg(null);
    setBusyKey(key);
    try {
      await onRespondCard(card, payload);
    } catch (err) {
      setErrMsg(err instanceof Error ? err.message : "Could not record response.");
    } finally {
      setBusyKey(null);
    }
  };

  const handleActionClick = (act: CardAction) => {
    if (act.open_file_path) {
      onOpenWorkspaceFile?.(act.open_file_path);
      return;
    }
    void handleRespond(`act:${act.id}`, { action_id: act.id });
  };

  if (card.kind === "notice" && card.compact) {
    return (
      <div
        className="chat-card chat-card-compact"
        data-card-id={card.id}
        data-card-kind={card.kind}
      >
        <div className="chat-card-compact-bar">
          <div className="chat-card-compact-main">
            <span className={`progress-tone-dot tone-${tone}`} aria-hidden="true" />
            <span>
              <span className="chat-card-compact-title">{card.title}</span>
              {card.summary ? ` — ${card.summary}` : ""}
            </span>
          </div>
          <div className="chat-card-actions">
            {hasDetails && (
              <button
                type="button"
                className="chat-card-proof-toggle"
                aria-expanded={detailsOpen}
                onClick={() => setDetailsOpen((v) => !v)}
              >
                {detailsOpen ? "Hide ▴" : "Details ▾"}
              </button>
            )}
            {actions.map((act) => (
              <button
                key={act.id}
                type="button"
                className={`chat-card-btn ${actionStyleClass(act.style)}`}
                disabled={busyKey !== null}
                onClick={() => handleActionClick(act)}
              >
                {act.label}
              </button>
            ))}
          </div>
        </div>
        {detailsOpen && hasDetails && (
          <pre className="chat-card-details">{card.technical_details}</pre>
        )}
      </div>
    );
  }

  return (
    <div
      className={`chat-card ${isOpen ? "" : "chat-card-resolved"}`}
      data-card-id={card.id}
      data-card-kind={card.kind}
      data-card-status={card.status}
    >
      <div className="chat-card-head">
        <div className="chat-card-title-row">
          <span className={`progress-tone-dot tone-${tone}`} aria-hidden="true" />
          <h4 className="chat-card-title">{card.title}</h4>
        </div>

        {card.kind === "media_compare" && frames.length > 1 ? (
          <div className="chat-card-frame-tabs" role="tablist" aria-label="Timestamp frames">
            {frames.map((fr, idx) => (
              <button
                key={`${fr.label}-${idx}`}
                type="button"
                role="tab"
                aria-selected={idx === frameIdx}
                className={`chat-card-frame-tab ${
                  idx === frameIdx ? "chat-card-frame-tab-active" : ""
                }`}
                onClick={() => setFrameIdx(idx)}
              >
                {fr.label}
              </button>
            ))}
          </div>
        ) : card.badge_label ? (
          <span className={`progress-pill tone-${tone}`}>{card.badge_label}</span>
        ) : null}
      </div>

      {card.summary && <p className="chat-card-summary">{card.summary}</p>}

      {card.comparison && card.comparison.items.length > 0 && (
        <div className="chat-card-compare">
          <div className="chat-card-bars">
            {card.comparison.items.map((item, idx) => {
              const barTone = toneClassSuffix(item.tone);
              const pct = Math.max(2, Math.min(100, item.pct));
              return (
                <div className="chat-card-bar-item" key={`${item.label}-${idx}`}>
                  <div className="chat-card-bar-head">
                    <span className="chat-card-bar-label">{item.label}</span>
                    <span className={`chat-card-bar-val tone-${barTone}`}>
                      {item.value_label}
                    </span>
                  </div>
                  <div className="progress-bar-track" aria-hidden="true">
                    <div
                      className={`progress-bar-fill tone-${barTone}`}
                      style={{ width: `${pct}%` }}
                    />
                  </div>
                </div>
              );
            })}
          </div>
          {(card.comparison.highlight_value || card.comparison.highlight_caption) && (
            <div className="chat-card-delta-box">
              {card.comparison.highlight_value && (
                <span className={`chat-card-delta-big tone-${tone === "neutral" ? "ok" : tone}`}>
                  {card.comparison.highlight_value}
                </span>
              )}
              {card.comparison.highlight_caption && (
                <span className="chat-card-delta-sub">
                  {card.comparison.highlight_caption}
                </span>
              )}
            </div>
          )}
        </div>
      )}

      {card.kind === "media_compare" && activeFrame && (
        <div className="chat-card-media-grid">
          {[activeFrame.left, activeFrame.right].map((side, idx) => {
            const imgSrc = resolveWorkspaceRawUrl
              ? resolveWorkspaceRawUrl(side.path)
              : side.path;
            const statTone = toneClassSuffix(side.stat_tone ?? "neutral");
            return (
              <div className="chat-card-media-side" key={`${side.path}-${idx}`}>
                <button
                  type="button"
                  className="chat-card-media-frame"
                  title={`Open ${side.path}`}
                  onClick={() => onOpenWorkspaceFile?.(side.path)}
                >
                  <WorkspacePicture rawUrl={imgSrc} alt={side.title} width={480} height={270} />
                  {side.badge && (
                    <span
                      className={`chat-card-media-badge tone-${
                        statTone === "neutral" ? "ok" : statTone
                      }`}
                    >
                      {side.badge}
                    </span>
                  )}
                </button>
                <div className="chat-card-media-caption">
                  <span>
                    <span className="chat-card-media-label">{side.title}</span>
                    {side.subtitle && (
                      <span className="chat-card-media-sub">{side.subtitle}</span>
                    )}
                  </span>
                  {side.stat && (
                    <span className={`chat-card-media-metric tone-${statTone}`}>
                      {side.stat}
                    </span>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      )}

      {card.kind === "ab_pick" && options.length > 0 && (
        <div className="chat-card-ab-grid">
          {options.map((opt) => {
            const isChosen = card.response?.option_id === opt.id;
            return (
              <div
                key={opt.id}
                className={`chat-card-ab-opt ${isChosen ? "chat-card-ab-opt-chosen" : ""}`}
              >
                <div>
                  <div className="chat-card-ab-head">
                    <span className="chat-card-ab-label">{opt.label}</span>
                    {opt.meta && <span className="chat-card-ab-meta">{opt.meta}</span>}
                  </div>
                  <p className="chat-card-ab-body">{opt.body}</p>
                </div>
                {isOpen && onRespondCard && (
                  <div className="chat-card-ab-actions">
                    <button
                      type="button"
                      className="chat-card-btn chat-card-ab-pick-btn"
                      data-action={`pick-${opt.id}`}
                      disabled={busyKey !== null}
                      onClick={() =>
                        void handleRespond(`opt:${opt.id}`, {
                          option_id: opt.id,
                          flagged: false,
                        })
                      }
                    >
                      {busyKey === `opt:${opt.id}`
                        ? "Saving..."
                        : opt.pick_label || `Pick ${opt.label}`}
                    </button>
                    {opt.flag_label && (
                      <button
                        type="button"
                        className="chat-card-btn chat-card-btn-ghost"
                        data-action={`flag-${opt.id}`}
                        disabled={busyKey !== null}
                        onClick={() =>
                          void handleRespond(`flag:${opt.id}`, {
                            option_id: opt.id,
                            flagged: true,
                          })
                        }
                      >
                        {opt.flag_label}
                      </button>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}

      {detailsOpen && hasDetails && (
        <pre className="chat-card-details">{card.technical_details}</pre>
      )}

      {errMsg && <div className="chat-card-error" role="alert">{errMsg}</div>}

      {(hasDetails || actions.length > 0 || !isOpen) && (
        <div className="chat-card-footer">
          {hasDetails && (
            <button
              type="button"
              className="chat-card-proof-toggle"
              data-action="toggle-card-proof"
              aria-expanded={detailsOpen}
              onClick={() => setDetailsOpen((v) => !v)}
            >
              {detailsOpen ? "Hide technical proof ▴" : "Technical proof ▾"}
            </button>
          )}
          <div className="chat-card-actions">
            {isOpen ? (
              actions.map((act) => (
                <button
                  key={act.id}
                  type="button"
                  className={`chat-card-btn ${actionStyleClass(act.style)}`}
                  data-action={`card-action-${act.id}`}
                  disabled={busyKey !== null}
                  onClick={() => handleActionClick(act)}
                >
                  {busyKey === `act:${act.id}` ? "Saving..." : act.label}
                </button>
              ))
            ) : (
              <>
                {actions
                  .filter((act) => Boolean(act.open_file_path))
                  .map((act) => (
                    <button
                      key={act.id}
                      type="button"
                      className={`chat-card-btn ${actionStyleClass(act.style)}`}
                      onClick={() => handleActionClick(act)}
                    >
                      {act.label}
                    </button>
                  ))}
                <span className="chat-card-resolved-pill" data-card-resolved="true">
                  ✓ {card.response?.label || (card.status === "dismissed" ? "Dismissed" : "Done")}
                </span>
              </>
            )}
          </div>
        </div>
      )}
    </div>
  );
});
