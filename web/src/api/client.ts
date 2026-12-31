import { streamResponseToTauriDownloads, type TauriInvokeFn } from "../utils/fileViewer";
import type {
  AdminInterjectResponse,
  AgentRunStatus,
  ApplySystemUpdateRequest,
  ApplySystemUpdateResponse,
  ApproveSkillProposalPayload,
  ApproveSkillProposalResponse,
  AuthFlowStatus,
  AuthStatus,
  BroadcastChatRequest,
  BroadcastChatResponse,
  ChatAttachment,
  ChatCard,
  ChatMessage,
  CreateMissionRequest,
  CreatePinPayload,
  CreateProjectRequest,
  CreateSandboxProfileRequest,
  CreateSkillProposalPayload,
  DaemonConnectionConfig,
  DefaultRoleRoutingResponse,
  DeletePinResponse,
  DeleteSandboxProfileResponse,
  DeleteSkillFileResponse,
  DeleteSkillResponse,
  DestroySandboxResponse,
  DestroyWorkerResponse,
  DiscoverSkillsResponse,
  DownloadWorkspaceFileResult,
  DoctorReport,
  HealthResponse,
  ListPinsResponse,
  ListSandboxInstancesResponse,
  ListSandboxKindsResponse,
  ListSandboxProfilesResponse,
  ListSkillFilesResponse,
  ListSkillProposalsResponse,
  ListSkillsResponse,
  LiveModelInfo,
  LocalProfileCandidate,
  Mission,
  MissionDetail,
  MissionProgress,
  MissionProgressResponse,
  MissionRoleRoutingResponse,
  OverlapPolicy,
  PinItem,
  PinScope,
  PlanUsageResponse,
  PreviewScheduleResponse,
  ProbeSandboxPreviewRequest,
  Project,
  ProviderAccount,
  ProviderPlan,
  ProviderStatus,
  ReasoningEffort,
  ReorderMissionsResponse,
  ReorderProjectsResponse,
  RespondChatCardRequest,
  RespondChatCardResponse,
  RestartDaemonResponse,
  RoleProfileOverride,
  RoleRoutingConfig,
  RunNowScheduleResponse,
  SandboxDetectResponse,
  SandboxExposedPortResponse,
  SandboxInstance,
  SandboxProbePreviewResponse,
  SandboxProbeResponse,
  SandboxProfile,
  MissionSandboxPolicy,
  SandboxSnapshotResponse,
  ScheduleKind,
  ScheduleRun,
  ScheduleStatus,
  ScheduleWithPreviewResponse,
  ScheduledPrompt,
  SharedFile,
  SharedFileMeta,
  SkillAttachmentResponse,
  SkillAttachmentScope,
  SkillDetailResponse,
  SkillFileContent,
  SkillProposalStatus,
  SkillProposalSummary,
  SkillSummary,
  SpawnWorkerRequest,
  SpindownWorkerResponse,
  SystemUpdateCheckResponse,
  TopologyResponse,
  UpdateMissionRequest,
  UpdatePinPayload,
  UpdateProjectRequest,
  UpdateSandboxProfileRequest,
  Worker,
  WorkerDefaults,
  WorkspacePdfInfo,
} from "./types";

const PROTOCOL_VERSION = "1";
const STORAGE_KEY = "helmroom.daemon.config.v1";
const LEGACY_STORAGE_KEY = "captain.daemon.config.v1";

export const DEFAULT_LOCAL_DAEMON_URL = "http://127.0.0.1:7710";

const SANDBOX_PROBE_TIMEOUT_MS = 60_000;
const SANDBOX_ACTION_TIMEOUT_MS = 120_000;
const SANDBOX_BOOT_TIMEOUT_MS = 270_000;

export function loadDaemonConfig(): DaemonConnectionConfig {
  try {
    const raw = localStorage.getItem(STORAGE_KEY) ?? localStorage.getItem(LEGACY_STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<DaemonConnectionConfig>;
      const kind = parsed.kind === "remote" ? "remote" : "local";
      const url = typeof parsed.url === "string" ? parsed.url.trim() : "";
      return { kind, url, bearerToken: "" };
    }
  } catch {
    return { kind: "local", url: "", bearerToken: "" };
  }
  return { kind: "local", url: "", bearerToken: "" };
}

export function saveDaemonConfig(cfg: DaemonConnectionConfig): void {
  try {
    localStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({ kind: cfg.kind, url: cfg.url.trim() }),
    );
  } catch {
    return;
  }
}

export function validateDaemonUrl(kind: "local" | "remote", rawUrl: string): string | null {
  const trimmed = rawUrl.trim();
  if (kind === "local" && trimmed === "") {
    return null;
  }
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return "Enter a valid URL such as http://127.0.0.1:7710 or https://devbox.internal:7710.";
  }
  if (parsed.username || parsed.password) {
    return "Embedded credentials in URL are not allowed.";
  }
  const host = parsed.hostname.toLowerCase();
  const isLoopback = host === "localhost" || host === "127.0.0.1" || host === "[::1]" || host === "::1";
  if (parsed.protocol === "http:" && !isLoopback) {
    return "Remote daemons require https://. Plain http:// is allowed strictly on loopback.";
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    return "Only http:// (loopback) and https:// URLs are supported.";
  }
  return null;
}

export class CaptainApiError extends Error {
  readonly code: string;
  readonly hint: string;
  readonly status: number;

  constructor(code: string, message: string, hint: string, status: number) {
    super(message);
    this.code = code;
    this.hint = hint;
    this.status = status;
  }
}

/** True for the daemon's answer that it has no such thing, which is also how an older daemon answers a newer request. */
export function isNotFound(err: unknown): boolean {
  return err instanceof CaptainApiError && err.status === 404;
}

/** True when the daemon does not know the request at all: an older one answers a newer route with 404, or 405 when it knows the path for something else. */
export function isUnknownRoute(err: unknown): boolean {
  return err instanceof CaptainApiError && (err.status === 404 || err.status === 405);
}

function daemonUnreachableError(): CaptainApiError {
  return new CaptainApiError(
    "E_UNREACHABLE",
    "Could not reach the Helmroom daemon. Check that it is running, then try again.",
    "Start helmroomd or check the connection in Settings.",
    0,
  );
}

/** The code of a request its caller cancelled. Such an answer is never shown: whoever cancelled no longer wants it. */
export const REQUEST_CANCELLED_CODE = "E_CANCELLED";

function requestCancelledError(): CaptainApiError {
  return new CaptainApiError(REQUEST_CANCELLED_CODE, "The request was cancelled.", "", 0);
}

export class CaptainClient {
  private readonly baseUrl: string;
  private readonly bearerToken: string;

  constructor(cfg: DaemonConnectionConfig) {
    const inTauri =
      typeof window !== "undefined" &&
      (window.location.protocol === "tauri:" ||
        window.location.hostname === "tauri.localhost" ||
        "__TAURI_INTERNALS__" in window);
    if (cfg.kind === "local" && cfg.url.trim() === "") {
      this.baseUrl = inTauri ? DEFAULT_LOCAL_DAEMON_URL : "";
    } else {
      this.baseUrl = cfg.url.trim().replace(/\/+$/, "");
    }
    this.bearerToken = cfg.bearerToken.trim();
  }

