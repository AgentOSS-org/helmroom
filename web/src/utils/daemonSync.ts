import type { DaemonConnectionConfig, HealthResponse } from "../api/types";

export const DEFAULT_LOCAL_DAEMON_ORIGIN = "http://127.0.0.1:7710";
export const RELOAD_GUARD_STORAGE_KEY = "helmroom.reloadedForVersion.v1";
export const MANUAL_DESKTOP_RESTART_KEY = "helmroom.manualDesktopRestart.v1";
export const DEFAULT_UPDATE_WAIT_TIMEOUT_MS = 90_000;
export const DEFAULT_POLL_INTERVAL_MS = 400;

export type TauriInvoke = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;

export interface DesktopShellInfo {
  readonly version: string;
  readonly binary_replaced: boolean;
  readonly exe_path: string;
}

export type DesktopShellSyncState =
  | { readonly kind: "current" }
  | {
      readonly kind: "relaunch-available";
      readonly reason: "binary_replaced" | "version_skew";
      readonly runningVersion: string;
      readonly targetVersion: string;
      readonly message: string;
    }
  | {
      readonly kind: "manual-restart-needed";
      readonly targetVersion: string;
      readonly message: string;
    };

export interface LocationLike {
  readonly protocol: string;
  readonly hostname: string;
}

export function normalizeVersionTag(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return "";
  }
  return trimmed.replace(/^[vV]+/, "").toLowerCase();
}

export function formatVersionTag(raw: string): string {
  const normalized = normalizeVersionTag(raw);
  return normalized.length > 0 ? `v${normalized}` : "";
}

export function isTauriEmbeddedLocation(loc: LocationLike): boolean {
  return loc.protocol === "tauri:" || loc.hostname === "tauri.localhost";
}

export function resolveLiveDaemonConsoleUrl(
  cfg: DaemonConnectionConfig,
  loc: LocationLike,
): string | null {
  if (cfg.kind !== "local" || !isTauriEmbeddedLocation(loc)) {
    return null;
  }
  const rawUrl = cfg.url.trim();
  if (rawUrl.length === 0) {
    return `${DEFAULT_LOCAL_DAEMON_ORIGIN}/`;
  }
  let parsed: URL;
  try {
    parsed = new URL(rawUrl);
  } catch {
    return null;
  }
  if (parsed.protocol !== "http:") {
    return null;
  }
  // why: reconstruct from static loopback host literals and a validated port integer so no raw DOM/storage text enters location.replace()
  const safeHost =
    parsed.hostname === "127.0.0.1"
      ? "127.0.0.1"
      : parsed.hostname === "localhost"
        ? "localhost"
        : null;
  if (!safeHost) {
    return null;
  }
  if (parsed.port === "") {
    return `http://${safeHost}/`;
  }
  const portNum = Number.parseInt(parsed.port, 10);
  if (!Number.isInteger(portNum) || portNum < 1 || portNum > 65535) {
    return null;
  }
  return `http://${safeHost}:${portNum}/`;
}

export type UiVersionSyncDecision =
  | { readonly action: "none" }
  | { readonly action: "navigate"; readonly targetUrl: string; readonly targetVersion: string }
  | { readonly action: "reload"; readonly targetVersion: string };

export interface DecideUiVersionSyncInput {
  readonly uiVersion: string;
  readonly daemonVersion: string;
  readonly isProd: boolean;
  readonly isEmbeddedTauriLocal: boolean;
  readonly liveConsoleUrl: string | null;
  readonly lastReloadedForVersion: string | null;
}

export function decideUiVersionSync(input: DecideUiVersionSyncInput): UiVersionSyncDecision {
  const daemonNorm = normalizeVersionTag(input.daemonVersion);
  if (input.isEmbeddedTauriLocal && input.liveConsoleUrl) {
    return {
      action: "navigate",
      targetUrl: input.liveConsoleUrl,
      targetVersion: daemonNorm,
    };
  }
  if (!input.isProd) {
    return { action: "none" };
  }
  const uiNorm = normalizeVersionTag(input.uiVersion);
  if (!uiNorm || !daemonNorm || uiNorm === daemonNorm) {
    return { action: "none" };
  }
  const guardNorm = input.lastReloadedForVersion
    ? normalizeVersionTag(input.lastReloadedForVersion)
    : "";
  if (guardNorm === daemonNorm) {
    return { action: "none" };
  }
  return {
    action: "reload",
    targetVersion: daemonNorm,
  };
}

export function readReloadGuardVersion(): string | null {
  try {
    return sessionStorage.getItem(RELOAD_GUARD_STORAGE_KEY);
  } catch {
    return null;
  }
}

