import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AvatarPortrait } from "./Avatars";
import type {
  AgentRunStatus,
  BroadcastChatRequest,
  BroadcastChatResponse,
  Mission,
  Project,
  Worker,
} from "../api/types";
import { messageTooLargeError } from "../lib/composerSend";
import {
  classifyWorkerActivity,
  isRunStateBusy,
  useActivityClockSecs,
  useInactiveThresholdMins,
} from "../utils/workerActivity";

const DRAFT_STORAGE_KEY = "helmroom.broadcastDraft.v1";

type AudienceMode = "all" | "project" | "pick";

interface Props {
  readonly open: boolean;
  readonly missions: readonly Mission[];
  readonly projects: readonly Project[];
  readonly workersByMission: ReadonlyMap<string, readonly Worker[]>;
  readonly captainRunStates: Readonly<Record<string, AgentRunStatus>>;
  readonly workerRunStates?: Readonly<Record<string, AgentRunStatus>>;
  readonly selectedProjectId: string | null;
  readonly onClose: () => void;
  readonly onBroadcast: (payload: BroadcastChatRequest) => Promise<BroadcastChatResponse>;
  readonly onSelectRecipient: (missionId: string, workerId: string | null) => void;
}

export function BroadcastIcon({
  size = 14,
  className = "",
}: {
  readonly size?: number;
  readonly className?: string;
}) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
      aria-hidden="true"
    >
      <path d="M2.5 9.2V6.8a1 1 0 0 1 1-1H6l4.6-2.5a.6.6 0 0 1 .9.52v8.36a.6.6 0 0 1-.9.52L6 10.2H3.5a1 1 0 0 1-1-1Z" />
      <path d="M5 10.2 5.7 13a.8.8 0 0 0 .78.6h.82a.6.6 0 0 0 .58-.75L7.3 10.2" />
      <path d="M13 6a3.1 3.1 0 0 1 0 4" />
    </svg>
  );
}

function readStoredDraft(): string {
  try {
    return sessionStorage.getItem(DRAFT_STORAGE_KEY) ?? "";
  } catch {
    return "";
  }
}

function writeStoredDraft(value: string): void {
  try {
    if (value.length === 0) {
      sessionStorage.removeItem(DRAFT_STORAGE_KEY);
    } else {
      sessionStorage.setItem(DRAFT_STORAGE_KEY, value);
    }
  } catch {
    return;
  }
}