  private async request<T>(
    method: string,
    path: string,
    body?: unknown,
    timeoutMs = 25_000,
    cancel?: AbortSignal,
  ): Promise<T> {
    const headers: Record<string, string> = {
      "X-Helmroom-Protocol": PROTOCOL_VERSION,
      Accept: "application/json",
    };
    if (body !== undefined) {
      headers["Content-Type"] = "application/json";
    }
    if (this.bearerToken.length > 0) {
      headers.Authorization = `Bearer ${this.bearerToken}`;
    }

    const controller = new AbortController();
    const timer =
      typeof window !== "undefined"
        ? window.setTimeout(() => controller.abort(), timeoutMs)
        : null;
    // why: the caller gave up on the answer, which is not the daemon being slow, so it gets its own error
    const onCancel = () => controller.abort();
    if (cancel?.aborted) {
      controller.abort();
    } else {
      cancel?.addEventListener("abort", onCancel);
    }
    const init: RequestInit = {
      method,
      headers,
      credentials: this.baseUrl === "" ? "same-origin" : "include",
      signal: controller.signal,
    };
    if (body !== undefined) {
      init.body = JSON.stringify(body);
    }
    let res: Response;
    try {
      res = await fetch(`${this.baseUrl}${path}`, init);
    } catch (eObj) {
      if (cancel?.aborted) {
        throw requestCancelledError();
      }
      if (eObj instanceof Error && eObj.name === "AbortError") {
        throw new CaptainApiError(
          "E_TIMEOUT",
          "Request timed out while waiting on the Helmroom daemon.",
          "The host or daemon may be under heavy load. Retry in a moment or check Settings.",
          504,
        );
      }
      throw daemonUnreachableError();
    } finally {
      if (timer !== null) {
        window.clearTimeout(timer);
      }
      cancel?.removeEventListener("abort", onCancel);
    }

    const text = await res.text();
    let parsed: unknown = null;
    if (text.length > 0) {
      try {
        parsed = JSON.parse(text);
      } catch {
        parsed = null;
      }
    }

    if (!res.ok) {
      const env = parsed as { error?: { code?: string; message?: string; hint?: string } } | null;
      throw new CaptainApiError(
        env?.error?.code ?? "E_INTERNAL",
        env?.error?.message ?? `Request failed with HTTP ${res.status}`,
        env?.error?.hint ?? "Check daemon connectivity in Settings.",
        res.status,
      );
    }
    return parsed as T;
  }

  authStatus(): Promise<AuthStatus> {
    return this.request<AuthStatus>("GET", "/v1/auth/status");
  }

  bootstrap(handle: string, password: string): Promise<unknown> {
    return this.request("POST", "/v1/auth/bootstrap", { handle, password });
  }

  login(handle: string, password: string): Promise<unknown> {
    return this.request("POST", "/v1/auth/login", { handle, password });
  }

  logout(): Promise<unknown> {
    return this.request("POST", "/v1/auth/logout");
  }

  providers(): Promise<{ readonly mode: string; readonly providers: readonly ProviderStatus[] }> {
    return this.request("GET", "/v1/providers");
  }

  listModels(refresh = false): Promise<{ readonly models: readonly LiveModelInfo[] }> {
    return this.request("GET", refresh ? "/v1/models?refresh=true" : "/v1/models");
  }

  planUsage(): Promise<PlanUsageResponse> {
    return this.request("GET", "/v1/usage");
  }

  refreshUsage(): Promise<PlanUsageResponse> {
    return this.request("POST", "/v1/usage/refresh", undefined, 35_000);
  }

  listProjects(): Promise<{ readonly projects: readonly Project[] }> {
    return this.request("GET", "/v1/projects");
  }

  createProject(payload: CreateProjectRequest): Promise<Project> {
    return this.request("POST", "/v1/projects", {
      name: payload.name,
      description: payload.description ?? "",
      workspace_dir: payload.workspace_dir ?? "",
      parent_project_id: payload.parent_project_id ?? null,
      // why: a daemon from before sandboxes ignores the field only when it is absent
      ...(payload.sandbox_profile_id ? { sandbox_profile_id: payload.sandbox_profile_id } : {}),
    });
  }

  async updateProject(projectId: string, payload: UpdateProjectRequest): Promise<Project> {
    try {
      return await this.request(
        "PATCH",
        `/v1/projects/${encodeURIComponent(projectId)}`,
        payload,
      );
    } catch (err) {
      if (err instanceof CaptainApiError && (err.status === 404 || err.status === 405)) {
        throw new Error(
          "Your running helmroomd daemon is from an older build that doesn't support renaming or reparenting projects yet. Restart helmroomd to pick up the updated binary.",
        );
      }
      throw err;
    }
  }

  async reorderProjects(
    parentProjectId: string | null,
    projectIds: readonly string[],
  ): Promise<ReorderProjectsResponse> {
    try {
      return await this.request("POST", "/v1/projects/reorder", {
        parent_project_id: parentProjectId,
        project_ids: projectIds,
      });
    } catch (err) {
      if (err instanceof CaptainApiError && (err.status === 404 || err.status === 405)) {
        throw new Error(
          "Your running helmroomd daemon is from an older build that doesn't support reordering projects yet. Restart helmroomd to pick up the updated binary.",
        );
      }
      throw err;
    }
  }

  deleteProject(projectId: string): Promise<unknown> {
    return this.request("DELETE", `/v1/projects/${encodeURIComponent(projectId)}`);
  }

  updateProjectWorkerDefaults(
    projectId: string,
    payload: {
      readonly default_provider: ProviderPlan;
      readonly default_model: string;
      readonly default_reasoning: ReasoningEffort;
      readonly allow_agent_override: boolean;
      readonly max_concurrent_workers?: number;
    },
  ): Promise<Project> {
    return this.request(
      "PUT",
      `/v1/projects/${encodeURIComponent(projectId)}/worker-defaults`,
      payload,
    );
  }

  resetProjectWorkerDefaults(projectId: string): Promise<Project> {
    return this.request(
      "DELETE",
      `/v1/projects/${encodeURIComponent(projectId)}/worker-defaults`,
    );
  }

  listAccounts(provider?: ProviderPlan): Promise<{ readonly accounts: readonly ProviderAccount[] }> {
    const q = provider ? `?provider=${encodeURIComponent(provider)}` : "";
    return this.request("GET", `/v1/accounts${q}`);
  }

  createAccount(payload: {
    readonly provider: ProviderPlan;
    readonly label: string;
    readonly auth_method?: string;
    readonly workspace_ref?: string;
    readonly cli_command?: string;
    readonly config_dir?: string;
    readonly env_var_name?: string;
    readonly secret_value?: string;
    readonly is_default?: boolean;
  }): Promise<ProviderAccount> {
    return this.request("POST", "/v1/accounts", {
      provider: payload.provider,
      label: payload.label,
      auth_method: payload.auth_method ?? "",
      workspace_ref: payload.workspace_ref ?? "",
      cli_command: payload.cli_command ?? "",
      config_dir: payload.config_dir ?? "",
      env_var_name: payload.env_var_name ?? "",
      secret_value: payload.secret_value ?? "",
      is_default: payload.is_default ?? false,
    });
  }

  updateAccount(
    accountId: string,
    payload: {
      readonly label?: string;
      readonly cli_command?: string;
      readonly config_dir?: string;
      readonly enabled?: boolean;
      readonly is_default?: boolean;
    },
  ): Promise<ProviderAccount> {
    return this.request("PATCH", `/v1/accounts/${encodeURIComponent(accountId)}`, payload);
  }

  detectLocalAccounts(): Promise<{ readonly candidates: readonly LocalProfileCandidate[] }> {
    return this.request("GET", "/v1/accounts/detect");
  }

  startAccountAuth(payload: {
    readonly provider: ProviderPlan;
    readonly method: string;
    readonly label?: string;
    readonly workspace_ref?: string;
    readonly cli_command?: string;
  }): Promise<AuthFlowStatus> {
    return this.request("POST", "/v1/accounts/auth/start", {
      provider: payload.provider,
      method: payload.method,
      label: payload.label ?? "",
      workspace_ref: payload.workspace_ref ?? "",
      cli_command: payload.cli_command ?? "",
    });
  }

