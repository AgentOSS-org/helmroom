import {
  memo,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent,
} from "react";
import type { ChatMessage, PeerConvoTarget, PeerParticipant } from "../api/types";
import { AutoGrowTextarea } from "./AutoGrowTextarea";
import { AvatarPortrait, PanelLeftIcon, PanelRightIcon } from "./Avatars";
import { MessageAttachmentGrid } from "./ChatAttachments";
import { MarkdownBody } from "./MarkdownBody";
import { draftAfterSend, isImeComposing, messageTooLargeError } from "../lib/composerSend";
import { useViewportResizeAnchor } from "../lib/scrollAnchor";
import { formatClockTime } from "../lib/timeFormat";
import { isSilentReplyBody, SILENT_RECEIPT_SHORT_LABEL } from "../lib/silentReply";
import { isTerminalKeyTarget } from "../terminal/terminalShortcut";
import { TerminalTrigger } from "../terminal/TerminalTrigger";

const PEER_WINDOW_STEP = 25;

interface Props {
  readonly target: PeerConvoTarget;
  readonly messages: readonly ChatMessage[];
  readonly loading: boolean;
  readonly onBack: () => void;
  readonly onOpenParticipantRoom: (p: PeerParticipant) => void;
  readonly onSendAdminInterject: (body: string) => Promise<void>;
  readonly leftRailCollapsed?: boolean;
  readonly rightRailCollapsed?: boolean;
  readonly onExpandLeftRail?: (() => void) | undefined;
  readonly onExpandRightRail?: (() => void) | undefined;
  readonly sharedDir?: string | undefined;
  readonly resolveWorkspaceRawUrl?: ((relPath: string) => string) | undefined;
  readonly onOpenWorkspaceFile?: ((relPath: string) => void) | undefined;
}

function matchesParticipant(
  m: ChatMessage,
  p: PeerParticipant,
): boolean {
  const fromMid = m.from_mission_id ?? m.mission_id;
  const fromWid = m.from_worker_id ?? null;
  if (p.workerId) {
    return fromWid === p.workerId;
  }
  return fromWid === null && fromMid === p.missionId;
}

