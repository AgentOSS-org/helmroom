import { useEffect, useState } from "react";
import type { AgentRunStatus, Mission, Worker } from "../api/types";

export const INACTIVE_AFTER_MINS_STORAGE_KEY = "helmroom.inactiveAfterMins.v1";
export const INACTIVITY_THRESHOLD_EVENT = "helmroom:inactivity-threshold-changed";
export const DEFAULT_INACTIVE_AFTER_MINS = 30;

export interface InactivityPreset {
  readonly mins: number;
  readonly label: string;
}

export const INACTIVITY_PRESETS: readonly InactivityPreset[] = [
  { mins: 15, label: "15m" },
  { mins: 30, label: "30m" },
  { mins: 60, label: "1h" },
  { mins: 240, label: "4h" },
  { mins: 1440, label: "24h" },
  { mins: 0, label: "Off" },
];

export type WorkerActivityState = "live" | "inactive" | "past";

export function isRunStateBusy(runState: AgentRunStatus | null | undefined): boolean {
  if (!runState) {
    return false;
  }
  return (
    runState.phase === "queued" ||
    runState.phase === "starting" ||
    runState.phase === "thinking" ||
    runState.phase === "tool" ||
    runState.phase === "waiting_bg" ||
    runState.phase === "streaming" ||
    runState.phase === "retrying"
  );
}

export function getInactiveThresholdMins(): number {
  try {
    if (typeof localStorage === "undefined") {
      return DEFAULT_INACTIVE_AFTER_MINS;
    }
    const raw = localStorage.getItem(INACTIVE_AFTER_MINS_STORAGE_KEY);
    if (raw === null || raw.trim() === "") {
      return DEFAULT_INACTIVE_AFTER_MINS;
    }
    const parsed = Number(raw);
    if (!Number.isFinite(parsed) || parsed < 0) {
      return DEFAULT_INACTIVE_AFTER_MINS;
    }
    return Math.floor(parsed);
  } catch {
    return DEFAULT_INACTIVE_AFTER_MINS;
  }
}

export function setInactiveThresholdMins(mins: number): void {
  const normalized =
    Number.isFinite(mins) && mins >= 0 ? Math.floor(mins) : DEFAULT_INACTIVE_AFTER_MINS;
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(INACTIVE_AFTER_MINS_STORAGE_KEY, String(normalized));
    }
  } catch {
    // ignore storage quota/privacy failures
  }
  if (typeof window !== "undefined") {
    window.dispatchEvent(
      new CustomEvent<number>(INACTIVITY_THRESHOLD_EVENT, { detail: normalized }),
    );
  }
}

export function useInactiveThresholdMins(): number {
  const [mins, setMins] = useState<number>(() => getInactiveThresholdMins());

  useEffect(() => {
    if (typeof window === "undefined") {
      return;
    }
    const onCustom = (e: Event) => {
      const detail = (e as CustomEvent<number>).detail;
      if (typeof detail === "number" && Number.isFinite(detail) && detail >= 0) {
        setMins(Math.floor(detail));
      } else {
        setMins(getInactiveThresholdMins());
      }
    };
    const onStorage = (e: StorageEvent) => {
      if (e.key === null || e.key === INACTIVE_AFTER_MINS_STORAGE_KEY) {
        setMins(getInactiveThresholdMins());
      }
    };
    window.addEventListener(INACTIVITY_THRESHOLD_EVENT, onCustom);
    window.addEventListener("storage", onStorage);
    return () => {
      window.removeEventListener(INACTIVITY_THRESHOLD_EVENT, onCustom);
      window.removeEventListener("storage", onStorage);
    };
  }, []);

  return mins;
}

export function useActivityClockSecs(): number {
  const [nowSecs, setNowSecs] = useState<number>(() => Math.floor(Date.now() / 1000));

  useEffect(() => {
    if (typeof window === "undefined") {
      return;
    }
    const tick = () => setNowSecs(Math.floor(Date.now() / 1000));
    const timer = window.setInterval(tick, 60_000);
    const onVisibility = () => {
      if (typeof document !== "undefined" && document.visibilityState === "visible") {
        tick();
      }
    };
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, []);

  return nowSecs;
}

export function classifyWorkerActivity(
  worker: Worker,
  runState: AgentRunStatus | null | undefined,
  nowSecs: number,
  thresholdMins: number,
): WorkerActivityState {
  if (worker.state === "merged" || worker.state === "aborted" || worker.state === "failed") {
    return "past";
  }
  if (
    worker.state === "running" ||
    worker.state === "queued" ||
    worker.state === "needs_human"
  ) {
    return "live";
  }
  if (isRunStateBusy(runState)) {
    return "live";
  }
  if (thresholdMins <= 0) {
    return "live";
  }
  if (
    worker.state === "ready_for_review" &&
    worker.updated_at > 0 &&
    nowSecs - worker.updated_at >= thresholdMins * 60
  ) {
    return "inactive";
  }
  return "live";
}

export function isCaptainInactive(
  mission: Mission,
  crew: readonly Worker[],
  runState: AgentRunStatus | null | undefined,
  openInboxCount: number,
  nowSecs: number,
  thresholdMins: number,
  workerRunStates?: Readonly<Record<string, AgentRunStatus>>,
): boolean {
  if (thresholdMins <= 0) {
    return false;
  }
  if (isRunStateBusy(runState)) {
    return false;
  }
  if (openInboxCount > 0) {
    return false;
  }
  if (!mission.captain_session_id && !runState?.session_active) {
    return false;
  }
  if (
    crew.some(
      (w) =>
        classifyWorkerActivity(w, workerRunStates?.[w.id] ?? null, nowSecs, thresholdMins) ===
        "live",
    )
  ) {
    return false;
  }
  return mission.updated_at > 0 && nowSecs - mission.updated_at >= thresholdMins * 60;
}

export function formatIdleDuration(updatedAtSecs: number, nowSecs: number): string {
  const diffSecs = Math.max(0, Math.floor(nowSecs - updatedAtSecs));
  // why: a missing timestamp must not show up as "NaNd"
  if (!Number.isFinite(diffSecs) || diffSecs < 60) {
    return "<1m";
  }
  const mins = Math.floor(diffSecs / 60);
  if (mins < 60) {
    return `${mins}m`;
  }
  const hours = Math.floor(mins / 60);
  if (hours < 24) {
    return `${hours}h`;
  }
  const days = Math.floor(hours / 24);
  return `${days}d`;
}