  pollAccountAuth(flowId: string): Promise<AuthFlowStatus> {
    return this.request("GET", `/v1/accounts/auth/${encodeURIComponent(flowId)}`);
  }

  cancelAccountAuth(flowId: string): Promise<unknown> {
    return this.request("DELETE", `/v1/accounts/auth/${encodeURIComponent(flowId)}`);
  }

  completeAccountAuth(
    flowId: string,
    payload: {
      readonly token_or_url?: string;
      readonly label?: string;
    },
  ): Promise<AuthFlowStatus> {
    return this.request("POST", `/v1/accounts/auth/${encodeURIComponent(flowId)}/complete`, {
      token_or_url: payload.token_or_url ?? "",
      label: payload.label ?? "",
    });
  }

  deleteAccount(accountId: string): Promise<unknown> {
    return this.request("DELETE", `/v1/accounts/${encodeURIComponent(accountId)}`);
  }

  updateWorkerDefaults(payload: {
    readonly default_provider: ProviderPlan;
    readonly default_model: string;
    readonly default_reasoning: ReasoningEffort;
    readonly allow_agent_override: boolean;
    readonly max_concurrent_workers?: number;
  }): Promise<WorkerDefaults> {
    return this.request("PUT", "/v1/settings/worker-defaults", payload);
  }

  doctor(): Promise<DoctorReport> {
    return this.request("GET", "/v1/doctor");
  }

  healthz(): Promise<HealthResponse> {
    return this.request("GET", "/healthz", undefined, 5_000);
  }

  checkSystemUpdate(opts?: { readonly refresh?: boolean }): Promise<SystemUpdateCheckResponse> {
    const qs = opts?.refresh ? "?refresh=1" : "";
    return this.request("GET", `/v1/system/update${qs}`, undefined, 30_000);
  }

  applySystemUpdate(payload?: ApplySystemUpdateRequest): Promise<ApplySystemUpdateResponse> {
    return this.request(
      "POST",
      "/v1/system/update/apply",
      payload ?? { restart: true },
      180_000,
    );
  }

  restartDaemon(): Promise<RestartDaemonResponse> {
    return this.request("POST", "/v1/system/restart", undefined, 15_000);
  }

  listMissions(): Promise<{
    readonly missions: readonly Mission[];
    readonly run_states?: Readonly<Record<string, AgentRunStatus>>;
    readonly open_inbox_counts?: Readonly<Record<string, number>>;
  }> {
    return this.request("GET", "/v1/missions");
  }

  topology(): Promise<TopologyResponse> {
    return this.request("GET", "/v1/topology");
  }

  /**
   * `activeOnly` leaves out every finished crewmate (merged, spun down or failed); `terminalLimit`
   * keeps at most that many, the most recently updated ones, and `activeOnly` wins when both are set.
   * A daemon older than 1.1.0 ignores both and answers with every crewmate, so a caller must cope
   * with getting more than it asked for.
   */
  listWorkers(
    missionId?: string,
    opts?: {
      readonly lite?: boolean;
      readonly terminalLimit?: number;
      readonly activeOnly?: boolean;
    },
  ): Promise<{ readonly workers: readonly Worker[] }> {
    const params = new URLSearchParams();
    if (missionId) {
      params.set("mission_id", missionId);
    }
    if (opts?.lite) {
      params.set("lite", "1");
    }
    if (opts?.activeOnly) {
      params.set("active_only", "1");
    } else if (
      opts?.terminalLimit !== undefined &&
      Number.isSafeInteger(opts.terminalLimit) &&
      opts.terminalLimit >= 0
    ) {
      // why: the daemon rejects a limit that is not a whole number, so anything else is left off and every crewmate comes back
      params.set("terminal_limit", String(opts.terminalLimit));
    }
    const qs = params.toString();
    return this.request("GET", `/v1/workers${qs ? `?${qs}` : ""}`);
  }

  createMission(payload: CreateMissionRequest): Promise<Mission> {
    return this.request("POST", "/v1/missions", {
      captain_name: payload.captain_name,
      captain_avatar: payload.captain_avatar,
      project_id: payload.project_id ?? null,
      title: payload.title ?? "",
      goal: payload.goal ?? "",
      captain_provider: payload.captain_provider ?? "claude",
      captain_model: payload.captain_model ?? null,
      captain_reasoning: payload.captain_reasoning ?? null,
      repo_path: "",
      target_branch: "",
      ...(payload.sandbox_profile_id ? { sandbox_profile_id: payload.sandbox_profile_id } : {}),
    });
  }

  getMission(id: string, opts?: { readonly lite?: boolean }): Promise<MissionDetail> {
    const q = opts?.lite ? "?lite=true" : "";
    return this.request("GET", `/v1/missions/${encodeURIComponent(id)}${q}`);
  }

  async updateMission(missionId: string, payload: UpdateMissionRequest): Promise<Mission> {
    try {
      return await this.request(
        "PATCH",
        `/v1/missions/${encodeURIComponent(missionId)}`,
        payload,
      );
    } catch (err) {
      if (err instanceof CaptainApiError && err.status === 405) {
        throw new Error(
          "Your running helmroomd daemon is from an older build that doesn't support editing or moving Captains yet. Restart helmroomd to pick up the updated binary.",
        );
      }
      throw err;
    }
  }

  async reorderMissions(
    projectId: string | null,
    missionIds: readonly string[],
  ): Promise<ReorderMissionsResponse> {
    try {
      return await this.request("POST", "/v1/missions/reorder", {
        project_id: projectId,
        mission_ids: missionIds,
      });
    } catch (err) {
      if (err instanceof CaptainApiError && (err.status === 404 || err.status === 405)) {
        throw new Error(
          "Your running helmroomd daemon is from an older build that doesn't support reordering Captains yet. Restart helmroomd to pick up the updated binary.",
        );
      }
      throw err;
    }
  }

  updateMissionProfile(
    missionId: string,
    payload: {
      readonly provider: ProviderPlan;
      readonly model: string;
      readonly reasoning_effort: ReasoningEffort;
      readonly account_id?: string | null;
    },
  ): Promise<Mission> {
    return this.request("PATCH", `/v1/missions/${encodeURIComponent(missionId)}/profile`, payload);
  }

  compactMissionContext(missionId: string): Promise<ChatMessage> {
    return this.request("POST", `/v1/missions/${encodeURIComponent(missionId)}/compact`, undefined, 120_000);
  }

  clearMissionContext(missionId: string): Promise<ChatMessage> {
    return this.request("POST", `/v1/missions/${encodeURIComponent(missionId)}/clear-context`);
  }

  cancelMissionTurn(
    missionId: string,
    mode?: import("./types").CancelTurnMode,
  ): Promise<{ readonly cancelled: boolean; readonly run_state: AgentRunStatus }> {
    return this.request(
      "POST",
      `/v1/missions/${encodeURIComponent(missionId)}/cancel-turn`,
      mode ? { mode } : {},
    );
  }

  async deleteMission(
    missionId: string,
  ): Promise<{ readonly deleted: boolean; readonly id: string; readonly deleted_crewmates: number }> {
    try {
      return await this.request("DELETE", `/v1/missions/${encodeURIComponent(missionId)}`);
    } catch (err) {
      if (err instanceof CaptainApiError && err.status === 405) {
        throw new Error(
          "Your running helmroomd daemon is from an older build that doesn't support removing Captains yet. Restart helmroomd to pick up the updated binary (active subagents will re-attach automatically).",
        );
      }
      throw err;
    }
  }

  spawnWorker(payload: SpawnWorkerRequest): Promise<Worker> {
    return this.request("POST", "/v1/workers", payload);
  }