export const PeerConvoView = memo(function PeerConvoView({
  target,
  messages,
  loading,
  onBack,
  onOpenParticipantRoom,
  onSendAdminInterject,
  leftRailCollapsed = false,
  rightRailCollapsed = false,
  onExpandLeftRail,
  onExpandRightRail,
  sharedDir,
  resolveWorkspaceRawUrl,
  onOpenWorkspaceFile,
}: Props) {
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [visibleCount, setVisibleCount] = useState(PEER_WINDOW_STEP);
  const [windowStartId, setWindowStartId] = useState<string | null>(null);
  const [scrolledUp, setScrolledUp] = useState(false);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const forceScrollBottomRef = useRef(true);
  const isAtBottomRef = useRef(true);
  const programmaticScrollRef = useRef(false);
  const pendingAnchorRef = useRef<{ prevHeight: number; prevTop: number } | null>(null);
  const lastMsgId = messages[messages.length - 1]?.id ?? "";

  const visibleMessages = (() => {
    if (windowStartId) {
      const idx = messages.findIndex((m) => m.id === windowStartId);
      if (idx !== -1) {
        return messages.slice(idx);
      }
    }
    return messages.length > visibleCount ? messages.slice(messages.length - visibleCount) : messages;
  })();
  const hiddenCount = Math.max(0, messages.length - visibleMessages.length);

  function snapPeerBottom(el: HTMLDivElement) {
    programmaticScrollRef.current = true;
    el.scrollTop = el.scrollHeight;
    window.requestAnimationFrame(() => {
      programmaticScrollRef.current = false;
    });
  }

  useEffect(() => {
    setErr(null);
    setText("");
    setVisibleCount(PEER_WINDOW_STEP);
    setWindowStartId(null);
    setScrolledUp(false);
    pendingAnchorRef.current = null;
    forceScrollBottomRef.current = true;
    isAtBottomRef.current = true;
  }, [
    target.sender.missionId,
    target.sender.workerId,
    target.receiver.missionId,
    target.receiver.workerId,
  ]);

  function handleLoadOlder() {
    const el = scrollRef.current;
    if (el) {
      pendingAnchorRef.current = { prevHeight: el.scrollHeight, prevTop: el.scrollTop };
    }
    const currentStartIdx = Math.max(0, messages.length - visibleMessages.length);
    const nextStartIdx = Math.max(0, currentStartIdx - PEER_WINDOW_STEP);
    setWindowStartId(messages[nextStartIdx]?.id ?? null);
    setVisibleCount(messages.length - nextStartIdx);
  }

  useLayoutEffect(() => {
    const anchor = pendingAnchorRef.current;
    const el = scrollRef.current;
    if (!anchor || !el) {
      return;
    }
    programmaticScrollRef.current = true;
    el.scrollTop = anchor.prevTop + (el.scrollHeight - anchor.prevHeight);
    window.requestAnimationFrame(() => {
      programmaticScrollRef.current = false;
    });
    pendingAnchorRef.current = null;
  }, [visibleMessages.length]);

  useLayoutEffect(() => {
    if (pendingAnchorRef.current) {
      return;
    }
    const el = scrollRef.current;
    if (!el) {
      return;
    }
    const sel = window.getSelection();
    const hasSelection = sel !== null && !sel.isCollapsed;
    if (hasSelection) {
      return;
    }
    if (forceScrollBottomRef.current || isAtBottomRef.current) {
      snapPeerBottom(el);
      if (!loading) {
        forceScrollBottomRef.current = false;
      }
      isAtBottomRef.current = true;
      setScrolledUp(false);
    }
  }, [
    visibleMessages.length,
    lastMsgId,
    loading,
    target.sender.missionId,
    target.sender.workerId,
    target.receiver.missionId,
    target.receiver.workerId,
  ]);

  // why: the terminal drawer changes how tall the list is without changing what is in it, and the reader must stay where they were
  useViewportResizeAnchor(
    scrollRef,
    `${target.sender.missionId}:${target.sender.workerId}:${target.receiver.missionId}:${target.receiver.workerId}`,
    {
      pinned: () => isAtBottomRef.current,
      held: () => pendingAnchorRef.current !== null,
      guard: programmaticScrollRef,
    },
  );

  useEffect(() => {
    function onKey(e: globalThis.KeyboardEvent) {
      if (isTerminalKeyTarget(e.target)) {
        return;
      }
      if (e.key === "Escape" || (e.altKey && e.key === "ArrowLeft")) {
        e.preventDefault();
        onBack();
      }
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onBack]);

  async function submitAdminMessage() {
    const trimmed = text.trim();
    if (!trimmed || sending) {
      return;
    }
    const tooLarge = messageTooLargeError(trimmed);
    if (tooLarge) {
      setErr(tooLarge);
      return;
    }
    setErr(null);
    setSending(true);
    try {
      forceScrollBottomRef.current = true;
      await onSendAdminInterject(trimmed);
      setText((current) => draftAfterSend(current, text));
    } catch (eObj) {
      setErr(eObj instanceof Error ? eObj.message : "Failed sending Admin message.");
    } finally {
      setSending(false);
    }
  }

  function handleSubmit(e: FormEvent) {
    e.preventDefault();
    void submitAdminMessage();
  }

  function handleKeyDown(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (e.key === "Enter" && !e.shiftKey && !isImeComposing(e)) {
      e.preventDefault();
      void submitAdminMessage();
    }
  }

  const { sender, receiver } = target;

  return (
    <main className="chat-pane peer-convo-pane" aria-label={`Peek conversation between ${sender.name} and ${receiver.name}`}>
      <header className="chat-header peer-convo-header">
        <div className="chat-header-left">
          {leftRailCollapsed && onExpandLeftRail && (
            <button
              type="button"
              className="rail-toggle-btn"
              data-action="expand-left-rail"
              onClick={onExpandLeftRail}
              aria-label="Expand sidebar"
              title="Expand sidebar (Ctrl+B)"
            >
              <PanelLeftIcon size={15} />
            </button>
          )}
          <button
            type="button"
            className="back-icon-btn"
            data-action="peer-convo-back"
            onClick={onBack}
            aria-label="Back to room"
            title="Back (Esc)"
          >
            ←
          </button>
          <div className="peer-pair-lockup">
            <button
              type="button"
              className="peer-chip-btn"
              onClick={() => onOpenParticipantRoom(sender)}
              title={`Open direct chat with ${sender.name}`}
            >
              <AvatarPortrait
                avatarId={sender.avatar}
                name={sender.name}
                size={24}
                isCaptain={sender.isCaptain}
              />
              <span className="peer-chip-name">{sender.name}</span>
              <span className="peer-chip-role">Sender</span>
            </button>
            <span className="peer-pair-arrow" aria-hidden="true">↔</span>
            <button
              type="button"
              className="peer-chip-btn"
              onClick={() => onOpenParticipantRoom(receiver)}
              title={`Open direct chat with ${receiver.name}`}
            >
              <AvatarPortrait
                avatarId={receiver.avatar}
                name={receiver.name}
                size={24}
                isCaptain={receiver.isCaptain}
              />
              <span className="peer-chip-name">{receiver.name}</span>
              <span className="peer-chip-role">Receiver</span>
            </button>
          </div>
          <span className="tiny-tag tiny-tag-muted">
            <span className="tiny-tag-text">Peeking convo</span>
          </span>
        </div>

        <div className="chat-header-right">
          <span className="peer-admin-hint">
            Messages here go to both <strong>{sender.name}</strong> &amp;{" "}
            <strong>{receiver.name}</strong>
          </span>
          <TerminalTrigger />
          {rightRailCollapsed && onExpandRightRail && (
            <button
              type="button"
              className="rail-toggle-btn"
              data-action="expand-right-rail"
              onClick={onExpandRightRail}
              aria-label="Expand crew and workspace panel"
              title="Expand Crew & Workspace panel (Ctrl+Shift+B)"
            >
              <PanelRightIcon size={15} />
            </button>
          )}
        </div>
      </header>

      <div className="chat-body-stage">
        <div className="chat-scroll-pane">
          <div
            className="chat-scroll"
            ref={scrollRef}
            onScroll={(e) => {
              if (programmaticScrollRef.current) {
                return;
              }
              const el = e.currentTarget;
              const distFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
              const atBottom = distFromBottom <= 48;
              isAtBottomRef.current = atBottom;
              if (atBottom) {
                setScrolledUp(false);
                if (windowStartId !== null && messages.length <= visibleCount) {
                  setWindowStartId(null);
                }
              } else {
                if (windowStartId === null && visibleMessages.length > 0) {
                  setWindowStartId(visibleMessages[0]!.id);
                }
                setScrolledUp(distFromBottom > 180);
              }
              if (el.scrollTop <= 72 && hiddenCount > 0) {
                handleLoadOlder();
              }
            }}
          >
          <div className="chat-thread peer-thread">
            {hiddenCount > 0 && (
              <div className="chat-load-older-wrap">
                <button
                  type="button"
                  className="chat-load-older-btn"
                  data-action="load-older-peer"
                  onClick={handleLoadOlder}
                >
                  Load older messages ({hiddenCount} earlier)
                </button>
              </div>
            )}
            {loading && messages.length === 0 ? (
              <div className="chat-empty-inline">Loading agent conversation...</div>
            ) : messages.length === 0 ? (
              <div className="chat-empty-inline">
                No direct messages exchanged between <strong>{sender.name}</strong> and{" "}
                <strong>{receiver.name}</strong> yet. Send an Admin message below to steer both of
                them.
              </div>
            ) : (
              visibleMessages.map((m) => {
                const timeLabel = formatClockTime(m.created_at);
                if (m.relation === "admin_interject" || m.sender_role === "admin") {
                  return (
                    <div
                      key={m.id}
                      className="msg-admin-bubble"
                      data-admin-bubble
                      role="note"
                    >
                      <div className="msg-admin-head">
                        <span className="msg-admin-badge">
                          <span aria-hidden="true">★</span>
                          <span>ADMIN</span>
                        </span>
                        <span className="msg-admin-scope">
                          Sent to {sender.name} &amp; {receiver.name}
                        </span>
                        {timeLabel && <span className="msg-admin-time">{timeLabel}</span>}
                      </div>
                      <div className="msg-admin-body">
                        {m.body.trim().length > 0 && (
                          <MarkdownBody
                            text={m.body}
                            missionId={target.receiver.missionId}
                            sharedDir={sharedDir}
                            resolveWorkspaceRawUrl={resolveWorkspaceRawUrl}
                            onOpenWorkspaceFile={onOpenWorkspaceFile}
                          />
                        )}
                        <MessageAttachmentGrid
                          attachments={m.attachments}
                          resolveWorkspaceRawUrl={resolveWorkspaceRawUrl}
                          onOpenWorkspaceFile={onOpenWorkspaceFile}
                        />
                      </div>
                    </div>
                  );
                }

                const isReceiverSpeaking = matchesParticipant(m, receiver);
                const speaker = isReceiverSpeaking ? receiver : sender;
                const roleLabel = isReceiverSpeaking ? "Receiver" : "Sender";
                return (
                  <div
                    key={m.id}
                    data-peer-side={isReceiverSpeaking ? "receiver" : "sender"}
                    className={`msg-row ${isReceiverSpeaking ? "peer-row-receiver" : "peer-row-sender"}`}
                  >
                    {!isReceiverSpeaking && (
                      <AvatarPortrait
                        avatarId={speaker.avatar}
                        name={speaker.name}
                        size={26}
                        isCaptain={speaker.isCaptain}
                      />
                    )}
                    <div
                      className={`msg-bubble ${isReceiverSpeaking ? "peer-bubble-receiver" : "peer-bubble-sender"}`}
                    >
                      <div className="msg-meta">
                        <span className="msg-sender">{m.sender_name || speaker.name}</span>
                        <span className="peer-side-tag">{roleLabel}</span>
                        {timeLabel && <span className="peer-msg-time">{timeLabel}</span>}
                      </div>
                      <div className="msg-text">
                        {(!m.attachments || m.attachments.length === 0) &&
                        isSilentReplyBody(m.body) ? (
                          <span className="msg-silent-inline" data-silent-receipt="true">
                            ✓ {SILENT_RECEIPT_SHORT_LABEL}
                          </span>
                        ) : (
                          m.body.trim().length > 0 && (
                            <MarkdownBody
                              text={m.body}
                              missionId={target.receiver.missionId}
                              sharedDir={sharedDir}
                              resolveWorkspaceRawUrl={resolveWorkspaceRawUrl}
                              onOpenWorkspaceFile={onOpenWorkspaceFile}
                            />
                          )
                        )}
                        <MessageAttachmentGrid
                          attachments={m.attachments}
                          resolveWorkspaceRawUrl={resolveWorkspaceRawUrl}
                          onOpenWorkspaceFile={onOpenWorkspaceFile}
                        />
                      </div>
                    </div>
                    {isReceiverSpeaking && (
                      <AvatarPortrait
                        avatarId={speaker.avatar}
                        name={speaker.name}
                        size={26}
                        isCaptain={speaker.isCaptain}
                      />
                    )}
                  </div>
                );
              })
            )}
          </div>
          </div>
          {scrolledUp && (
            <div className="scroll-latest-dock">
              <div className="scroll-latest-track">
                <button
                  type="button"
                  className="scroll-latest-btn"
                  data-action="scroll-to-latest"
                  onClick={() => {
                    const el = scrollRef.current;
                    if (el) {
                      el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
                    }
                    forceScrollBottomRef.current = true;
                    isAtBottomRef.current = true;
                    setWindowStartId(null);
                    setScrolledUp(false);
                  }}
                  title="Jump to latest message"
                >
                  <span className="scroll-latest-arrow" aria-hidden="true">↓</span>
                  <span>Latest message</span>
                </button>
              </div>
            </div>
          )}
        </div>
      </div>

      <div className="composer-wrap">
        <div className="composer-shell">
          {err && (
            <div className="composer-err" role="alert">
              <span>{err}</span>
            </div>
          )}
          <form className="composer-box composer-box-admin" onSubmit={handleSubmit}>
            <span className="composer-admin-pill" aria-hidden="true">
              ★ ADMIN
            </span>
            <AutoGrowTextarea
              aria-label={`Interject as Admin to ${sender.name} and ${receiver.name}`}
              className="composer-input"
              value={text}
              onChange={(e) => setText(e.target.value)}
              onKeyDown={handleKeyDown}
              placeholder={`Message both ${sender.name} and ${receiver.name} as Admin...`}
            />
            <button
              type="submit"
              className="composer-send-circle composer-send-admin"
              aria-label="Send Admin broadcast"
              title="Send to both agents (Enter)"
              disabled={sending || text.trim().length === 0}
            >
              ↑
            </button>
          </form>
        </div>
      </div>
    </main>
  );
});