export function writeReloadGuardVersion(version: string): void {
  const norm = normalizeVersionTag(version);
  if (!norm) {
    return;
  }
  try {
    sessionStorage.setItem(RELOAD_GUARD_STORAGE_KEY, norm);
  } catch {
    return;
  }
}

export function clearReloadGuardVersion(): void {
  try {
    sessionStorage.removeItem(RELOAD_GUARD_STORAGE_KEY);
  } catch {
    return;
  }
}

export function readManualDesktopRestartVersion(): string | null {
  try {
    return sessionStorage.getItem(MANUAL_DESKTOP_RESTART_KEY);
  } catch {
    return null;
  }
}

export function writeManualDesktopRestartVersion(version: string): void {
  const norm = normalizeVersionTag(version);
  if (!norm) {
    return;
  }
  try {
    sessionStorage.setItem(MANUAL_DESKTOP_RESTART_KEY, norm);
  } catch {
    return;
  }
}

export function clearManualDesktopRestartVersion(): void {
  try {
    sessionStorage.removeItem(MANUAL_DESKTOP_RESTART_KEY);
  } catch {
    return;
  }
}

export function getTauriInvoke(): TauriInvoke | null {
  if (typeof window === "undefined") {
    return null;
  }
  const invoke = (
    window as Window & {
      readonly __TAURI_INTERNALS__?: {
        readonly invoke?: TauriInvoke;
      };
    }
  ).__TAURI_INTERNALS__?.invoke;
  return typeof invoke === "function" ? invoke : null;
}

export function isRunningInTauriShell(): boolean {
  return getTauriInvoke() !== null;
}

export async function probeDesktopShellInfo(
  invokeOverride?: TauriInvoke | null,
): Promise<DesktopShellInfo | null> {
  const invoke = invokeOverride === undefined ? getTauriInvoke() : invokeOverride;
  if (!invoke) {
    return null;
  }
  try {
    const raw = await invoke("desktop_shell_info");
    if (raw === null || typeof raw !== "object") {
      return null;
    }
    const rec = raw as Record<string, unknown>;
    if (
      typeof rec.version !== "string" ||
      typeof rec.binary_replaced !== "boolean" ||
      typeof rec.exe_path !== "string"
    ) {
      return null;
    }
    return {
      version: rec.version,
      binary_replaced: rec.binary_replaced,
      exe_path: rec.exe_path,
    };
  } catch {
    return null;
  }
}

export async function relaunchDesktopApp(
  invokeOverride?: TauriInvoke | null,
): Promise<{ readonly ok: true } | { readonly ok: false; readonly reason: string }> {
  const invoke = invokeOverride === undefined ? getTauriInvoke() : invokeOverride;
  if (!invoke) {
    return { ok: false, reason: "Not running inside Helmroom desktop." };
  }
  try {
    await invoke("relaunch_desktop_app");
    return { ok: true };
  } catch (err) {
    const reason =
      err instanceof Error
        ? err.message
        : typeof err === "string" && err.trim().length > 0
          ? err.trim()
          : "Failed relaunching Helmroom desktop.";
    return { ok: false, reason };
  }
}

export interface EvaluateDesktopShellSyncInput {
  readonly shellInfo: DesktopShellInfo | null;
  readonly inTauriShell: boolean;
  readonly daemonVersion: string;
  readonly isLocalDaemon: boolean;
  readonly manualRestartFallbackVersion?: string | null;
}

export function evaluateDesktopShellSync(
  input: EvaluateDesktopShellSyncInput,
): DesktopShellSyncState {
  if (!input.inTauriShell) {
    return { kind: "current" };
  }
  const daemonNorm = normalizeVersionTag(input.daemonVersion);
  const daemonTag = formatVersionTag(input.daemonVersion);
  if (input.shellInfo) {
    const shellNorm = normalizeVersionTag(input.shellInfo.version);
    const shellTag = formatVersionTag(input.shellInfo.version);
    if (input.shellInfo.binary_replaced) {
      const targetTag = daemonTag || shellTag;
      return {
        kind: "relaunch-available",
        reason: "binary_replaced",
        runningVersion: shellTag,
        targetVersion: targetTag,
        message:
          daemonTag && shellTag && daemonNorm !== shellNorm
            ? `Helmroom desktop was updated on disk (window running ${shellTag}, daemon ${daemonTag}). Relaunch to activate the new desktop app.`
            : "Helmroom desktop was updated on disk. Relaunch to activate the new desktop binary.",
      };
    }
    if (input.isLocalDaemon && shellNorm && daemonNorm && shellNorm !== daemonNorm) {
      return {
        kind: "relaunch-available",
        reason: "version_skew",
        runningVersion: shellTag,
        targetVersion: daemonTag,
        message: `Running desktop window ${shellTag} while local daemon is ${daemonTag}. Relaunch Helmroom desktop to sync.`,
      };
    }
    return { kind: "current" };
  }

  const fallbackNorm = input.manualRestartFallbackVersion
    ? normalizeVersionTag(input.manualRestartFallbackVersion)
    : "";
  if (fallbackNorm) {
    const targetTag = formatVersionTag(fallbackNorm);
    return {
      kind: "manual-restart-needed",
      targetVersion: targetTag,
      message: `Updated to ${targetTag}. Quit and reopen Helmroom once to activate the new desktop app.`,
    };
  }
  return { kind: "current" };
}