  updateWorkerProfile(
    workerId: string,
    payload: {
      readonly provider: ProviderPlan;
      readonly model: string;
      readonly reasoning_effort: ReasoningEffort;
      readonly account_id?: string | null;
    },
  ): Promise<Worker> {
    return this.request("PATCH", `/v1/workers/${encodeURIComponent(workerId)}/profile`, payload);
  }

  compactWorkerContext(workerId: string): Promise<ChatMessage> {
    return this.request(
      "POST",
      `/v1/workers/${encodeURIComponent(workerId)}/compact`,
      undefined,
      120_000,
    );
  }

  clearWorkerContext(workerId: string): Promise<ChatMessage> {
    return this.request("POST", `/v1/workers/${encodeURIComponent(workerId)}/clear-context`);
  }

  spindownWorker(workerId: string, reason?: string): Promise<SpindownWorkerResponse> {
    return this.request(
      "POST",
      `/v1/workers/${encodeURIComponent(workerId)}/spindown`,
      reason ? { reason } : {},
      120_000,
    );
  }

  stopWorker(workerId: string): Promise<Worker> {
    return this.request("POST", `/v1/workers/${encodeURIComponent(workerId)}/stop`);
  }

  cancelWorkerTurn(
    workerId: string,
    mode?: import("./types").CancelTurnMode,
  ): Promise<{ readonly cancelled: boolean; readonly run_state: AgentRunStatus }> {
    return this.request(
      "POST",
      `/v1/workers/${encodeURIComponent(workerId)}/cancel-turn`,
      mode ? { mode } : {},
    );
  }

  /** Reads one crewmate with its whole prompt. Daemons up to 1.3.0 answer 405. */
  getWorker(workerId: string): Promise<{ readonly worker: Worker }> {
    return this.request("GET", `/v1/workers/${encodeURIComponent(workerId)}`);
  }

  destroyWorker(workerId: string): Promise<DestroyWorkerResponse> {
    return this.request("DELETE", `/v1/workers/${encodeURIComponent(workerId)}`);
  }

  /**
   * Reads the newest messages of a room; with `beforeId` the ones just before that message, and with
   * `afterId` the ones after it, oldest first. Daemons up to 1.3.0 ignore `afterId` and answer with the
   * newest messages, that message among them.
   */
  listChat(
    missionId: string,
    workerId: string | null,
    opts?: { readonly limit?: number; readonly beforeId?: string; readonly afterId?: string },
  ): Promise<{ readonly messages: readonly ChatMessage[]; readonly has_more?: boolean }> {
    const parts = [`mission_id=${encodeURIComponent(missionId)}`];
    if (workerId) {
      parts.push(`worker_id=${encodeURIComponent(workerId)}`);
    }
    if (opts?.limit && opts.limit > 0) {
      parts.push(`limit=${encodeURIComponent(String(opts.limit))}`);
    }
    if (opts?.beforeId) {
      parts.push(`before_id=${encodeURIComponent(opts.beforeId)}`);
    } else if (opts?.afterId) {
      parts.push(`after_id=${encodeURIComponent(opts.afterId)}`);
    }
    return this.request("GET", `/v1/chat?${parts.join("&")}`);
  }

  listPairChat(
    missionA: string,
    workerA: string | null,
    missionB: string,
    workerB: string | null,
  ): Promise<{ readonly messages: readonly ChatMessage[] }> {
    const parts = [
      `mission_a=${encodeURIComponent(missionA)}`,
      `mission_b=${encodeURIComponent(missionB)}`,
    ];
    if (workerA) {
      parts.push(`worker_a=${encodeURIComponent(workerA)}`);
    }
    if (workerB) {
      parts.push(`worker_b=${encodeURIComponent(workerB)}`);
    }
    return this.request("GET", `/v1/chat/pair?${parts.join("&")}`);
  }

  interjectPairChat(payload: {
    readonly mission_a: string;
    readonly worker_a?: string | null;
    readonly mission_b: string;
    readonly worker_b?: string | null;
    readonly body: string;
  }): Promise<AdminInterjectResponse> {
    return this.request("POST", "/v1/chat/pair/interject", {
      mission_a: payload.mission_a,
      worker_a: payload.worker_a ?? null,
      mission_b: payload.mission_b,
      worker_b: payload.worker_b ?? null,
      body: payload.body,
    });
  }

  sendChat(payload: {
    readonly mission_id: string;
    readonly target_worker_id?: string | null;
    readonly from_worker_id?: string | null;
    readonly from_mission_id?: string | null;
    readonly body: string;
    readonly attachments?: readonly string[];
  }): Promise<ChatMessage> {
    return this.request("POST", "/v1/chat", payload);
  }

  async broadcastChat(payload: BroadcastChatRequest): Promise<BroadcastChatResponse> {
    try {
      return await this.request("POST", "/v1/chat/broadcast", payload, 45_000);
    } catch (err) {
      if (err instanceof CaptainApiError && (err.status === 404 || err.status === 405)) {
        throw new Error(
          "Your running helmroomd daemon is from an older build that doesn't support broadcasting to all Captains yet. Restart helmroomd to pick up the updated binary.",
        );
      }
      throw err;
    }
  }

  async uploadWorkspaceAttachment(missionId: string, file: File): Promise<ChatAttachment> {
    const headers: Record<string, string> = {
      "X-Helmroom-Protocol": PROTOCOL_VERSION,
      Accept: "application/json",
      "Content-Type": file.type && file.type.trim().length > 0 ? file.type : "application/octet-stream",
    };
    if (this.bearerToken.length > 0) {
      headers.Authorization = `Bearer ${this.bearerToken}`;
    }

    const controller = new AbortController();
    const timer =
      typeof window !== "undefined"
        ? window.setTimeout(() => controller.abort(), 120_000)
        : null;
    const qs = new URLSearchParams({ name: file.name || "attachment.bin" });
    let res: Response;
    try {
      res = await fetch(
        `${this.baseUrl}/v1/missions/${encodeURIComponent(missionId)}/workspace/upload?${qs.toString()}`,
        {
          method: "POST",
          headers,
          credentials: this.baseUrl === "" ? "same-origin" : "include",
          body: file,
          signal: controller.signal,
        },
      );
    } catch (eObj) {
      if (eObj instanceof Error && eObj.name === "AbortError") {
        throw new CaptainApiError(
          "E_TIMEOUT",
          "Attachment upload timed out while waiting on the Helmroom daemon.",
          "Retry uploading the file or attach a smaller file.",
          504,
        );
      }
      throw daemonUnreachableError();
    } finally {
      if (timer !== null) {
        window.clearTimeout(timer);
      }
    }

    const text = await res.text();
    let parsed: unknown = null;
    if (text.length > 0) {
      try {
        parsed = JSON.parse(text);
      } catch {
        parsed = null;
      }
    }
    if (!res.ok) {
      const env = parsed as { error?: { code?: string; message?: string; hint?: string } } | null;
      throw new CaptainApiError(
        env?.error?.code ?? "E_INTERNAL",
        env?.error?.message ?? `Attachment upload failed with HTTP ${res.status}`,
        env?.error?.hint ?? "Verify file size (<= 25 MiB) and daemon connectivity.",
        res.status,
      );
    }
    return parsed as ChatAttachment;
  }

  listWorkspace(
    missionId: string,
    opts?: { readonly mode?: "browse"; readonly dir?: string; readonly q?: string },
  ): Promise<{
    readonly mission_id: string;
    readonly shared_dir: string;
    readonly files: readonly SharedFileMeta[];
    readonly folders?: readonly string[];
    readonly total_files?: number;
    readonly truncated?: boolean;
    readonly lazy?: boolean;
  }> {
    const params = new URLSearchParams();
    if (opts?.dir !== undefined) {
      params.set("dir", opts.dir);
    } else if (opts?.q !== undefined && opts.q.trim().length > 0) {
      params.set("q", opts.q.trim());
    } else if (opts?.mode) {
      params.set("mode", opts.mode);
    }
    const qs = params.toString();
    return this.request(
      "GET",
      `/v1/missions/${encodeURIComponent(missionId)}/workspace${qs ? `?${qs}` : ""}`,
    );
  }

