import { useCallback, useEffect, useMemo, useState, type FormEvent } from "react";
import type { CaptainClient } from "../api/client";
import type {
  Mission,
  OverlapPolicy,
  PreviewScheduleResponse,
  ScheduleKind,
  ScheduleRun,
  ScheduledPrompt,
  Worker,
} from "../api/types";
import { PanelLeftIcon } from "./Avatars";
import { Modal } from "./Modal";

export type FilterTab = "scheduled" | "captain" | "paused" | "audit";
export type SchedulesPanelMode = "page" | "modal";
type IntervalUnit = "minutes" | "hours" | "days" | "seconds";

const AUDIT_RETENTION_SECS = 24 * 60 * 60;

interface Props {
  readonly client: CaptainClient;
  readonly missions: readonly Mission[];
  readonly workersByMission: ReadonlyMap<string, readonly Worker[]>;
  readonly selectedMissionId: string | null;
  readonly schedules: readonly ScheduledPrompt[];
  readonly leftRailCollapsed?: boolean;
  readonly onExpandLeftRail?: () => void;
  readonly onRefreshSchedules: () => Promise<void>;
  readonly onJumpToTarget: (missionId: string, workerId: string | null) => void;
  readonly onClose: () => void;
  readonly mode?: SchedulesPanelMode;
  readonly initialFilter?: FilterTab;
  readonly openSeq?: number;
  readonly onExpandToFullPage?: () => void;
}

interface ComposerDraft {
  readonly missionId: string;
  readonly workerId: string;
  readonly name: string;
  readonly prompt: string;
  readonly kind: ScheduleKind;
  readonly intervalValue: string;
  readonly intervalUnit: IntervalUnit;
  readonly cronExpr: string;
  readonly tzOffsetMins: number;
  readonly tzLabel: string;
  readonly runAtLocal: string;
  readonly overlapPolicy: OverlapPolicy;
}

export function isExpiredOrCompletedSchedule(s: ScheduledPrompt, nowSecs: number): boolean {
  if (s.status === "completed") {
    return true;
  }
  if (
    s.kind === "once" &&
    (s.next_run_at === null || (s.run_at !== null && s.run_at <= nowSecs && s.status !== "active"))
  ) {
    return true;
  }
  return false;
}

function auditPurgeDeadlineSecs(s: ScheduledPrompt): number {
  const candidates: number[] = [];
  if (s.status === "completed") {
    const base = s.last_run_at ?? s.updated_at ?? s.created_at;
    candidates.push(base + AUDIT_RETENTION_SECS);
  }
  if (s.kind === "once" && s.run_at !== null) {
    candidates.push(s.run_at + AUDIT_RETENTION_SECS);
  }
  if (candidates.length === 0) {
    return (s.last_run_at ?? s.updated_at ?? s.created_at) + AUDIT_RETENTION_SECS;
  }
  return Math.min(...candidates);
}

function auditEventTimestamp(s: ScheduledPrompt): number {
  return s.last_run_at ?? s.run_at ?? s.updated_at ?? s.created_at;
}

function detectLocalTimezone(): { readonly offsetMins: number; readonly label: string } {
  const offsetMins = -new Date().getTimezoneOffset();
  let label = formatOffsetLabel(offsetMins);
  try {
    const iana = Intl.DateTimeFormat().resolvedOptions().timeZone;
    if (iana && iana.trim().length > 0) {
      label = iana.trim();
    }
  } catch {
    return { offsetMins, label };
  }
  return { offsetMins, label };
}

function formatOffsetLabel(offsetMins: number): string {
  if (offsetMins === 0) {
    return "UTC";
  }
  const sign = offsetMins < 0 ? "-" : "+";
  const abs = Math.abs(offsetMins);
  const h = String(Math.floor(abs / 60)).padStart(2, "0");
  const m = String(abs % 60).padStart(2, "0");
  return `UTC${sign}${h}:${m}`;
}