export async function probeUiRootReady(
  targetUrl: string,
  fetchImpl: typeof fetch = fetch,
  timeoutMs = 5_000,
): Promise<boolean> {
  const controller = new AbortController();
  const timer =
    typeof globalThis.setTimeout === "function"
      ? globalThis.setTimeout(() => controller.abort(), timeoutMs)
      : undefined;
  try {
    const res = await fetchImpl(targetUrl, {
      method: "GET",
      cache: "no-store",
      signal: controller.signal,
    });
    if (!res.ok) {
      return false;
    }
    const html = await res.text();
    return html.includes('id="root"') || html.includes("id='root'");
  } catch {
    return false;
  } finally {
    if (timer !== undefined && typeof globalThis.clearTimeout === "function") {
      globalThis.clearTimeout(timer);
    }
  }
}

export interface DaemonVerdictProgress {
  readonly elapsedMs: number;
  readonly sawOffline: boolean;
  readonly observedVersion: string | null;
}

export interface WaitForDaemonVerdictOptions {
  readonly probeHealthz: () => Promise<Pick<HealthResponse, "ok" | "version">>;
  readonly probeUiRoot: () => Promise<boolean>;
  readonly expectedVersion?: string;
  readonly timeoutMs?: number;
  readonly pollIntervalMs?: number;
  readonly initialDelayMs?: number;
  readonly isCancelled?: () => boolean;
  readonly onProgress?: (progress: DaemonVerdictProgress) => void;
  readonly sleep?: (ms: number) => Promise<void>;
  readonly now?: () => number;
}

export type DaemonVerdictResult =
  | { readonly ok: true; readonly version: string }
  | {
      readonly ok: false;
      readonly reason: "cancelled" | "timeout";
      readonly lastVersion: string | null;
    };

function defaultSleep(ms: number): Promise<void> {
  return new Promise((resolve) => globalThis.setTimeout(resolve, ms));
}

export async function waitForVerifiedDaemonVerdict(
  opts: WaitForDaemonVerdictOptions,
): Promise<DaemonVerdictResult> {
  const timeoutMs = opts.timeoutMs ?? DEFAULT_UPDATE_WAIT_TIMEOUT_MS;
  const pollIntervalMs = opts.pollIntervalMs ?? DEFAULT_POLL_INTERVAL_MS;
  const initialDelayMs = opts.initialDelayMs ?? 500;
  const sleep = opts.sleep ?? defaultSleep;
  const now = opts.now ?? (() => Date.now());
  const isCancelled = opts.isCancelled ?? (() => false);
  const expectedNorm = opts.expectedVersion ? normalizeVersionTag(opts.expectedVersion) : "";

  const startedAt = now();
  if (initialDelayMs > 0) {
    await sleep(initialDelayMs);
  }
  if (isCancelled()) {
    return { ok: false, reason: "cancelled", lastVersion: null };
  }

  let sawOffline = false;
  let lastVersion: string | null = null;
  let attempt = 0;

  while (true) {
    if (isCancelled()) {
      return { ok: false, reason: "cancelled", lastVersion };
    }
    try {
      const health = await opts.probeHealthz();
      if (health.ok) {
        const liveNorm = normalizeVersionTag(health.version);
        const liveTag = formatVersionTag(health.version);
        if (liveTag) {
          lastVersion = liveTag;
        }
        const versionSatisfied = expectedNorm
          ? liveNorm === expectedNorm
          : sawOffline || attempt >= 3;
        if (versionSatisfied) {
          const uiReady = await opts.probeUiRoot();
          if (isCancelled()) {
            return { ok: false, reason: "cancelled", lastVersion };
          }
          if (uiReady) {
            return { ok: true, version: liveTag || formatVersionTag(opts.expectedVersion ?? "") };
          }
        }
      } else {
        sawOffline = true;
      }
    } catch {
      sawOffline = true;
    }

    const elapsedMs = Math.max(0, now() - startedAt);
    opts.onProgress?.({
      elapsedMs,
      sawOffline,
      observedVersion: lastVersion,
    });
    if (elapsedMs >= timeoutMs) {
      return { ok: false, reason: "timeout", lastVersion };
    }
    attempt += 1;
    await sleep(pollIntervalMs);
  }
}