  createWorkspaceFolder(
    missionId: string,
    path: string,
  ): Promise<{
    readonly mission_id: string;
    readonly shared_dir: string;
    readonly files: readonly SharedFileMeta[];
    readonly folders?: readonly string[];
    readonly total_files?: number;
    readonly truncated?: boolean;
    readonly lazy?: boolean;
  }> {
    return this.request("POST", `/v1/missions/${encodeURIComponent(missionId)}/workspace/folder`, {
      path,
    });
  }

  readWorkspaceFile(missionId: string, path: string): Promise<SharedFile> {
    return this.request(
      "GET",
      `/v1/missions/${encodeURIComponent(missionId)}/workspace/file?path=${encodeURIComponent(path)}`,
    );
  }

  workspaceFilePreviewUrl(missionId: string, path: string, rev?: string | number): string {
    const qs = new URLSearchParams({ path });
    if (rev !== undefined) {
      qs.set("v", String(rev));
    }
    return `${this.baseUrl}/v1/missions/${encodeURIComponent(missionId)}/workspace/preview?${qs.toString()}`;
  }

  workspaceFileRawUrl(missionId: string, path: string, rev?: string | number): string {
    const qs = new URLSearchParams({ path });
    if (rev !== undefined) {
      qs.set("v", String(rev));
    }
    return `${this.baseUrl}/v1/missions/${encodeURIComponent(missionId)}/workspace/raw?${qs.toString()}`;
  }

  workspaceFileDownloadUrl(missionId: string, path: string, rev?: string | number): string {
    const qs = new URLSearchParams({ path, download: "1" });
    if (rev !== undefined) {
      qs.set("v", String(rev));
    }
    return `${this.baseUrl}/v1/missions/${encodeURIComponent(missionId)}/workspace/raw?${qs.toString()}`;
  }

  workspacePdfInfo(missionId: string, path: string): Promise<WorkspacePdfInfo> {
    const qs = new URLSearchParams({ path });
    return this.request(
      "GET",
      `/v1/missions/${encodeURIComponent(missionId)}/workspace/pdf-info?${qs.toString()}`,
    );
  }

  workspacePdfPageUrl(
    missionId: string,
    path: string,
    page: number,
    dpi = 144,
    rev?: string | number,
  ): string {
    const qs = new URLSearchParams({
      path,
      page: String(page),
      dpi: String(dpi),
    });
    if (rev !== undefined) {
      qs.set("v", String(rev));
    }
    return `${this.baseUrl}/v1/missions/${encodeURIComponent(missionId)}/workspace/pdf-page?${qs.toString()}`;
  }

  hasBearerToken(): boolean {
    return this.bearerToken.length > 0;
  }

  async fetchWorkspaceRawBytes(
    missionId: string,
    path: string,
    opts?: { readonly download?: boolean; readonly signal?: AbortSignal },
  ): Promise<{ readonly bytes: Uint8Array; readonly contentType: string }> {
    const url = opts?.download
      ? this.workspaceFileDownloadUrl(missionId, path)
      : this.workspaceFileRawUrl(missionId, path);
    const headers: Record<string, string> = {};
    if (this.bearerToken.length > 0) {
      headers.Authorization = `Bearer ${this.bearerToken}`;
    }
    const init: RequestInit = {
      method: "GET",
      headers,
      credentials: this.baseUrl === "" ? "same-origin" : "include",
    };
    if (opts?.signal) {
      init.signal = opts.signal;
    }
    const res = await fetch(url, init);
    if (!res.ok) {
      let msg = `Failed fetching file (HTTP ${res.status})`;
      try {
        const parsed = (await res.json()) as { error?: { message?: string } };
        if (parsed?.error?.message) {
          msg = parsed.error.message;
        }
      } catch {
        msg = `Failed fetching file (HTTP ${res.status})`;
      }
      throw new CaptainApiError("E_INTERNAL", msg, "Verify file access and daemon connectivity.", res.status);
    }
    const buf = await res.arrayBuffer();
    return {
      bytes: new Uint8Array(buf),
      contentType: res.headers.get("content-type") ?? "application/octet-stream",
    };
  }

  async fetchWorkspacePdfPageBlob(
    missionId: string,
    path: string,
    page: number,
    dpi = 144,
    signal?: AbortSignal,
  ): Promise<Blob> {
    const url = this.workspacePdfPageUrl(missionId, path, page, dpi);
    const headers: Record<string, string> = {};
    if (this.bearerToken.length > 0) {
      headers.Authorization = `Bearer ${this.bearerToken}`;
    }
    const init: RequestInit = {
      method: "GET",
      headers,
      credentials: this.baseUrl === "" ? "same-origin" : "include",
    };
    if (signal) {
      init.signal = signal;
    }
    const res = await fetch(url, init);
    if (!res.ok) {
      throw new CaptainApiError(
        "E_INTERNAL",
        `Failed rendering PDF page ${page} (HTTP ${res.status})`,
        "Verify the PDF is valid or download it locally.",
        res.status,
      );
    }
    return res.blob();
  }

  async downloadWorkspaceFile(
    missionId: string,
    path: string,
    filename?: string,
  ): Promise<DownloadWorkspaceFileResult> {
    const rawBase = (filename ?? path.split("/").pop() ?? "download").trim();
    const finalName = rawBase.length > 0 ? rawBase : "download";
    const downloadUrl = this.workspaceFileDownloadUrl(missionId, path);
    const headers: Record<string, string> = {};
    if (this.bearerToken.length > 0) {
      headers.Authorization = `Bearer ${this.bearerToken}`;
    }
    const credentials: RequestCredentials = this.baseUrl === "" ? "same-origin" : "include";

    const tauriInvoke =
      typeof window !== "undefined"
        ? (
            window as Window & {
              readonly __TAURI_INTERNALS__?: {
                readonly invoke?: TauriInvokeFn;
              };
            }
          ).__TAURI_INTERNALS__?.invoke
        : undefined;

    if (typeof tauriInvoke === "function") {
      const res = await fetch(downloadUrl, {
        method: "GET",
        headers,
        credentials,
      });
      if (!res.ok) {
        let msg = `Failed downloading file (HTTP ${res.status})`;
        try {
          const parsed = (await res.json()) as { error?: { message?: string } };
          if (parsed?.error?.message) {
            msg = parsed.error.message;
          }
        } catch {
          msg = `Failed downloading file (HTTP ${res.status})`;
        }
        throw new CaptainApiError(
          "E_INTERNAL",
          msg,
          "Verify file access and daemon connectivity.",
          res.status,
        );
      }
      const { savedPath, bytes } = await streamResponseToTauriDownloads(
        res,
        finalName,
        tauriInvoke,
      );
      return {
        filename: finalName,
        savedPath,
        bytes,
      };
    }

    if (this.bearerToken.length === 0 && this.baseUrl === "") {
      // why: on same-origin browser sessions, let the browser stream multi-GB files straight to disk
      // via Content-Disposition: attachment after a lightweight HEAD check confirms file access
      const qs = new URLSearchParams({ path, download: "1" });
      const sameOriginUrl = `/v1/missions/${encodeURIComponent(missionId)}/workspace/raw?${qs.toString()}`;
      const headRes = await fetch(sameOriginUrl, {
        method: "HEAD",
        credentials: "same-origin",
      });
      if (!headRes.ok) {
        throw new CaptainApiError(
          "E_INTERNAL",
          `Failed downloading file (HTTP ${headRes.status})`,
          "Verify file access and daemon connectivity.",
          headRes.status,
        );
      }
      const rawLen = Number(headRes.headers.get("content-length") ?? "0");
      const bytes = Number.isFinite(rawLen) && rawLen >= 0 ? rawLen : 0;
      const link = document.createElement("a");
      link.href = sameOriginUrl;
      link.download = finalName;
      link.style.display = "none";
      document.body.appendChild(link);
      link.click();
      link.remove();
      return {
        filename: finalName,
        savedPath: null,
        bytes,
      };
    }

    const res = await fetch(downloadUrl, {
      method: "GET",
      headers,
      credentials,
    });
    if (!res.ok) {
      let msg = `Failed downloading file (HTTP ${res.status})`;
      try {
        const parsed = (await res.json()) as { error?: { message?: string } };
        if (parsed?.error?.message) {
          msg = parsed.error.message;
        }
      } catch {
        msg = `Failed downloading file (HTTP ${res.status})`;
      }
      throw new CaptainApiError(
        "E_INTERNAL",
        msg,
        "Verify file access and daemon connectivity.",
        res.status,
      );
    }
    const blob = await res.blob();
    const objectUrl = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = objectUrl;
    link.download = finalName;
    link.style.display = "none";
    document.body.appendChild(link);
    link.click();
    link.remove();
    window.setTimeout(() => URL.revokeObjectURL(objectUrl), 10_000);
    return {
      filename: finalName,
      savedPath: null,
      bytes: blob.size,
    };
  }