export function BroadcastModal({
  open,
  missions,
  projects,
  workersByMission,
  captainRunStates,
  workerRunStates = {},
  selectedProjectId,
  onClose,
  onBroadcast,
  onSelectRecipient,
}: Props) {
  const inactiveThresholdMins = useInactiveThresholdMins();
  const activityNowSecs = useActivityClockSecs();
  const activeCaptains = useMemo(
    () => missions.filter((m) => m.status === "active"),
    [missions],
  );
  const projectMap = useMemo(() => {
    const map = new Map<string, Project>();
    for (const p of projects) {
      map.set(p.id, p);
    }
    return map;
  }, [projects]);
  const missionMap = useMemo(() => {
    const map = new Map<string, Mission>();
    for (const m of missions) {
      map.set(m.id, m);
    }
    return map;
  }, [missions]);
  const workerMap = useMemo(() => {
    const map = new Map<string, Worker>();
    for (const workers of workersByMission.values()) {
      for (const w of workers) {
        map.set(w.id, w);
      }
    }
    return map;
  }, [workersByMission]);

  const activeCountByProject = useMemo(() => {
    const counts = new Map<string, number>();
    for (const m of activeCaptains) {
      if (m.project_id) {
        counts.set(m.project_id, (counts.get(m.project_id) ?? 0) + 1);
      }
    }
    return counts;
  }, [activeCaptains]);

  const [mode, setMode] = useState<AudienceMode>("all");
  const [projectFilterId, setProjectFilterId] = useState<string>("");
  const [pickedIds, setPickedIds] = useState<ReadonlySet<string>>(() => new Set());
  const [includeCrewmates, setIncludeCrewmates] = useState(false);
  const [draft, setDraft] = useState<string>(() => readStoredDraft());
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [receipt, setReceipt] = useState<BroadcastChatResponse | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const wasOpenRef = useRef(false);

  const defaultProjectId = useMemo(() => {
    if (selectedProjectId && (activeCountByProject.get(selectedProjectId) ?? 0) > 0) {
      return selectedProjectId;
    }
    const firstWithCaptains = projects.find((p) => (activeCountByProject.get(p.id) ?? 0) > 0);
    return firstWithCaptains?.id ?? projects[0]?.id ?? "";
  }, [selectedProjectId, projects, activeCountByProject]);

  useEffect(() => {
    const wasOpen = wasOpenRef.current;
    wasOpenRef.current = open;
    if (!open || wasOpen) {
      return;
    }
    setError(null);
    setReceipt(null);
    setMode("all");
    setProjectFilterId(defaultProjectId);
    setPickedIds(new Set(activeCaptains.map((m) => m.id)));
    setIncludeCrewmates(false);
    setDraft(readStoredDraft());
    const raf = window.requestAnimationFrame(() => {
      textareaRef.current?.focus();
    });
    return () => window.cancelAnimationFrame(raf);
  }, [open, defaultProjectId, activeCaptains]);

  useEffect(() => {
    if (!open) {
      return;
    }
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape" && !sending) {
        e.preventDefault();
        onClose();
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, sending, onClose]);

  const targetCaptains = useMemo(() => {
    if (mode === "all") {
      return activeCaptains;
    }
    if (mode === "project") {
      if (!projectFilterId) {
        return [];
      }
      return activeCaptains.filter((m) => m.project_id === projectFilterId);
    }
    return activeCaptains.filter((m) => pickedIds.has(m.id));
  }, [mode, activeCaptains, projectFilterId, pickedIds]);

  const { liveCrewmateCount, inactiveCrewmateCount } = useMemo(() => {
    let live = 0;
    let inactive = 0;
    for (const captain of targetCaptains) {
      const crew = workersByMission.get(captain.id);
      if (!crew) {
        continue;
      }
      for (const worker of crew) {
        const activity = classifyWorkerActivity(
          worker,
          workerRunStates[worker.id] ?? null,
          activityNowSecs,
          inactiveThresholdMins,
        );
        if (activity === "live") {
          live += 1;
        } else if (activity === "inactive") {
          inactive += 1;
        }
      }
    }
    return { liveCrewmateCount: live, inactiveCrewmateCount: inactive };
  }, [targetCaptains, workersByMission, workerRunStates, activityNowSecs, inactiveThresholdMins]);

  const handleDraftChange = useCallback((next: string) => {
    setDraft(next);
    writeStoredDraft(next);
    setError(null);
  }, []);

  const togglePicked = useCallback((missionId: string) => {
    setPickedIds((prev) => {
      const next = new Set(prev);
      if (next.has(missionId)) {
        next.delete(missionId);
      } else {
        next.add(missionId);
      }
      return next;
    });
    setError(null);
  }, []);

  const handleSend = useCallback(async () => {
    const trimmed = draft.trim();
    if (!trimmed || targetCaptains.length === 0 || sending) {
      return;
    }
    const tooLarge = messageTooLargeError(trimmed);
    if (tooLarge) {
      setError(tooLarge);
      return;
    }
    setSending(true);
    setError(null);
    const payload: BroadcastChatRequest =
      mode === "all"
        ? { body: trimmed, include_crewmates: includeCrewmates }
        : mode === "project"
          ? { body: trimmed, project_id: projectFilterId, include_crewmates: includeCrewmates }
          : {
              body: trimmed,
              mission_ids: targetCaptains.map((m) => m.id),
              include_crewmates: includeCrewmates,
            };

    try {
      const res = await onBroadcast(payload);
      setReceipt(res);
      if (res.failed_count === 0) {
        setDraft("");
        writeStoredDraft("");
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to broadcast message.");
    } finally {
      setSending(false);
    }
  }, [draft, targetCaptains, sending, mode, projectFilterId, includeCrewmates, onBroadcast]);

  const handleSendAnother = useCallback(() => {
    setReceipt(null);
    setError(null);
    window.requestAnimationFrame(() => {
      textareaRef.current?.focus();
    });
  }, []);

  if (!open) {
    return null;
  }

  const targetCount = targetCaptains.length;
  const totalNonTerminalCrewmates = liveCrewmateCount + inactiveCrewmateCount;
  const effectiveCrewmateCount = includeCrewmates ? totalNonTerminalCrewmates : 0;
  const previewCaptains = targetCaptains.slice(0, 6);
  const overflowCount = Math.max(0, targetCount - previewCaptains.length);
  const captainLabel = `${targetCount} ${targetCount === 1 ? "Captain" : "Captains"}`;
  const crewmateLabel = `${effectiveCrewmateCount} ${effectiveCrewmateCount === 1 ? "Crewmate" : "Crewmates"}`;
  const ctaLabel = sending
    ? "Broadcasting..."
    : effectiveCrewmateCount > 0
      ? `Broadcast to ${captainLabel} + ${crewmateLabel}`
      : `Broadcast to ${captainLabel}`;
  const receiptHasCrewmates = Boolean(receipt?.results.some((r) => Boolean(r.worker_id)));

  const receiptTone = receipt
    ? receipt.failed_count === 0
      ? "ok"
      : receipt.delivered_count > 0
        ? "warn"
        : "danger"
    : "ok";

  return (
    <div
      className="broadcast-backdrop"
      role="presentation"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget && !sending) {
          onClose();
        }
      }}
    >
      <div
        className="broadcast-modal"
        role="dialog"
        aria-modal="true"
        aria-label="Broadcast to Captains"
        data-broadcast-modal="true"
      >
        <div className="broadcast-head">
          <div className="broadcast-head-main">
            <span className="broadcast-head-icon">
              <BroadcastIcon size={16} />
            </span>
            <div>
              <h2 className="broadcast-title">Broadcast to Captains</h2>
              <p className="broadcast-subtitle">
                Send one message across your active Captains in a single step.
              </p>
            </div>
          </div>
          <button
            type="button"
            className="icon-btn"
            aria-label="Close broadcast modal"
            disabled={sending}
            onClick={onClose}
          >
            ✕
          </button>
        </div>

        <div className="broadcast-body">
          {receipt ? (
            <div className="broadcast-receipt" data-broadcast-receipt="true">
              <div className={`broadcast-receipt-banner broadcast-receipt-banner-${receiptTone}`}>
                <span className="broadcast-receipt-headline">
                  Delivered to {receipt.delivered_count}/{receipt.total_targeted}{" "}
                  {receiptHasCrewmates
                    ? receipt.total_targeted === 1
                      ? "recipient"
                      : "recipients"
                    : receipt.total_targeted === 1
                      ? "Captain"
                      : "Captains"}
                  {receipt.failed_count > 0 ? ` · ${receipt.failed_count} failed` : ""}
                </span>
                <span className="broadcast-receipt-hint">
                  {receiptHasCrewmates
                    ? "Click any Captain or Crewmate to open their chatroom."
                    : "Click any Captain to open their chatroom."}
                </span>
              </div>

              <div className="broadcast-receipt-list" role="list">
                {receipt.results.map((item) => {
                  const mission = missionMap.get(item.mission_id);
                  const isCrewmate = Boolean(item.worker_id);
                  const worker = item.worker_id ? workerMap.get(item.worker_id) : undefined;
                  const displayName = isCrewmate
                    ? (item.worker_name ?? item.worker_id ?? "Crewmate")
                    : item.captain_name;
                  return (
                    <button
                      key={`${item.mission_id}:${item.worker_id ?? "captain"}`}
                      type="button"
                      role="listitem"
                      data-receipt-role={isCrewmate ? "crewmate" : "captain"}
                      className={`broadcast-receipt-row ${item.delivered ? "" : "broadcast-receipt-row-failed"}`}
                      onClick={() => {
                        onSelectRecipient(item.mission_id, item.worker_id ?? null);
                        onClose();
                      }}
                    >
                      <AvatarPortrait
                        avatarId={isCrewmate ? (worker?.avatar ?? "") : (mission?.captain_avatar ?? "")}
                        name={displayName}
                        size={24}
                        isCaptain={!isCrewmate}
                      />
                      <span className="broadcast-receipt-row-meta">
                        <span className="broadcast-receipt-title-row">
                          <span className="broadcast-receipt-name">{displayName}</span>
                          <span
                            className={`broadcast-role-badge ${isCrewmate ? "broadcast-role-crewmate" : "broadcast-role-captain"}`}
                          >
                            {isCrewmate ? "Crewmate" : "Captain"}
                          </span>
                          {isCrewmate && (
                            <span className="broadcast-receipt-parent">
                              under {item.captain_name}
                            </span>
                          )}
                        </span>
                        {item.error && (
                          <span className="broadcast-receipt-error">{item.error}</span>
                        )}
                      </span>
                      <span
                        className={`broadcast-status-pill ${item.delivered ? "broadcast-status-ok" : "broadcast-status-fail"}`}
                      >
                        {item.delivered ? "Delivered" : "Failed"}
                      </span>
                    </button>
                  );
                })}
              </div>

              <div className="broadcast-foot">
                <button
                  type="button"
                  className="btn-pill btn-pill-ghost"
                  onClick={handleSendAnother}
                >
                  Send another
                </button>
                <button
                  type="button"
                  className="btn-pill btn-pill-accent"
                  onClick={onClose}
                >
                  Done
                </button>
              </div>
            </div>
          ) : (
            <>
              <div className="broadcast-audience">
                <div className="broadcast-mode-tabs" role="tablist" aria-label="Broadcast audience">
                  <button
                    type="button"
                    role="tab"
                    data-broadcast-mode="all"
                    aria-selected={mode === "all"}
                    className={`broadcast-mode-pill ${mode === "all" ? "broadcast-mode-pill-active" : ""}`}
                    onClick={() => {
                      setMode("all");
                      setError(null);
                    }}
                  >
                    All Captains ({activeCaptains.length})
                  </button>
                  <button
                    type="button"
                    role="tab"
                    data-broadcast-mode="project"
                    aria-selected={mode === "project"}
                    className={`broadcast-mode-pill ${mode === "project" ? "broadcast-mode-pill-active" : ""}`}
                    onClick={() => {
                      setMode("project");
                      setError(null);
                    }}
                  >
                    By Project
                  </button>
                  <button
                    type="button"
                    role="tab"
                    data-broadcast-mode="pick"
                    aria-selected={mode === "pick"}
                    className={`broadcast-mode-pill ${mode === "pick" ? "broadcast-mode-pill-active" : ""}`}
                    onClick={() => {
                      setMode("pick");
                      setError(null);
                    }}
                  >
                    Pick Captains
                  </button>
                </div>

                {mode === "project" && (
                  <div className="broadcast-project-picker">
                    {projects.length === 0 ? (
                      <div className="broadcast-empty-note">
                        No projects created yet. Switch to All Captains or Pick Captains.
                      </div>
                    ) : (
                      <select
                        className="broadcast-project-select"
                        aria-label="Filter by project"
                        value={projectFilterId}
                        onChange={(e) => {
                          setProjectFilterId(e.target.value);
                          setError(null);
                        }}
                      >
                        {projects.map((p) => {
                          const count = activeCountByProject.get(p.id) ?? 0;
                          return (
                            <option key={p.id} value={p.id}>
                              {p.name} ({count} active {count === 1 ? "Captain" : "Captains"})
                            </option>
                          );
                        })}
                      </select>
                    )}
                  </div>
                )}

                {mode === "pick" && (
                  <div className="broadcast-picker-panel">
                    <div className="broadcast-picker-toolbar">
                      <span className="broadcast-picker-count">
                        {targetCount} of {activeCaptains.length} selected
                      </span>
                      <div className="broadcast-picker-actions">
                        <button
                          type="button"
                          className="broadcast-link-btn"
                          onClick={() => setPickedIds(new Set(activeCaptains.map((m) => m.id)))}
                        >
                          Select all
                        </button>
                        <button
                          type="button"
                          className="broadcast-link-btn"
                          onClick={() => setPickedIds(new Set())}
                        >
                          Clear
                        </button>
                      </div>
                    </div>
                    {activeCaptains.length === 0 ? (
                      <div className="broadcast-empty-note">No active Captains available.</div>
                    ) : (
                      <div className="broadcast-picker-list" role="group" aria-label="Select Captains">
                        {activeCaptains.map((m) => {
                          const checked = pickedIds.has(m.id);
                          const busy = isRunStateBusy(captainRunStates[m.id]);
                          const proj = m.project_id ? projectMap.get(m.project_id) : undefined;
                          return (
                            <label
                              key={m.id}
                              className={`broadcast-picker-item ${checked ? "broadcast-picker-item-checked" : ""}`}
                            >
                              <input
                                type="checkbox"
                                checked={checked}
                                onChange={() => togglePicked(m.id)}
                              />
                              <AvatarPortrait
                                avatarId={m.captain_avatar}
                                name={m.captain_name}
                                size={22}
                                isCaptain
                              />
                              <span className="broadcast-picker-name">{m.captain_name}</span>
                              {proj && (
                                <span className="broadcast-picker-project">{proj.name}</span>
                              )}
                              <span
                                className={`broadcast-state-badge ${busy ? "broadcast-state-busy" : "broadcast-state-idle"}`}
                              >
                                {busy ? "Busy" : "Idle"}
                              </span>
                            </label>
                          );
                        })}
                      </div>
                    )}
                  </div>
                )}

                <label
                  className={`broadcast-crewmates-toggle ${includeCrewmates ? "broadcast-crewmates-toggle-on" : ""}`}
                  data-broadcast-crewmates-toggle="true"
                >
                  <input
                    type="checkbox"
                    checked={includeCrewmates}
                    disabled={sending}
                    onChange={(e) => {
                      setIncludeCrewmates(e.target.checked);
                      setError(null);
                    }}
                  />
                  <span className="broadcast-crewmates-label">
                    Also include active crewmates (
                    {inactiveCrewmateCount > 0
                      ? `+${liveCrewmateCount} live · ${inactiveCrewmateCount} inactive`
                      : `+${liveCrewmateCount}`}
                    )
                  </span>
                </label>

                <div className="broadcast-preview-strip" data-broadcast-preview="true">
                  {targetCount > 0 ? (
                    <>
                      <div className="broadcast-preview-avatars" aria-hidden="true">
                        {previewCaptains.map((m) => (
                          <span
                            key={m.id}
                            className="broadcast-preview-avatar"
                            title={m.captain_name}
                          >
                            <AvatarPortrait
                              avatarId={m.captain_avatar}
                              name={m.captain_name}
                              size={20}
                              isCaptain
                            />
                          </span>
                        ))}
                        {overflowCount > 0 && (
                          <span className="broadcast-preview-more">+{overflowCount}</span>
                        )}
                      </div>
                      <span className="broadcast-preview-label">
                        Sending to {targetCount} active{" "}
                        {targetCount === 1 ? "Captain" : "Captains"}
                        {effectiveCrewmateCount > 0
                          ? inactiveCrewmateCount > 0
                            ? ` + ${effectiveCrewmateCount} ${effectiveCrewmateCount === 1 ? "Crewmate" : "Crewmates"} (${liveCrewmateCount} live · ${inactiveCrewmateCount} inactive)`
                            : ` + ${liveCrewmateCount} active ${liveCrewmateCount === 1 ? "Crewmate" : "Crewmates"}`
                          : ""}
                      </span>
                    </>
                  ) : (
                    <span className="broadcast-preview-label broadcast-preview-empty">
                      No active Captains selected
                    </span>
                  )}
                </div>
              </div>

              <div className="broadcast-composer">
                <textarea
                  ref={textareaRef}
                  className="broadcast-textarea"
                  rows={5}
                  value={draft}
                  disabled={sending}
                  placeholder="Write a message to broadcast to the selected Captains..."
                  onChange={(e) => handleDraftChange(e.target.value)}
                  onKeyDown={(e) => {
                    if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
                      e.preventDefault();
                      void handleSend();
                    }
                  }}
                />
                {error && (
                  <div className="broadcast-error" role="alert">
                    {error}
                  </div>
                )}
              </div>

              <div className="broadcast-foot">
                <span className="broadcast-shortcut-hint">Ctrl+Enter to broadcast</span>
                <div className="broadcast-foot-actions">
                  <button
                    type="button"
                    className="btn-pill btn-pill-ghost"
                    disabled={sending}
                    onClick={onClose}
                  >
                    Cancel
                  </button>
                  <button
                    type="button"
                    className="btn-pill btn-pill-accent"
                    data-broadcast-submit="true"
                    disabled={sending || draft.trim().length === 0 || targetCount === 0}
                    onClick={() => void handleSend()}
                  >
                    {ctaLabel}
                  </button>
                </div>
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