function toLocalDatetimeInput(unixSecs: number): string {
  const d = new Date(unixSecs * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function parseLocalDatetimeInput(raw: string): number | null {
  if (!raw.trim()) {
    return null;
  }
  const ms = Date.parse(raw);
  if (!Number.isFinite(ms)) {
    return null;
  }
  return Math.floor(ms / 1000);
}

function splitInterval(secs: number): { readonly value: string; readonly unit: IntervalUnit } {
  if (secs > 0 && secs % 86_400 === 0) {
    return { value: String(secs / 86_400), unit: "days" };
  }
  if (secs > 0 && secs % 3600 === 0) {
    return { value: String(secs / 3600), unit: "hours" };
  }
  if (secs > 0 && secs % 60 === 0) {
    return { value: String(secs / 60), unit: "minutes" };
  }
  return { value: String(Math.max(60, secs)), unit: "seconds" };
}

function combineIntervalSecs(value: string, unit: IntervalUnit): number | null {
  const parsed = Number.parseInt(value.trim(), 10);
  if (!Number.isFinite(parsed) || parsed <= 0) {
    return null;
  }
  const mult = unit === "days" ? 86_400 : unit === "hours" ? 3600 : unit === "minutes" ? 60 : 1;
  return parsed * mult;
}

function formatCadenceSummary(s: ScheduledPrompt): string {
  if (s.kind === "interval") {
    const secs = s.interval_secs ?? 0;
    if (secs >= 86_400 && secs % 86_400 === 0) {
      const d = secs / 86_400;
      return d === 1 ? "Every day" : `Every ${d} days`;
    }
    if (secs >= 3600 && secs % 3600 === 0) {
      const h = secs / 3600;
      return h === 1 ? "Every hour" : `Every ${h} hours`;
    }
    if (secs >= 60 && secs % 60 === 0) {
      const m = secs / 60;
      return m === 1 ? "Every minute" : `Every ${m} min`;
    }
    return `Every ${secs}s`;
  }
  if (s.kind === "cron") {
    return `Cron ${s.cron_expr ?? "* * * * *"} (${s.tz_label || formatOffsetLabel(s.tz_offset_mins)})`;
  }
  if (s.run_at) {
    return `Once · ${formatLocalTimestamp(s.run_at)}`;
  }
  return "One-shot";
}

function formatLocalTimestamp(unixSecs: number): string {
  const d = new Date(unixSecs * 1000);
  return d.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function formatClockHMS(unixSecs: number): string {
  const d = new Date(unixSecs * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

function formatCountdown(
  nextRunAt: number | null,
  status: ScheduledPrompt["status"],
  nowSecs: number,
): string {
  if (status === "paused") {
    return "Paused";
  }
  if (status === "completed") {
    return "Completed";
  }
  if (!nextRunAt) {
    return "Unscheduled";
  }
  const diff = nextRunAt - nowSecs;
  if (diff <= 0) {
    return "Due now";
  }
  if (diff < 60) {
    return `in ${diff}s`;
  }
  if (diff < 3600) {
    const m = Math.floor(diff / 60);
    const s = diff % 60;
    return `in ${m}m ${String(s).padStart(2, "0")}s`;
  }
  if (diff < 86_400) {
    const h = Math.floor(diff / 3600);
    const m = Math.floor((diff % 3600) / 60);
    return `in ${h}h ${m}m`;
  }
  const days = Math.floor(diff / 86_400);
  const hrs = Math.floor((diff % 86_400) / 3600);
  return `in ${days}d ${hrs}h`;
}

function formatRelativeAgo(unixSecs: number, nowSecs: number): string {
  const diff = Math.max(0, nowSecs - unixSecs);
  if (diff < 5) {
    return "just now";
  }
  if (diff < 60) {
    return `${diff}s ago`;
  }
  if (diff < 3600) {
    return `${Math.floor(diff / 60)}m ago`;
  }
  if (diff < 86_400) {
    return `${Math.floor(diff / 3600)}h ago`;
  }
  return `${Math.floor(diff / 86_400)}d ago`;
}

function formatPurgeRemaining(remainingSecs: number): string {
  if (remainingSecs < 60) {
    return "<1m";
  }
  if (remainingSecs < 3600) {
    return `${Math.ceil(remainingSecs / 60)}m`;
  }
  const h = Math.floor(remainingSecs / 3600);
  const m = Math.floor((remainingSecs % 3600) / 60);
  return m > 0 ? `${h}h ${m}m` : `${h}h`;
}

function outcomeLabel(outcome: string): string {
  switch (outcome) {
    case "dispatched":
      return "Dispatched";
    case "skipped_busy":
      return "Skipped (busy)";
    case "failed":
      return "Failed";
    case "manual":
      return "Manual";
    default:
      return outcome;
  }
}

function auditOutcomeTag(s: ScheduledPrompt): {
  readonly label: string;
  readonly tone: "dispatched" | "manual" | "skipped_busy" | "failed" | "expired";
} {
  if (s.last_run_status === "dispatched") {
    return { label: "DISPATCHED", tone: "dispatched" };
  }
  if (s.last_run_status === "manual") {
    return { label: "MANUAL", tone: "manual" };
  }
  if (s.last_run_status === "skipped_busy") {
    return { label: "SKIPPED", tone: "skipped_busy" };
  }
  if (s.last_run_status === "failed") {
    return { label: "FAILED", tone: "failed" };
  }
  if (s.status === "completed") {
    return { label: "COMPLETED", tone: "dispatched" };
  }
  return { label: "EXPIRED", tone: "expired" };
}

function compactPromptSnippet(prompt: string): string {
  return prompt.replace(/\s+/g, " ").trim();
}

function isPromptExpandable(prompt: string): boolean {
  return prompt.length > 135 || prompt.includes("\n");
}

function createInitialDraft(
  defaultMissionId: string,
  editing: ScheduledPrompt | null,
): ComposerDraft {
  const tz = detectLocalTimezone();
  if (editing) {
    const split = splitInterval(editing.interval_secs ?? 900);
    return {
      missionId: editing.mission_id,
      workerId: editing.worker_id ?? "",
      name: editing.name,
      prompt: editing.prompt,
      kind: editing.kind,
      intervalValue: split.value,
      intervalUnit: split.unit,
      cronExpr: editing.cron_expr ?? "0 9 * * 1-5",
      tzOffsetMins: editing.tz_offset_mins,
      tzLabel: editing.tz_label || formatOffsetLabel(editing.tz_offset_mins),
      runAtLocal: toLocalDatetimeInput(editing.run_at ?? Math.floor(Date.now() / 1000) + 1800),
      overlapPolicy: editing.overlap_policy,
    };
  }
  return {
    missionId: defaultMissionId,
    workerId: "",
    name: "",
    prompt: "",
    kind: "interval",
    intervalValue: "15",
    intervalUnit: "minutes",
    cronExpr: "0 9 * * 1-5",
    tzOffsetMins: tz.offsetMins,
    tzLabel: tz.label,
    runAtLocal: toLocalDatetimeInput(Math.floor(Date.now() / 1000) + 1800),
    overlapPolicy: "skip_if_busy",
  };
}

export function SchedulesPanel({
  client,
  missions,
  workersByMission,
  selectedMissionId,
  schedules,
  leftRailCollapsed = false,
  onExpandLeftRail,
  onRefreshSchedules,
  onJumpToTarget,
  onClose,
  mode = "page",
  initialFilter,
  openSeq,
  onExpandToFullPage,
}: Props) {
  const isModal = mode === "modal";
  const [filter, setFilter] = useState<FilterTab>(() => initialFilter ?? "scheduled");
  const [nowSecs, setNowSecs] = useState(() => Math.floor(Date.now() / 1000));
  const [busyId, setBusyId] = useState<string | null>(null);
  const [clearingAudit, setClearingAudit] = useState(false);
  const [confirmClearAudit, setConfirmClearAudit] = useState(false);
  const [bannerErr, setBannerErr] = useState<string | null>(null);
  const [bannerOk, setBannerOk] = useState<string | null>(null);
  const [expandedRuns, setExpandedRuns] = useState<Record<string, boolean>>({});
  const [expandedPrompts, setExpandedPrompts] = useState<Record<string, boolean>>({});
  const [expandedAuditRows, setExpandedAuditRows] = useState<Record<string, boolean>>({});
  const [runsBySchedule, setRunsBySchedule] = useState<Record<string, readonly ScheduleRun[]>>({});
  const [loadingRuns, setLoadingRuns] = useState<Record<string, boolean>>({});
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  const [composerOpen, setComposerOpen] = useState(false);
  const [editingSchedule, setEditingSchedule] = useState<ScheduledPrompt | null>(null);
  const [draft, setDraft] = useState<ComposerDraft>(() =>
    createInitialDraft(selectedMissionId ?? missions[0]?.id ?? "", null),
  );
  const [saving, setSaving] = useState(false);
  const [formErr, setFormErr] = useState<string | null>(null);
  const [preview, setPreview] = useState<PreviewScheduleResponse | null>(null);
  const [previewErr, setPreviewErr] = useState<string | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);

  const localTz = useMemo(() => detectLocalTimezone(), []);

  useEffect(() => {
    const id = window.setInterval(() => {
      setNowSecs(Math.floor(Date.now() / 1000));
    }, 1000);
    return () => window.clearInterval(id);
  }, []);

  useEffect(() => {
    if (initialFilter) {
      setFilter(initialFilter);
      setConfirmClearAudit(false);
      setConfirmDeleteId(null);
    }
  }, [initialFilter, openSeq]);

  useEffect(() => {
    if (!isModal || composerOpen) {
      return;
    }
    // why: close Timers modal on Escape only when the nested composer Modal is closed so Escape dismisses top-most dialog first
    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        onClose();
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isModal, composerOpen, onClose]);

  const missionById = useMemo(() => {
    const map = new Map<string, Mission>();
    for (const m of missions) {
      map.set(m.id, m);
    }
    return map;
  }, [missions]);

  const workerById = useMemo(() => {
    const map = new Map<string, Worker>();
    for (const list of workersByMission.values()) {
      for (const w of list) {
        map.set(w.id, w);
      }
    }
    return map;
  }, [workersByMission]);

  const { scheduledTimers, auditTimers } = useMemo(() => {
    const activeList: ScheduledPrompt[] = [];
    const auditList: ScheduledPrompt[] = [];
    for (const s of schedules) {
      if (isExpiredOrCompletedSchedule(s, nowSecs)) {
        // why: hide entries already past the 24h retention deadline before the next 60s daemon purge sweep
        if (auditPurgeDeadlineSecs(s) > nowSecs) {
          auditList.push(s);
        }
      } else {
        activeList.push(s);
      }
    }
    activeList.sort((a, b) => {
      const rankA = a.status === "active" ? 0 : 1;
      const rankB = b.status === "active" ? 0 : 1;
      if (rankA !== rankB) {
        return rankA - rankB;
      }
      const nextA = a.next_run_at ?? Number.MAX_SAFE_INTEGER;
      const nextB = b.next_run_at ?? Number.MAX_SAFE_INTEGER;
      if (nextA !== nextB) {
        return nextA - nextB;
      }
      return b.updated_at - a.updated_at;
    });
    auditList.sort((a, b) => auditEventTimestamp(b) - auditEventTimestamp(a));
    return { scheduledTimers: activeList, auditTimers: auditList };
  }, [schedules, nowSecs]);

  const counts = useMemo(() => {
    let active = 0;
    let paused = 0;
    let thisCaptain = 0;
    let nextUpcoming: ScheduledPrompt | null = null;

    for (const s of scheduledTimers) {
      if (s.status === "active") {
        active += 1;
        if (
          s.next_run_at !== null &&
          (nextUpcoming === null ||
            nextUpcoming.next_run_at === null ||
            s.next_run_at < nextUpcoming.next_run_at)
        ) {
          nextUpcoming = s;
        }
      } else if (s.status === "paused") {
        paused += 1;
      }
      if (selectedMissionId && s.mission_id === selectedMissionId) {
        thisCaptain += 1;
      }
    }

    return {
      scheduled: scheduledTimers.length,
      active,
      paused,
      thisCaptain,
      audit: auditTimers.length,
      nextUpcoming,
    };
  }, [scheduledTimers, auditTimers, selectedMissionId]);

  const effectiveFilter: FilterTab =
    filter === "captain" && !selectedMissionId ? "scheduled" : filter;

  const visibleScheduled = useMemo(() => {
    if (effectiveFilter === "captain") {
      return selectedMissionId
        ? scheduledTimers.filter((s) => s.mission_id === selectedMissionId)
        : scheduledTimers;
    }
    if (effectiveFilter === "paused") {
      return scheduledTimers.filter((s) => s.status === "paused");
    }
    return scheduledTimers;
  }, [scheduledTimers, effectiveFilter, selectedMissionId]);

  const loadRuns = useCallback(
    async (scheduleId: string) => {
      setLoadingRuns((prev) => ({ ...prev, [scheduleId]: true }));
      try {
        const res = await client.listScheduleRuns(scheduleId, 25);
        setRunsBySchedule((prev) => ({ ...prev, [scheduleId]: res.runs }));
      } catch (err) {
        setBannerErr(err instanceof Error ? err.message : "Failed loading run history.");
      } finally {
        setLoadingRuns((prev) => ({ ...prev, [scheduleId]: false }));
      }
    },
    [client],
  );

  function toggleHistory(scheduleId: string) {
    const nextOpen = !expandedRuns[scheduleId];
    setExpandedRuns((prev) => ({ ...prev, [scheduleId]: nextOpen }));
    if (nextOpen) {
      void loadRuns(scheduleId);
    }
  }

  function togglePromptExpand(scheduleId: string) {
    setExpandedPrompts((prev) => ({ ...prev, [scheduleId]: !prev[scheduleId] }));
  }

  function toggleAuditRow(scheduleId: string) {
    const nextOpen = !expandedAuditRows[scheduleId];
    setExpandedAuditRows((prev) => ({ ...prev, [scheduleId]: nextOpen }));
    if (nextOpen && !runsBySchedule[scheduleId]) {
      void loadRuns(scheduleId);
    }
  }

  function openNewComposer() {
    const defaultMission = selectedMissionId ?? missions[0]?.id ?? "";
    setEditingSchedule(null);
    setDraft(createInitialDraft(defaultMission, null));
    setFormErr(null);
    setPreview(null);
    setPreviewErr(null);
    setComposerOpen(true);
  }

  function openEditComposer(schedule: ScheduledPrompt) {
    setEditingSchedule(schedule);
    setDraft(createInitialDraft(schedule.mission_id, schedule));
    setFormErr(null);
    setPreview(null);
    setPreviewErr(null);
    setComposerOpen(true);
  }

  function applyPreset(preset: "15m" | "1h" | "daily9" | "weekdays9" | "in30m" | "customCron") {
    const tz = detectLocalTimezone();
    setDraft((prev) => {
      switch (preset) {
        case "15m":
          return {
            ...prev,
            kind: "interval",
            intervalValue: "15",
            intervalUnit: "minutes",
          };
        case "1h":
          return {
            ...prev,
            kind: "interval",
            intervalValue: "1",
            intervalUnit: "hours",
          };
        case "daily9":
          return {
            ...prev,
            kind: "cron",
            cronExpr: "0 9 * * *",
            tzOffsetMins: tz.offsetMins,
            tzLabel: tz.label,
          };
        case "weekdays9":
          return {
            ...prev,
            kind: "cron",
            cronExpr: "0 9 * * 1-5",
            tzOffsetMins: tz.offsetMins,
            tzLabel: tz.label,
          };
        case "in30m":
          return {
            ...prev,
            kind: "once",
            runAtLocal: toLocalDatetimeInput(Math.floor(Date.now() / 1000) + 1800),
          };
        case "customCron":
          return {
            ...prev,
            kind: "cron",
            cronExpr: prev.cronExpr || "*/30 * * * *",
            tzOffsetMins: tz.offsetMins,
            tzLabel: tz.label,
          };
      }
    });
  }

  useEffect(() => {
    if (!composerOpen) {
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      const intervalSecs =
        draft.kind === "interval"
          ? combineIntervalSecs(draft.intervalValue, draft.intervalUnit)
          : null;
      const runAt = draft.kind === "once" ? parseLocalDatetimeInput(draft.runAtLocal) : null;
      if (draft.kind === "interval" && intervalSecs === null) {
        setPreview(null);
        setPreviewErr("Enter a positive interval (minimum 60 seconds).");
        return;
      }
      if (draft.kind === "once" && runAt === null) {
        setPreview(null);
        setPreviewErr("Pick a valid future date and time.");
        return;
      }
      setPreviewLoading(true);
      setPreviewErr(null);
      void client
        .previewSchedule({
          kind: draft.kind,
          ...(draft.kind === "interval" && intervalSecs !== null
            ? { interval_secs: intervalSecs }
            : {}),
          ...(draft.kind === "cron" ? { cron_expr: draft.cronExpr.trim() } : {}),
          tz_offset_mins: draft.tzOffsetMins,
          tz_label: draft.tzLabel,
          ...(draft.kind === "once" && runAt !== null ? { run_at: runAt } : {}),
          count: 3,
        })
        .then((res) => {
          if (!cancelled) {
            setPreview(res);
            setPreviewErr(null);
          }
        })
        .catch((err: unknown) => {
          if (!cancelled) {
            setPreview(null);
            setPreviewErr(err instanceof Error ? err.message : "Invalid schedule expression.");
          }
        })
        .finally(() => {
          if (!cancelled) {
            setPreviewLoading(false);
          }
        });
    }, 220);

    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [
    composerOpen,
    client,
    draft.kind,
    draft.intervalValue,
    draft.intervalUnit,
    draft.cronExpr,
    draft.tzOffsetMins,
    draft.tzLabel,
    draft.runAtLocal,
  ]);

  async function handleSaveSchedule(e: FormEvent) {
    e.preventDefault();
    if (saving) {
      return;
    }
    setFormErr(null);
    const name = draft.name.trim();
    const prompt = draft.prompt.trim();
    if (!name) {
      setFormErr("Enter a short name for this timer.");
      return;
    }
    if (!prompt) {
      setFormErr("Enter the prompt that should be sent when this timer fires.");
      return;
    }
    if (!draft.missionId) {
      setFormErr("Create or select a Captain target first.");
      return;
    }
    const intervalSecs =
      draft.kind === "interval"
        ? combineIntervalSecs(draft.intervalValue, draft.intervalUnit)
        : null;
    if (draft.kind === "interval" && (intervalSecs === null || intervalSecs < 60)) {
      setFormErr("Interval must be at least 60 seconds.");
      return;
    }
    const runAt = draft.kind === "once" ? parseLocalDatetimeInput(draft.runAtLocal) : null;
    if (draft.kind === "once" && runAt === null) {
      setFormErr("Pick a valid future date and time.");
      return;
    }

    setSaving(true);
    try {
      const workerId = draft.workerId.trim() ? draft.workerId.trim() : null;
      if (editingSchedule) {
        await client.updateSchedule(editingSchedule.id, {
          worker_id: workerId,
          name,
          prompt,
          kind: draft.kind,
          ...(draft.kind === "interval" && intervalSecs !== null
            ? { interval_secs: intervalSecs }
            : {}),
          ...(draft.kind === "cron" ? { cron_expr: draft.cronExpr.trim() } : {}),
          tz_offset_mins: draft.tzOffsetMins,
          tz_label: draft.tzLabel,
          ...(draft.kind === "once" && runAt !== null ? { run_at: runAt } : {}),
          overlap_policy: draft.overlapPolicy,
        });
        setBannerOk(`Updated timer "${name}".`);
      } else {
        await client.createSchedule({
          mission_id: draft.missionId,
          worker_id: workerId,
          name,
          prompt,
          kind: draft.kind,
          ...(draft.kind === "interval" && intervalSecs !== null
            ? { interval_secs: intervalSecs }
            : {}),
          ...(draft.kind === "cron" ? { cron_expr: draft.cronExpr.trim() } : {}),
          tz_offset_mins: draft.tzOffsetMins,
          tz_label: draft.tzLabel,
          ...(draft.kind === "once" && runAt !== null ? { run_at: runAt } : {}),
          overlap_policy: draft.overlapPolicy,
        });
        setBannerOk(`Created timer "${name}".`);
      }
      setBannerErr(null);
      setComposerOpen(false);
      await onRefreshSchedules();
    } catch (err) {
      setFormErr(err instanceof Error ? err.message : "Failed saving timer.");
    } finally {
      setSaving(false);
    }
  }

  async function handleTogglePause(s: ScheduledPrompt) {
    setBusyId(s.id);
    setBannerErr(null);
    setBannerOk(null);
    try {
      if (s.status === "paused") {
        await client.resumeSchedule(s.id);
        setBannerOk(`Resumed "${s.name}".`);
      } else {
        await client.pauseSchedule(s.id);
        setBannerOk(`Paused "${s.name}".`);
      }
      await onRefreshSchedules();
    } catch (err) {
      setBannerErr(err instanceof Error ? err.message : "Failed updating timer status.");
    } finally {
      setBusyId(null);
    }
  }

  async function handleRunNow(s: ScheduledPrompt) {
    setBusyId(s.id);
    setBannerErr(null);
    setBannerOk(null);
    try {
      const res = await client.runNowSchedule(s.id);
      setBannerOk(`Triggered "${s.name}" (${outcomeLabel(res.run.outcome)}).`);
      await onRefreshSchedules();
      if (expandedRuns[s.id]) {
        await loadRuns(s.id);
      }
    } catch (err) {
      setBannerErr(err instanceof Error ? err.message : "Failed running timer.");
    } finally {
      setBusyId(null);
    }
  }

  async function handleDelete(s: ScheduledPrompt) {
    setBusyId(s.id);
    setBannerErr(null);
    setBannerOk(null);
    try {
      await client.deleteSchedule(s.id);
      setConfirmDeleteId(null);
      setBannerOk(`Deleted "${s.name}".`);
      await onRefreshSchedules();
    } catch (err) {
      setBannerErr(err instanceof Error ? err.message : "Failed deleting timer.");
    } finally {
      setBusyId(null);
    }
  }

  async function handleClearAllAudit() {
    if (clearingAudit || auditTimers.length === 0) {
      return;
    }
    setClearingAudit(true);
    setBannerErr(null);
    setBannerOk(null);
    const targets = [...auditTimers];
    let deletedCount = 0;
    let firstErr: string | null = null;
    try {
      for (const item of targets) {
        try {
          await client.deleteSchedule(item.id);
          deletedCount += 1;
        } catch (err) {
          if (!firstErr) {
            firstErr = err instanceof Error ? err.message : "Failed deleting audit entry.";
          }
        }
      }
      setConfirmClearAudit(false);
      await onRefreshSchedules();
      if (firstErr) {
        setBannerErr(
          deletedCount > 0
            ? `Cleared ${deletedCount} of ${targets.length} audit entries: ${firstErr}`
            : firstErr,
        );
      } else {
        setBannerOk(
          `Cleared ${deletedCount} ${deletedCount === 1 ? "audit entry" : "audit entries"}.`,
        );
      }
    } finally {
      setClearingAudit(false);
    }
  }

  const draftMissionWorkers = useMemo(() => {
    const raw = workersByMission.get(draft.missionId) ?? [];
    return raw.filter(
      (w) => w.state !== "merged" && w.state !== "aborted" && w.state !== "failed",
    );
  }, [workersByMission, draft.missionId]);

  const selectedCaptainName = selectedMissionId
    ? (missionById.get(selectedMissionId)?.captain_name ?? "This Captain")
    : null;

  const paneContent = (
    <section
      className={`schedules-pane ${isModal ? "schedules-pane-modal" : ""}`}
      aria-label="Scheduled Prompts"
    >
      <header className="schedules-header">
        <div className="schedules-header-left">
          {!isModal && leftRailCollapsed && onExpandLeftRail && (
            <button
              type="button"
              className="rail-toggle-btn"
              onClick={onExpandLeftRail}
              aria-label="Expand sidebar"
              title="Expand sidebar (Ctrl+B)"
            >
              <PanelLeftIcon size={15} />
            </button>
          )}
          <div className="schedules-title-block">
            <h1 className="schedules-title">Scheduled Prompts</h1>
            <span className="schedules-subtitle">
              {counts.active} active · {counts.paused} paused · {counts.audit} in 24h audit
            </span>
          </div>
        </div>
        <div className="schedules-header-actions">
          <button
            type="button"
            className="btn-pill btn-pill-subtle"
            onClick={() => void onRefreshSchedules()}
          >
            Refresh
          </button>
          <button
            type="button"
            className="btn-pill btn-pill-accent"
            data-action="new-schedule"
            disabled={missions.length === 0}
            onClick={openNewComposer}
            title={
              missions.length === 0
                ? "Create a Captain first to schedule prompts"
                : "Create a new scheduled prompt"
            }
          >
            + New Timer
          </button>
          {isModal && onExpandToFullPage && (
            <button
              type="button"
              className="btn-pill btn-pill-subtle"
              onClick={onExpandToFullPage}
              title="Open Timers in full workspace view"
            >
              Full view
            </button>
          )}
          {isModal ? (
            <button
              type="button"
              className="schedules-modal-close-btn"
              onClick={onClose}
              aria-label="Close timers"
              title="Close (Esc)"
            >
              ×
            </button>
          ) : (
            <button type="button" className="btn-pill btn-pill-ghost" onClick={onClose}>
              Back to Chat
            </button>
          )}
        </div>
      </header>

      <div className="schedules-summary-strip" role="region" aria-label="Timer summary">
        <button
          type="button"
          className={`schedules-stat-tile ${effectiveFilter === "scheduled" ? "is-selected" : ""}`}
          onClick={() => setFilter("scheduled")}
        >
          <div className="schedules-stat-head">
            <span className="schedules-stat-label">Scheduled</span>
            <span
              className={`schedules-stat-dot ${counts.active > 0 ? "is-live" : ""}`}
              aria-hidden="true"
            />
          </div>
          <div className="schedules-stat-value-row">
            <span className="schedules-stat-value mono">{counts.active}</span>
            <span className="schedules-stat-unit">active</span>
          </div>
          <div className="schedules-stat-meta">
            {counts.nextUpcoming && counts.nextUpcoming.next_run_at ? (
              <>
                <span className="schedules-stat-next mono">
                  {formatCountdown(counts.nextUpcoming.next_run_at, "active", nowSecs)}
                </span>
                <span className="schedules-stat-sep">·</span>
                <span className="schedules-stat-target">{counts.nextUpcoming.name}</span>
              </>
            ) : (
              <span className="schedules-stat-muted">No upcoming timers queued</span>
            )}
          </div>
        </button>

        <button
          type="button"
          className={`schedules-stat-tile ${effectiveFilter === "paused" ? "is-selected" : ""}`}
          onClick={() => setFilter("paused")}
        >
          <div className="schedules-stat-head">
            <span className="schedules-stat-label">Paused</span>
          </div>
          <div className="schedules-stat-value-row">
            <span className="schedules-stat-value mono">{counts.paused}</span>
            <span className="schedules-stat-unit">
              {counts.paused === 1 ? "timer" : "timers"}
            </span>
          </div>
          <div className="schedules-stat-meta">
            <span className="schedules-stat-muted">
              {counts.paused > 0
                ? "Recurring or future timers held"
                : "All scheduled timers are live"}
            </span>
          </div>
        </button>

        <button
          type="button"
          className={`schedules-stat-tile schedules-stat-tile-audit ${effectiveFilter === "audit" ? "is-selected" : ""}`}
          onClick={() => {
            setConfirmClearAudit(false);
            setFilter("audit");
          }}
        >
          <div className="schedules-stat-head">
            <span className="schedules-stat-label">Past 24h Audit</span>
            <span className="schedules-stat-console-tag mono">LOG</span>
          </div>
          <div className="schedules-stat-value-row">
            <span className="schedules-stat-value mono">{counts.audit}</span>
            <span className="schedules-stat-unit">
              {counts.audit === 1 ? "entry" : "entries"}
            </span>
          </div>
          <div className="schedules-stat-meta">
            <span className="schedules-stat-muted">Auto-deleted after 24h</span>
            {effectiveFilter !== "audit" && counts.audit > 0 && (
              <span className="schedules-stat-link mono">Inspect -&gt;</span>
            )}
          </div>
        </button>
      </div>

      <div className="schedules-toolbar">
        <div className="schedules-filter-tabs" role="tablist" aria-label="Filter timers">
          <button
            type="button"
            role="tab"
            aria-selected={effectiveFilter === "scheduled"}
            className={`schedules-filter-tab ${effectiveFilter === "scheduled" ? "is-active" : ""}`}
            onClick={() => setFilter("scheduled")}
          >
            Scheduled <span className="schedules-tab-count">{counts.scheduled}</span>
          </button>
          {selectedCaptainName && (
            <button
              type="button"
              role="tab"
              aria-selected={effectiveFilter === "captain"}
              className={`schedules-filter-tab ${effectiveFilter === "captain" ? "is-active" : ""}`}
              onClick={() => setFilter("captain")}
            >
              {selectedCaptainName}{" "}
              <span className="schedules-tab-count">{counts.thisCaptain}</span>
            </button>
          )}
          <button
            type="button"
            role="tab"
            aria-selected={effectiveFilter === "paused"}
            className={`schedules-filter-tab ${effectiveFilter === "paused" ? "is-active" : ""}`}
            onClick={() => setFilter("paused")}
          >
            Paused <span className="schedules-tab-count">{counts.paused}</span>
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={effectiveFilter === "audit"}
            className={`schedules-filter-tab schedules-filter-tab-audit ${effectiveFilter === "audit" ? "is-active" : ""}`}
            onClick={() => {
              setConfirmClearAudit(false);
              setFilter("audit");
            }}
          >
            Audit (24h) <span className="schedules-tab-count">{counts.audit}</span>
          </button>
        </div>

        <div className="schedules-toolbar-meta mono">
          <span>TZ {localTz.label}</span>
          <span>·</span>
          <span>Daemon-managed</span>
        </div>
      </div>

      {bannerErr && (
        <div className="schedules-banner schedules-banner-err" role="alert">
          <span>{bannerErr}</span>
          <button
            type="button"
            className="schedules-banner-dismiss"
            onClick={() => setBannerErr(null)}
            aria-label="Dismiss error"
          >
            ×
          </button>
        </div>
      )}
      {bannerOk && (
        <div className="schedules-banner schedules-banner-ok" role="status">
          <span>{bannerOk}</span>
          <button
            type="button"
            className="schedules-banner-dismiss"
            onClick={() => setBannerOk(null)}
            aria-label="Dismiss notice"
          >
            ×
          </button>
        </div>
      )}

      <div className="schedules-scroll">
        {effectiveFilter === "audit" ? (
          <div className="audit-console" role="region" aria-label="24-hour timer audit log">
            <div className="audit-console-header">
              <div className="audit-console-heading">
                <span className="audit-console-prompt-glyph mono" aria-hidden="true">
                  &gt;_
                </span>
                <span className="audit-console-title mono">AUDIT</span>
                <span className="audit-console-caption">
                  Completed &amp; past one-shot timers · auto-deleted after 24 hours
                </span>
              </div>
              <div className="audit-console-actions">
                {confirmClearAudit ? (
                  <div className="audit-clear-confirm">
                    <button
                      type="button"
                      className="btn-pill btn-pill-ghost"
                      disabled={clearingAudit}
                      onClick={() => setConfirmClearAudit(false)}
                    >
                      Cancel
                    </button>
                    <button
                      type="button"
                      className="btn-pill btn-pill-danger"
                      disabled={clearingAudit}
                      onClick={() => void handleClearAllAudit()}
                    >
                      {clearingAudit ? "Clearing..." : `Confirm clear (${auditTimers.length})`}
                    </button>
                  </div>
                ) : (
                  <button
                    type="button"
                    className="btn-pill btn-pill-subtle"
                    disabled={auditTimers.length === 0 || clearingAudit}
                    onClick={() => setConfirmClearAudit(true)}
                  >
                    Clear all
                  </button>
                )}
              </div>
            </div>

            {auditTimers.length === 0 ? (
              <div className="audit-console-empty mono">
                <span className="audit-console-empty-dim">$</span> No completed or past one-shot
                timers recorded in the last 24 hours.
              </div>
            ) : (
              <div className="audit-console-list" role="list">
                {auditTimers.map((s) => {
                  const mission = missionById.get(s.mission_id);
                  const worker = s.worker_id ? workerById.get(s.worker_id) : null;
                  const targetLabel = worker
                    ? `${mission?.captain_name ?? s.mission_id} / ${worker.name}`
                    : (mission?.captain_name ?? s.mission_id);
                  const eventTs = auditEventTimestamp(s);
                  const purgeRemaining = Math.max(0, auditPurgeDeadlineSecs(s) - nowSecs);
                  const tag = auditOutcomeTag(s);
                  const snippet = compactPromptSnippet(s.prompt);
                  const isExpanded = Boolean(expandedAuditRows[s.id]);
                  const isBusy = busyId === s.id;
                  const runs = runsBySchedule[s.id] ?? [];

                  return (
                    <div
                      key={s.id}
                      role="listitem"
                      className={`audit-row ${isExpanded ? "is-expanded" : ""}`}
                      data-schedule-id={s.id}
                    >
                      <div
                        className="audit-row-line mono"
                        role="button"
                        tabIndex={0}
                        aria-expanded={isExpanded}
                        onClick={() => toggleAuditRow(s.id)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" || e.key === " ") {
                            e.preventDefault();
                            toggleAuditRow(s.id);
                          }
                        }}
                      >
                        <span className="audit-row-chevron" aria-hidden="true">
                          {isExpanded ? "v" : ">"}
                        </span>
                        <span
                          className="audit-row-ts"
                          title={formatLocalTimestamp(eventTs)}
                        >
                          [{formatClockHMS(eventTs)} · {formatRelativeAgo(eventTs, nowSecs)}]
                        </span>
                        <span className={`audit-outcome audit-outcome-${tag.tone}`}>
                          [{tag.label}]
                        </span>
                        <span className="audit-row-name">{s.name}</span>
                        <span className="audit-row-arrow" aria-hidden="true">
                          -&gt;
                        </span>
                        <button
                          type="button"
                          className="audit-row-target"
                          onClick={(e) => {
                            e.stopPropagation();
                            onJumpToTarget(s.mission_id, s.worker_id);
                          }}
                          title="Open target chatroom"
                        >
                          {targetLabel}
                        </button>
                        <span className="audit-row-sep" aria-hidden="true">
                          ·
                        </span>
                        <span className="audit-row-snippet" title={snippet}>
                          {snippet}
                        </span>
                        <span className="audit-row-end">
                          <span
                            className="audit-row-purge"
                            title={`Auto-deletes at ${formatLocalTimestamp(auditPurgeDeadlineSecs(s))}`}
                          >
                            purges in {formatPurgeRemaining(purgeRemaining)}
                          </span>
                          <button
                            type="button"
                            className="audit-row-delete"
                            disabled={isBusy}
                            aria-label={`Delete audit entry ${s.name}`}
                            title="Delete audit entry"
                            onClick={(e) => {
                              e.stopPropagation();
                              void handleDelete(s);
                            }}
                          >
                            ×
                          </button>
                        </span>
                      </div>

                      {isExpanded && (
                        <div className="audit-row-detail">
                          <div className="audit-detail-meta mono">
                            <span>id={s.id}</span>
                            <span>kind={s.kind}</span>
                            {s.run_at && <span>scheduled_for={formatLocalTimestamp(s.run_at)}</span>}
                            {s.last_run_at && (
                              <span>fired_at={formatLocalTimestamp(s.last_run_at)}</span>
                            )}
                            <span>runs={s.run_count}</span>
                            <span>overlap={s.overlap_policy}</span>
                          </div>
                          <pre className="audit-detail-prompt">{s.prompt}</pre>
                          {s.last_error && (
                            <div className="audit-detail-error mono" role="alert">
                              error: {s.last_error}
                            </div>
                          )}
                          <div className="audit-detail-runs">
                            <div className="audit-detail-runs-head mono">
                              <span>RUN LOG</span>
                              <button
                                type="button"
                                className="schedule-runs-refresh"
                                onClick={() => void loadRuns(s.id)}
                                title="Reload run log"
                              >
                                ↻
                              </button>
                            </div>
                            {loadingRuns[s.id] ? (
                              <div className="audit-detail-runs-empty mono">Loading runs...</div>
                            ) : runs.length === 0 ? (
                              <div className="audit-detail-runs-empty mono">
                                No run records captured for this timer.
                              </div>
                            ) : (
                              <ul className="audit-detail-runs-list mono">
                                {runs.map((r) => (
                                  <li key={r.id} className="audit-detail-run-item">
                                    <span className="audit-detail-run-ts">
                                      [{formatClockHMS(r.fired_at)}]
                                    </span>
                                    <span
                                      className={`audit-outcome audit-outcome-${r.outcome}`}
                                    >
                                      [{r.outcome.toUpperCase()}]
                                    </span>
                                    <span className="audit-detail-run-msg">{r.detail}</span>
                                  </li>
                                ))}
                              </ul>
                            )}
                          </div>
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        ) : visibleScheduled.length === 0 ? (
          <div className="schedules-empty">
            <div className="schedules-empty-glyph" aria-hidden="true">
              ◷
            </div>
            <h2 className="schedules-empty-title">
              {effectiveFilter === "paused"
                ? "No paused timers"
                : effectiveFilter === "captain"
                  ? `No active timers for ${selectedCaptainName ?? "this Captain"}`
                  : "No actively scheduled timers"}
            </h2>
            <p className="schedules-empty-copy">
              {effectiveFilter === "scheduled" && counts.audit > 0
                ? `Completed and past one-shot timers (${counts.audit}) are kept cleanly in the Audit (24h) console and auto-deleted after 24 hours.`
                : "Schedule recurring interval, 5-field cron, or one-shot prompts. The Helmroom daemon wakes the target Captain or Crewmate cleanly without double-firing across restarts."}
            </p>
            <div className="schedules-empty-actions">
              {missions.length > 0 && effectiveFilter !== "paused" && (
                <button
                  type="button"
                  className="btn-pill btn-pill-accent"
                  onClick={openNewComposer}
                >
                  + New Timer
                </button>
              )}
              {counts.audit > 0 && (
                <button
                  type="button"
                  className="btn-pill btn-pill-subtle"
                  onClick={() => setFilter("audit")}
                >
                  Open Audit ({counts.audit})
                </button>
              )}
            </div>
          </div>
        ) : (
          <div className="schedules-table">
            <div className="schedules-table-head" aria-hidden="true">
              <span>Timer &amp; Prompt</span>
              <span>Schedule &amp; Last Run</span>
              <span className="schedules-table-head-actions">Actions</span>
            </div>
            <div className="schedules-list">
              {visibleScheduled.map((s) => {
                const mission = missionById.get(s.mission_id);
                const worker = s.worker_id ? workerById.get(s.worker_id) : null;
                const targetLabel = worker
                  ? `${mission?.captain_name ?? s.mission_id} / ${worker.name}`
                  : (mission?.captain_name ?? s.mission_id);
                const countdown = formatCountdown(s.next_run_at, s.status, nowSecs);
                const isBusy = busyId === s.id;
                const isExpanded = Boolean(expandedRuns[s.id]);
                const isPromptOpen = Boolean(expandedPrompts[s.id]);
                const canExpandPrompt = isPromptExpandable(s.prompt);
                const runs = runsBySchedule[s.id] ?? [];

                return (
                  <article
                    key={s.id}
                    className={`schedule-row schedule-row-${s.status}`}
                    data-schedule-id={s.id}
                  >
                    <div className="schedule-row-main">
                      <div className="schedule-col-identity">
                        <div className="schedule-identity-top">
                          <span
                            className={`schedule-status-dot schedule-status-dot-${s.status}`}
                            aria-hidden="true"
                          />
                          <span className={`schedule-status-pill schedule-status-${s.status}`}>
                            {s.status}
                          </span>
                          <h3 className="schedule-row-name">{s.name}</h3>
                          <button
                            type="button"
                            className="schedule-target-badge"
                            onClick={() => onJumpToTarget(s.mission_id, s.worker_id)}
                            title="Open target chatroom"
                          >
                            {worker ? "Crewmate" : "Captain"} · {targetLabel}
                          </button>
                        </div>

                        <div className="schedule-prompt-wrap">
                          <p
                            className={`schedule-row-prompt ${isPromptOpen ? "is-expanded" : ""} ${canExpandPrompt ? "is-clickable" : ""}`}
                            onClick={
                              canExpandPrompt ? () => togglePromptExpand(s.id) : undefined
                            }
                            title={
                              canExpandPrompt
                                ? isPromptOpen
                                  ? "Click to collapse prompt"
                                  : "Click to expand full prompt"
                                : undefined
                            }
                          >
                            {s.prompt}
                          </p>
                          {canExpandPrompt && (
                            <button
                              type="button"
                              className="schedule-prompt-toggle"
                              onClick={() => togglePromptExpand(s.id)}
                            >
                              {isPromptOpen ? "Show less" : "Show more"}
                            </button>
                          )}
                        </div>

                        {s.last_error && (
                          <div className="schedule-card-error" role="alert">
                            {s.last_error}
                          </div>
                        )}
                      </div>

                      <div className="schedule-col-timing">
                        <div className="schedule-timing-primary">
                          <span
                            className="schedule-countdown mono"
                            title={
                              s.next_run_at
                                ? `Next run: ${formatLocalTimestamp(s.next_run_at)}`
                                : "No upcoming run scheduled"
                            }
                          >
                            {countdown}
                          </span>
                          {s.next_run_at && s.status === "active" && (
                            <span className="schedule-next-abs mono">
                              {formatLocalTimestamp(s.next_run_at)}
                            </span>
                          )}
                        </div>
                        <div className="schedule-timing-chips">
                          <span className="schedule-meta-chip mono">
                            {formatCadenceSummary(s)}
                          </span>
                          <span className="schedule-meta-chip">
                            {s.overlap_policy === "skip_if_busy"
                              ? "Skip if busy"
                              : "Queue if busy"}
                          </span>
                          <span className="schedule-meta-chip mono">
                            {s.run_count} {s.run_count === 1 ? "run" : "runs"}
                          </span>
                          {s.last_run_at && s.last_run_status && (
                            <span
                              className={`schedule-outcome-pill schedule-outcome-${s.last_run_status}`}
                              title={`Last run: ${formatLocalTimestamp(s.last_run_at)}`}
                            >
                              {outcomeLabel(s.last_run_status)} ·{" "}
                              {formatRelativeAgo(s.last_run_at, nowSecs)}
                            </span>
                          )}
                        </div>
                      </div>

                      <div className="schedule-col-actions">
                        <button
                          type="button"
                          className="btn-pill btn-pill-subtle"
                          disabled={isBusy}
                          onClick={() => void handleTogglePause(s)}
                        >
                          {s.status === "paused" ? "Resume" : "Pause"}
                        </button>
                        <button
                          type="button"
                          className="btn-pill btn-pill-subtle"
                          disabled={isBusy}
                          onClick={() => void handleRunNow(s)}
                        >
                          Run now
                        </button>
                        <button
                          type="button"
                          className="btn-pill btn-pill-subtle"
                          disabled={isBusy}
                          onClick={() => openEditComposer(s)}
                        >
                          Edit
                        </button>
                        <button
                          type="button"
                          className={`btn-pill btn-pill-subtle ${isExpanded ? "schedule-runs-btn-open" : ""}`}
                          aria-expanded={isExpanded}
                          onClick={() => toggleHistory(s.id)}
                        >
                          {isExpanded ? "Hide runs" : "Runs"}
                        </button>
                        {confirmDeleteId === s.id ? (
                          <div className="schedule-delete-confirm">
                            <button
                              type="button"
                              className="btn-pill btn-pill-ghost"
                              disabled={isBusy}
                              onClick={() => setConfirmDeleteId(null)}
                            >
                              Cancel
                            </button>
                            <button
                              type="button"
                              className="btn-pill btn-pill-danger"
                              disabled={isBusy}
                              onClick={() => void handleDelete(s)}
                            >
                              Delete
                            </button>
                          </div>
                        ) : (
                          <button
                            type="button"
                            className="btn-pill btn-pill-ghost schedule-delete-trigger"
                            disabled={isBusy}
                            onClick={() => setConfirmDeleteId(s.id)}
                          >
                            Delete
                          </button>
                        )}
                      </div>
                    </div>

                    {isExpanded && (
                      <div className="schedule-runs-drawer">
                        <div className="schedule-runs-head">
                          <span className="mono">RECENT RUNS</span>
                          <button
                            type="button"
                            className="schedule-runs-refresh"
                            onClick={() => void loadRuns(s.id)}
                            title="Refresh run log"
                          >
                            ↻
                          </button>
                        </div>
                        {loadingRuns[s.id] ? (
                          <div className="schedule-runs-empty mono">Loading run history...</div>
                        ) : runs.length === 0 ? (
                          <div className="schedule-runs-empty mono">No runs recorded yet.</div>
                        ) : (
                          <ul className="schedule-runs-list">
                            {runs.map((r) => (
                              <li key={r.id} className="schedule-run-row">
                                <span
                                  className={`schedule-outcome-pill schedule-outcome-${r.outcome}`}
                                >
                                  {outcomeLabel(r.outcome)}
                                </span>
                                <span className="schedule-run-time mono">
                                  {formatLocalTimestamp(r.fired_at)}
                                </span>
                                <span className="schedule-run-detail">{r.detail}</span>
                              </li>
                            ))}
                          </ul>
                        )}
                      </div>
                    )}
                  </article>
                );
              })}
            </div>
          </div>
        )}
      </div>
    </section>
  );

  const composerLayer = (
    <div className="schedules-composer-layer">
      <Modal
        open={composerOpen}
        title={editingSchedule ? `Edit Timer "${editingSchedule.name}"` : "New Scheduled Prompt"}
        subtitle="Managed durably by helmroomd and delivered into the target room's coalesced turn inbox."
        onClose={() => {
          if (!saving) {
            setComposerOpen(false);
          }
        }}
      >
        <form className="schedule-form" onSubmit={(e) => void handleSaveSchedule(e)}>
          <div className="schedule-presets" role="group" aria-label="Quick presets">
            <button
              type="button"
              className="schedule-preset-btn"
              onClick={() => applyPreset("15m")}
            >
              Every 15m
            </button>
            <button
              type="button"
              className="schedule-preset-btn"
              onClick={() => applyPreset("1h")}
            >
              Every hour
            </button>
            <button
              type="button"
              className="schedule-preset-btn"
              onClick={() => applyPreset("daily9")}
            >
              Daily 9:00
            </button>
            <button
              type="button"
              className="schedule-preset-btn"
              onClick={() => applyPreset("weekdays9")}
            >
              Weekdays 9:00
            </button>
            <button
              type="button"
              className="schedule-preset-btn"
              onClick={() => applyPreset("in30m")}
            >
              In 30m
            </button>
            <button
              type="button"
              className="schedule-preset-btn"
              onClick={() => applyPreset("customCron")}
            >
              Custom Cron
            </button>
          </div>

          <div className="schedule-form-grid">
            <label className="schedule-field">
              <span className="schedule-label">Timer Name</span>
              <input
                type="text"
                className="schedule-input"
                placeholder="Morning fleet digest"
                maxLength={120}
                value={draft.name}
                onChange={(e) => setDraft((p) => ({ ...p, name: e.target.value }))}
                required
              />
            </label>

            <label className="schedule-field">
              <span className="schedule-label">Target Captain</span>
              <select
                className="schedule-input"
                value={draft.missionId}
                disabled={Boolean(editingSchedule)}
                onChange={(e) =>
                  setDraft((p) => ({ ...p, missionId: e.target.value, workerId: "" }))
                }
              >
                {missions.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.captain_name} ({m.title || m.id})
                  </option>
                ))}
              </select>
            </label>

            <label className="schedule-field">
              <span className="schedule-label">Target Room</span>
              <select
                className="schedule-input"
                value={draft.workerId}
                onChange={(e) => setDraft((p) => ({ ...p, workerId: e.target.value }))}
              >
                <option value="">Captain room</option>
                {draftMissionWorkers.map((w) => (
                  <option key={w.id} value={w.id}>
                    Crewmate: {w.name} ({w.title})
                  </option>
                ))}
              </select>
            </label>
          </div>

          <div className="schedule-kind-bar" role="radiogroup" aria-label="Schedule type">
            {(["interval", "cron", "once"] as const).map((k) => (
              <button
                key={k}
                type="button"
                role="radio"
                aria-checked={draft.kind === k}
                className={`schedule-kind-btn ${draft.kind === k ? "is-active" : ""}`}
                onClick={() => setDraft((p) => ({ ...p, kind: k }))}
              >
                {k === "interval" ? "Interval" : k === "cron" ? "5-Field Cron" : "One-shot"}
              </button>
            ))}
          </div>

          {draft.kind === "interval" && (
            <div className="schedule-inline-row">
              <label className="schedule-field schedule-field-grow">
                <span className="schedule-label">Repeat Every</span>
                <input
                  type="number"
                  min={1}
                  className="schedule-input mono"
                  value={draft.intervalValue}
                  onChange={(e) => setDraft((p) => ({ ...p, intervalValue: e.target.value }))}
                />
              </label>
              <label className="schedule-field">
                <span className="schedule-label">Unit</span>
                <select
                  className="schedule-input"
                  value={draft.intervalUnit}
                  onChange={(e) =>
                    setDraft((p) => ({
                      ...p,
                      intervalUnit: e.target.value as IntervalUnit,
                    }))
                  }
                >
                  <option value="minutes">Minutes</option>
                  <option value="hours">Hours</option>
                  <option value="days">Days</option>
                  <option value="seconds">Seconds</option>
                </select>
              </label>
            </div>
          )}

          {draft.kind === "cron" && (
            <div className="schedule-cron-row">
              <label className="schedule-field schedule-field-grow">
                <span className="schedule-label">Cron Expression (min hr dom mon dow)</span>
                <input
                  type="text"
                  className="schedule-input mono"
                  placeholder="0 9 * * 1-5"
                  value={draft.cronExpr}
                  onChange={(e) => setDraft((p) => ({ ...p, cronExpr: e.target.value }))}
                />
              </label>
              <label className="schedule-field schedule-tz-field">
                <span className="schedule-label">Timezone Offset (mins)</span>
                <input
                  type="number"
                  min={-720}
                  max={840}
                  step={15}
                  className="schedule-input mono"
                  value={draft.tzOffsetMins}
                  onChange={(e) => {
                    const nextOffset = Number.parseInt(e.target.value, 10);
                    if (Number.isFinite(nextOffset)) {
                      setDraft((p) => ({
                        ...p,
                        tzOffsetMins: nextOffset,
                        tzLabel: formatOffsetLabel(nextOffset),
                      }));
                    }
                  }}
                />
              </label>
              <div className="schedule-tz-caption">
                Detected local timezone: <span className="mono">{draft.tzLabel}</span> (
                {formatOffsetLabel(draft.tzOffsetMins)})
              </div>
            </div>
          )}

          {draft.kind === "once" && (
            <label className="schedule-field">
              <span className="schedule-label">Run Once At (Local Time)</span>
              <input
                type="datetime-local"
                className="schedule-input mono"
                value={draft.runAtLocal}
                onChange={(e) => setDraft((p) => ({ ...p, runAtLocal: e.target.value }))}
              />
            </label>
          )}

          <div className="schedule-preview-box">
            <div className="schedule-preview-head">
              <span>Next 3 runs</span>
              {previewLoading && <span className="schedule-preview-note">Validating...</span>}
            </div>
            {previewErr ? (
              <div className="schedule-preview-err">{previewErr}</div>
            ) : preview && preview.next_runs.length > 0 ? (
              <ul className="schedule-preview-list mono">
                {preview.next_runs.slice(0, 3).map((ts) => (
                  <li key={ts}>{formatLocalTimestamp(ts)}</li>
                ))}
              </ul>
            ) : (
              <div className="schedule-preview-note">No upcoming runs calculated yet.</div>
            )}
          </div>

          <div className="schedule-field">
            <span className="schedule-label">If Target Is Busy</span>
            <div className="schedule-overlap-row" role="radiogroup" aria-label="Overlap policy">
              <button
                type="button"
                role="radio"
                aria-checked={draft.overlapPolicy === "skip_if_busy"}
                className={`schedule-overlap-btn ${draft.overlapPolicy === "skip_if_busy" ? "is-active" : ""}`}
                onClick={() => setDraft((p) => ({ ...p, overlapPolicy: "skip_if_busy" }))}
              >
                <strong>Skip if busy</strong>
                <span>Record skipped_busy without queueing overlap</span>
              </button>
              <button
                type="button"
                role="radio"
                aria-checked={draft.overlapPolicy === "queue"}
                className={`schedule-overlap-btn ${draft.overlapPolicy === "queue" ? "is-active" : ""}`}
                onClick={() => setDraft((p) => ({ ...p, overlapPolicy: "queue" }))}
              >
                <strong>Queue</strong>
                <span>Coalesce into the target turn inbox</span>
              </button>
            </div>
          </div>

          <label className="schedule-field">
            <span className="schedule-label">Prompt</span>
            <textarea
              className="schedule-textarea"
              rows={4}
              maxLength={8192}
              placeholder="Check CI status on open PRs, summarize blockers, and update the shared brief."
              value={draft.prompt}
              onChange={(e) => setDraft((p) => ({ ...p, prompt: e.target.value }))}
              required
            />
          </label>

          {formErr && (
            <div className="m-banner m-banner-err" role="alert">
              {formErr}
            </div>
          )}

          <div className="kill-modal-actions">
            <button
              type="button"
              className="btn-pill btn-pill-ghost"
              disabled={saving}
              onClick={() => setComposerOpen(false)}
            >
              Cancel
            </button>
            <button
              type="submit"
              className="btn-pill btn-pill-accent"
              disabled={saving || Boolean(previewErr)}
            >
              {saving ? "Saving..." : editingSchedule ? "Save Changes" : "Create Timer"}
            </button>
          </div>
        </form>
      </Modal>
    </div>
  );

  if (isModal) {
    return (
      <>
        <div
          className="schedules-modal-backdrop"
          role="presentation"
          onMouseDown={(e) => {
            if (!composerOpen && e.target === e.currentTarget) {
              onClose();
            }
          }}
        >
          <div
            className="schedules-modal-shell"
            role="dialog"
            aria-modal="true"
            aria-label="Scheduled Prompts"
          >
            {paneContent}
          </div>
        </div>
        {composerLayer}
      </>
    );
  }

  return (
    <>
      {paneContent}
      {composerLayer}
    </>
  );
}