  workspaceFileAssetUrl(missionId: string, path: string, rev?: string | number): string {
    const encodedPath = path
      .replace(/^\/+/, "")
      .split("/")
      .map((seg) => encodeURIComponent(seg))
      .join("/");
    const qs = rev !== undefined ? `?v=${encodeURIComponent(String(rev))}` : "";
    return `${this.baseUrl}/v1/missions/${encodeURIComponent(missionId)}/workspace/asset/${encodedPath}${qs}`;
  }

  writeWorkspaceFile(missionId: string, path: string, content: string): Promise<SharedFile> {
    return this.request("PUT", `/v1/missions/${encodeURIComponent(missionId)}/workspace/file`, {
      path,
      content,
    });
  }

  listPins(filter?: {
    readonly scope?: PinScope;
    readonly project_id?: string;
    readonly mission_id?: string;
    readonly worker_id?: string;
    readonly tag?: string;
    readonly q?: string;
  }): Promise<ListPinsResponse> {
    const params = new URLSearchParams();
    if (filter?.scope) {
      params.set("scope", filter.scope);
    }
    if (filter?.project_id) {
      params.set("project_id", filter.project_id);
    }
    if (filter?.mission_id) {
      params.set("mission_id", filter.mission_id);
    }
    if (filter?.worker_id) {
      params.set("worker_id", filter.worker_id);
    }
    if (filter?.tag) {
      params.set("tag", filter.tag);
    }
    if (filter?.q && filter.q.trim().length > 0) {
      params.set("q", filter.q.trim());
    }
    const qs = params.toString();
    return this.request("GET", `/v1/pins${qs ? `?${qs}` : ""}`);
  }

  getPin(pinId: string): Promise<PinItem> {
    return this.request("GET", `/v1/pins/${encodeURIComponent(pinId)}`);
  }

  createPin(payload: CreatePinPayload): Promise<PinItem> {
    return this.request("POST", "/v1/pins", payload);
  }

  updatePin(pinId: string, payload: UpdatePinPayload): Promise<PinItem> {
    return this.request("PATCH", `/v1/pins/${encodeURIComponent(pinId)}`, payload);
  }

  deletePin(pinId: string): Promise<DeletePinResponse> {
    return this.request("DELETE", `/v1/pins/${encodeURIComponent(pinId)}`);
  }

  listSchedules(opts?: {
    readonly mission_id?: string;
    readonly status?: ScheduleStatus;
  }): Promise<{ readonly schedules: readonly ScheduledPrompt[] }> {
    const params = new URLSearchParams();
    if (opts?.mission_id) {
      params.set("mission_id", opts.mission_id);
    }
    if (opts?.status) {
      params.set("status", opts.status);
    }
    const qs = params.toString();
    return this.request("GET", `/v1/schedules${qs ? `?${qs}` : ""}`);
  }

  createSchedule(payload: {
    readonly mission_id: string;
    readonly worker_id?: string | null;
    readonly name: string;
    readonly prompt: string;
    readonly kind: ScheduleKind;
    readonly interval_secs?: number | null;
    readonly cron_expr?: string | null;
    readonly tz_offset_mins?: number;
    readonly tz_label?: string;
    readonly run_at?: number | null;
    readonly overlap_policy?: OverlapPolicy;
  }): Promise<ScheduleWithPreviewResponse> {
    return this.request("POST", "/v1/schedules", payload);
  }

  updateSchedule(
    scheduleId: string,
    payload: {
      readonly worker_id?: string | null;
      readonly name?: string;
      readonly prompt?: string;
      readonly kind?: ScheduleKind;
      readonly interval_secs?: number | null;
      readonly cron_expr?: string | null;
      readonly tz_offset_mins?: number;
      readonly tz_label?: string;
      readonly run_at?: number | null;
      readonly overlap_policy?: OverlapPolicy;
    },
  ): Promise<ScheduleWithPreviewResponse> {
    return this.request("PATCH", `/v1/schedules/${encodeURIComponent(scheduleId)}`, payload);
  }

  deleteSchedule(
    scheduleId: string,
  ): Promise<{ readonly deleted: boolean; readonly schedule: ScheduledPrompt }> {
    return this.request("DELETE", `/v1/schedules/${encodeURIComponent(scheduleId)}`);
  }

  pauseSchedule(scheduleId: string): Promise<ScheduleWithPreviewResponse> {
    return this.request("POST", `/v1/schedules/${encodeURIComponent(scheduleId)}/pause`);
  }

  resumeSchedule(scheduleId: string): Promise<ScheduleWithPreviewResponse> {
    return this.request("POST", `/v1/schedules/${encodeURIComponent(scheduleId)}/resume`);
  }

  runNowSchedule(scheduleId: string): Promise<RunNowScheduleResponse> {
    return this.request("POST", `/v1/schedules/${encodeURIComponent(scheduleId)}/run-now`);
  }

  listScheduleRuns(
    scheduleId: string,
    limit = 30,
  ): Promise<{ readonly runs: readonly ScheduleRun[] }> {
    return this.request(
      "GET",
      `/v1/schedules/${encodeURIComponent(scheduleId)}/runs?limit=${encodeURIComponent(String(limit))}`,
    );
  }

  previewSchedule(payload: {
    readonly kind: ScheduleKind;
    readonly interval_secs?: number | null;
    readonly cron_expr?: string | null;
    readonly tz_offset_mins?: number;
    readonly tz_label?: string;
    readonly run_at?: number | null;
    readonly count?: number;
  }): Promise<PreviewScheduleResponse> {
    return this.request("POST", "/v1/schedules/preview", payload);
  }

  listSkills(opts?: {
    readonly projectId?: string;
    readonly missionId?: string;
    readonly workerId?: string;
    readonly q?: string;
  }): Promise<ListSkillsResponse> {
    const params = new URLSearchParams();
    if (opts?.projectId) {
      params.set("project_id", opts.projectId);
    }
    if (opts?.missionId) {
      params.set("mission_id", opts.missionId);
    }
    if (opts?.workerId) {
      params.set("worker_id", opts.workerId);
    }
    if (opts?.q && opts.q.trim().length > 0) {
      params.set("q", opts.q.trim());
    }
    const qs = params.toString();
    return this.request("GET", `/v1/skills${qs ? `?${qs}` : ""}`);
  }

  discoverSkills(): Promise<DiscoverSkillsResponse> {
    return this.request("GET", "/v1/skills/discover");
  }

  createSkill(payload: {
    readonly slug?: string;
    readonly name?: string;
    readonly description?: string;
    readonly skill_md?: string;
    readonly default_global?: boolean;
  }): Promise<SkillSummary> {
    const cleanSlug =
      payload.slug && payload.slug.trim().length > 0 ? payload.slug.trim() : null;
    return this.request("POST", "/v1/skills", {
      slug: cleanSlug,
      name: payload.name ?? null,
      description: payload.description ?? null,
      skill_md: payload.skill_md ?? null,
      default_global: payload.default_global ?? false,
      files: [],
    });
  }

  importSkill(payload: {
    readonly path: string;
    readonly slug?: string;
    readonly default_global?: boolean;
  }): Promise<SkillSummary> {
    return this.request("POST", "/v1/skills/import", {
      path: payload.path,
      slug: payload.slug && payload.slug.trim().length > 0 ? payload.slug.trim() : null,
      default_global: payload.default_global ?? false,
    });
  }

  getSkill(idOrSlug: string): Promise<SkillDetailResponse> {
    return this.request("GET", `/v1/skills/${encodeURIComponent(idOrSlug)}`);
  }

  updateSkill(
    idOrSlug: string,
    payload: {
      readonly name?: string;
      readonly description?: string;
      readonly default_global?: boolean;
    },
  ): Promise<SkillSummary> {
    return this.request("PATCH", `/v1/skills/${encodeURIComponent(idOrSlug)}`, payload);
  }

  deleteSkill(idOrSlug: string): Promise<DeleteSkillResponse> {
    return this.request("DELETE", `/v1/skills/${encodeURIComponent(idOrSlug)}`);
  }

  listSkillFiles(idOrSlug: string): Promise<ListSkillFilesResponse> {
    return this.request("GET", `/v1/skills/${encodeURIComponent(idOrSlug)}/files`);
  }

  private encodeSkillFilePath(relPath: string): string {
    return relPath
      .replace(/^\/+/, "")
      .split("/")
      .map((seg) => encodeURIComponent(seg))
      .join("/");
  }

  readSkillFile(idOrSlug: string, relPath: string): Promise<SkillFileContent> {
    return this.request(
      "GET",
      `/v1/skills/${encodeURIComponent(idOrSlug)}/files/${this.encodeSkillFilePath(relPath)}`,
    );
  }

  writeSkillFile(
    idOrSlug: string,
    relPath: string,
    payload: { readonly content: string; readonly executable?: boolean },
  ): Promise<SkillFileContent> {
    return this.request(
      "PUT",
      `/v1/skills/${encodeURIComponent(idOrSlug)}/files/${this.encodeSkillFilePath(relPath)}`,
      payload,
    );
  }

  deleteSkillFile(idOrSlug: string, relPath: string): Promise<DeleteSkillFileResponse> {
    return this.request(
      "DELETE",
      `/v1/skills/${encodeURIComponent(idOrSlug)}/files/${this.encodeSkillFilePath(relPath)}`,
    );
  }

  attachSkill(
    idOrSlug: string,
    scope: SkillAttachmentScope,
    targetId?: string | null,
  ): Promise<SkillAttachmentResponse> {
    return this.request("POST", `/v1/skills/${encodeURIComponent(idOrSlug)}/attach`, {
      scope,
      target_id: targetId ?? null,
    });
  }

  detachSkill(
    idOrSlug: string,
    scope: SkillAttachmentScope,
    targetId?: string | null,
  ): Promise<SkillAttachmentResponse> {
    return this.request("DELETE", `/v1/skills/${encodeURIComponent(idOrSlug)}/attach`, {
      scope,
      target_id: targetId ?? null,
    });
  }

  listSkillProposals(status?: SkillProposalStatus): Promise<ListSkillProposalsResponse> {
    const qs = status ? `?status=${encodeURIComponent(status)}` : "";
    return this.request("GET", `/v1/skills/proposals${qs}`);
  }

  createSkillProposal(payload: CreateSkillProposalPayload): Promise<SkillProposalSummary> {
    return this.request("POST", "/v1/skills/proposals", payload);
  }

  /** Applies a pending proposal. `force` replaces a skill that changed after the proposal was written; without it the daemon answers 409. */
  approveSkillProposal(
    id: string,
    note?: string,
    options?: { readonly force?: boolean },
  ): Promise<ApproveSkillProposalResponse> {
    const payload: ApproveSkillProposalPayload = {
      ...(note && note.trim().length > 0 ? { note: note.trim() } : {}),
      ...(options?.force === true ? { force: true } : {}),
    };
    return this.request(
      "POST",
      `/v1/skills/proposals/${encodeURIComponent(id)}/approve`,
      payload,
    );
  }

  rejectSkillProposal(id: string, note?: string): Promise<SkillProposalSummary> {
    return this.request(
      "POST",
      `/v1/skills/proposals/${encodeURIComponent(id)}/reject`,
      note && note.trim().length > 0 ? { note: note.trim() } : {},
    );
  }

  listSandboxKinds(): Promise<ListSandboxKindsResponse> {
    return this.request("GET", "/v1/sandboxes/kinds");
  }

  listSandboxProfiles(): Promise<ListSandboxProfilesResponse> {
    return this.request("GET", "/v1/sandboxes/profiles");
  }

  // why: a profile that is verified first waits on its provider for up to 45 seconds before the daemon answers
  createSandboxProfile(payload: CreateSandboxProfileRequest): Promise<SandboxProfile> {
    return this.request(
      "POST",
      "/v1/sandboxes/profiles",
      payload,
      payload.verify_on_create ? SANDBOX_PROBE_TIMEOUT_MS : undefined,
    );
  }

  /** What the Helmroom host already has for each kind of sandbox. No value of a variable is returned. */
  detectSandboxProviders(): Promise<SandboxDetectResponse> {
    return this.request("GET", "/v1/sandboxes/detect");
  }

  /** Checks settings against their provider without saving anything. `cancel` drops the check when its answer is no longer wanted. */
  probeSandboxPreview(
    payload: ProbeSandboxPreviewRequest,
    cancel?: AbortSignal,
  ): Promise<SandboxProbePreviewResponse> {
    return this.request(
      "POST",
      "/v1/sandboxes/profiles/probe-preview",
      payload,
      SANDBOX_PROBE_TIMEOUT_MS,
      cancel,
    );
  }

  getSandboxProfile(profileId: string): Promise<SandboxProfile> {
    return this.request("GET", `/v1/sandboxes/profiles/${encodeURIComponent(profileId)}`);
  }

  updateSandboxProfile(
    profileId: string,
    payload: UpdateSandboxProfileRequest,
  ): Promise<SandboxProfile> {
    return this.request(
      "PATCH",
      `/v1/sandboxes/profiles/${encodeURIComponent(profileId)}`,
      payload,
    );
  }

  deleteSandboxProfile(profileId: string): Promise<DeleteSandboxProfileResponse> {
    return this.request("DELETE", `/v1/sandboxes/profiles/${encodeURIComponent(profileId)}`);
  }

  // why: a probe waits on the provider for up to 45 seconds before it answers with ok false
  probeSandboxProfile(profileId: string): Promise<SandboxProbeResponse> {
    return this.request(
      "POST",
      `/v1/sandboxes/profiles/${encodeURIComponent(profileId)}/probe`,
      undefined,
      SANDBOX_PROBE_TIMEOUT_MS,
    );
  }

  listSandboxInstances(filter?: {
    readonly mission_id?: string;
    readonly worker_id?: string;
  }): Promise<ListSandboxInstancesResponse> {
    const params = new URLSearchParams();
    if (filter?.mission_id) {
      params.set("mission_id", filter.mission_id);
    }
    if (filter?.worker_id) {
      params.set("worker_id", filter.worker_id);
    }
    const qs = params.toString();
    return this.request("GET", `/v1/sandboxes/instances${qs ? `?${qs}` : ""}`);
  }

  getSandboxInstance(instanceId: string): Promise<SandboxInstance> {
    return this.request("GET", `/v1/sandboxes/instances/${encodeURIComponent(instanceId)}`);
  }

  pauseSandboxInstance(instanceId: string): Promise<SandboxInstance> {
    return this.request(
      "POST",
      `/v1/sandboxes/instances/${encodeURIComponent(instanceId)}/pause`,
      undefined,
      SANDBOX_ACTION_TIMEOUT_MS,
    );
  }

  // why: a resume, fork or restore answers only once the VM runs, which the daemon waits on for up to 240 seconds
  resumeSandboxInstance(instanceId: string): Promise<SandboxInstance> {
    return this.request(
      "POST",
      `/v1/sandboxes/instances/${encodeURIComponent(instanceId)}/resume`,
      undefined,
      SANDBOX_BOOT_TIMEOUT_MS,
    );
  }

  forkSandboxInstance(instanceId: string, name?: string | null): Promise<SandboxInstance> {
    return this.request(
      "POST",
      `/v1/sandboxes/instances/${encodeURIComponent(instanceId)}/fork`,
      { name: name && name.trim().length > 0 ? name.trim() : null },
      SANDBOX_BOOT_TIMEOUT_MS,
    );
  }

  snapshotSandboxInstance(
    instanceId: string,
    name?: string | null,
  ): Promise<SandboxSnapshotResponse> {
    return this.request(
      "POST",
      `/v1/sandboxes/instances/${encodeURIComponent(instanceId)}/snapshot`,
      { name: name && name.trim().length > 0 ? name.trim() : null },
      SANDBOX_ACTION_TIMEOUT_MS,
    );
  }

  restoreSandboxInstance(instanceId: string, snapshotId: string): Promise<SandboxInstance> {
    return this.request(
      "POST",
      `/v1/sandboxes/instances/${encodeURIComponent(instanceId)}/restore`,
      { snapshot_id: snapshotId.trim() },
      SANDBOX_BOOT_TIMEOUT_MS,
    );
  }

  exposeSandboxPort(
    instanceId: string,
    port: number,
    isPublic = false,
  ): Promise<SandboxExposedPortResponse> {
    return this.request(
      "POST",
      `/v1/sandboxes/instances/${encodeURIComponent(instanceId)}/expose-port`,
      { port, public: isPublic },
      SANDBOX_ACTION_TIMEOUT_MS,
    );
  }

  destroySandboxInstance(instanceId: string): Promise<DestroySandboxResponse> {
    return this.request(
      "POST",
      `/v1/sandboxes/instances/${encodeURIComponent(instanceId)}/destroy`,
      undefined,
      SANDBOX_ACTION_TIMEOUT_MS,
    );
  }

  updateSandboxPolicy(missionId: string, policy: MissionSandboxPolicy): Promise<Mission> {
    return this.request("PATCH", `/v1/missions/${encodeURIComponent(missionId)}/sandbox-policy`, policy);
  }

  updateWorkerSandbox(workerId: string, sandboxProfileId: string | null): Promise<Worker> {
    return this.request("PATCH", `/v1/workers/${encodeURIComponent(workerId)}/sandbox`, {
      sandbox_profile_id: sandboxProfileId,
    });
  }

  getMissionProgress(missionId: string): Promise<MissionProgressResponse> {
    return this.request(
      "GET",
      `/v1/missions/${encodeURIComponent(missionId)}/progress`,
    );
  }

  pauseMissionProgress(missionId: string, paused: boolean): Promise<MissionProgress> {
    return this.request(
      "POST",
      `/v1/missions/${encodeURIComponent(missionId)}/progress/pause`,
      { paused },
    );
  }

  updateMissionRoleProfiles(
    missionId: string,
    roleProfiles: readonly RoleProfileOverride[],
  ): Promise<MissionProgress> {
    return this.request(
      "PATCH",
      `/v1/missions/${encodeURIComponent(missionId)}/progress/role-profiles`,
      { role_profiles: roleProfiles },
    );
  }

  getMissionRoleRouting(missionId: string): Promise<MissionRoleRoutingResponse> {
    return this.request(
      "GET",
      `/v1/missions/${encodeURIComponent(missionId)}/role-routing`,
    );
  }

  putMissionRoleRouting(
    missionId: string,
    config: RoleRoutingConfig,
  ): Promise<MissionRoleRoutingResponse> {
    return this.request(
      "PUT",
      `/v1/missions/${encodeURIComponent(missionId)}/role-routing`,
      config,
    );
  }

  /** Drops a Captain's own roles, and answers the global ones it follows from then on. */
  deleteMissionRoleRouting(missionId: string): Promise<MissionRoleRoutingResponse> {
    return this.request(
      "DELETE",
      `/v1/missions/${encodeURIComponent(missionId)}/role-routing`,
    );
  }

  getDefaultRoleRouting(): Promise<DefaultRoleRoutingResponse> {
    return this.request("GET", "/v1/settings/role-routing");
  }

  putDefaultRoleRouting(config: RoleRoutingConfig): Promise<DefaultRoleRoutingResponse> {
    return this.request("PUT", "/v1/settings/role-routing", config);
  }

  enableMissionHillclimb(missionId: string): Promise<Mission> {
    return this.request(
      "POST",
      `/v1/missions/${encodeURIComponent(missionId)}/hillclimb`,
      { enabled: true },
    );
  }

  clearMissionProgress(missionId: string): Promise<{ readonly cleared: boolean }> {
    return this.request(
      "DELETE",
      `/v1/missions/${encodeURIComponent(missionId)}/progress`,
    );
  }

  listChatCards(
    missionId: string,
    filter?: { readonly worker_id?: string; readonly status?: string },
  ): Promise<{ readonly cards: readonly ChatCard[] }> {
    const params = new URLSearchParams();
    if (filter?.worker_id) {
      params.set("worker_id", filter.worker_id);
    }
    if (filter?.status) {
      params.set("status", filter.status);
    }
    const qs = params.toString();
    return this.request(
      "GET",
      `/v1/missions/${encodeURIComponent(missionId)}/cards${qs ? `?${qs}` : ""}`,
    );
  }

  respondChatCard(
    missionId: string,
    cardId: string,
    payload: RespondChatCardRequest,
  ): Promise<RespondChatCardResponse> {
    return this.request(
      "POST",
      `/v1/missions/${encodeURIComponent(missionId)}/cards/${encodeURIComponent(cardId)}/respond`,
      payload,
    );
  }

  /**
   * Where the live events come from. `batchMs` asks for events that happen that close together to come
   * as one, and `focusMission` says whose agents are watched word by word. A daemon that knows neither
   * ignores both.
   */
  eventsUrl(opts?: { readonly batchMs?: number; readonly focusMission?: string | null }): string {
    const params = new URLSearchParams();
    if (opts?.batchMs) {
      params.set("batch_ms", String(opts.batchMs));
    }
    if (opts?.focusMission) {
      params.set("focus_mission", opts.focusMission);
    }
    const qs = params.toString();
    return `${this.baseUrl}/v1/events${qs ? `?${qs}` : ""}`;
  }

  /** Tells an open event stream which Captain is on screen now, or that none is. */
  async focusEvents(streamId: string, missionId: string | null): Promise<void> {
    await this.request("POST", "/v1/events/focus", { stream_id: streamId, mission_id: missionId });
  }
}
