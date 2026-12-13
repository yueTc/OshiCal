/**
 * 网页端 HTTP 客户端。
 *
 * 依据 `docs/24-web-implementation-contract.md` §4 的请求/响应形状表：
 * - 统一信封：成功 `{ok:true,data}`，失败 `{ok:false,error:{code,message}}`；
 * - 所有请求 `credentials:"include"`（会话依赖 `__Host-oshical_sid` cookie）；
 * - 每个不安全方法自动带 `X-CSRF-Token`；所有请求带 `X-Device-Id` 与 `X-Request-Id`；
 * - 写请求自动注入 `mutationId`（后端以此做幂等），DELETE 走 `X-Mutation-Id` 头；
 * - 401 且错误码属于会话类 → 交给会话层清空并跳 `#/login`。
 */

import { buildQuery, type QueryValue } from "./router";
import type {
  AiCredentialView,
  AnnouncementView,
  ActivityItem,
  ApplicationStatus,
  ApplicationView,
  AuditCheckpointView,
  AuditEventView,
  AuditVerificationResult,
  BilibiliQrPollView,
  BilibiliQrSessionView,
  BilibiliStatusView,
  CatalogEntryView,
  CatalogStatus,
  CodeSentResult,
  FeedbackCategory,
  FeedbackReplyView,
  FeedbackStatus,
  FeedbackTicketView,
  JsonValue,
  ManagedStreamerView,
  ManagerView,
  NotificationView,
  Page,
  PublicAuthConfig,
  Schedule,
  SetupStatus,
  SubscriptionView,
  SyncMutationInput,
  UserRole,
  UserStatus,
  WebBootstrap,
  WebChangesPage,
  WebDeviceView,
  WebSessionView,
  WebUserView,
} from "./types";

const API_BASE = "/api/web/v1";
const DEVICE_ID_KEY = "oshical.web.deviceId";
/** 与 `server/src/web/session.rs::is_valid_device_id` 一致：8–64 位安全字符。 */
const DEVICE_ID_PATTERN = /^[A-Za-z0-9._:-]{8,64}$/;

// ---------------------------------------------------------------------------
// 错误
// ---------------------------------------------------------------------------

/** 后端业务错误；`status` 为 HTTP 状态码，网失败时为 0。 */
export class ApiError extends Error {
  readonly code: string;
  readonly status: number;

  constructor(code: string, message: string, status: number) {
    super(message);
    this.name = "ApiError";
    this.code = code;
    this.status = status;
  }
}

/** 类型守卫：把 `unknown` 收窄成 `ApiError`。 */
export function isApiError(error: unknown): error is ApiError {
  return error instanceof ApiError;
}

/** 把任意抛出物转成可展示文案。 */
export function errorMessage(error: unknown): string {
  if (isApiError(error)) return error.message;
  if (error instanceof Error) return error.message;
  return "发生未知错误";
}

/** 常见业务错误码 → 面向前台的中文提示（后端 message 缺失或过于技术化时使用）。 */
const FRIENDLY_MESSAGES: Record<string, string> = {
  AUTH_INVALID_CREDENTIALS: "邮箱或口令不正确",
  AUTH_SESSION_EXPIRED: "会话已过期，请重新登录",
  AUTH_SESSION_REQUIRED: "请先登录",
  AUTH_CODE_INVALID: "验证码不正确",
  AUTH_CODE_EXPIRED: "验证码已过期，请重新获取",
  AUTH_RATE_LIMITED: "操作过于频繁，请稍后再试",
  CAPTCHA_INVALID: "人机验证未通过，请重试",
  CAPTCHA_UNAVAILABLE: "人机验证服务暂不可用，请稍后重试",
  EMAIL_TAKEN: "该邮箱已被注册",
  EMAIL_UNAVAILABLE: "邮件服务未配置，暂时无法发送验证码",
  PASSWORD_TOO_WEAK: "口令强度不足，请使用更长的口令",
  DISPLAY_NAME_INVALID: "昵称不合法，请更换",
  PERMISSION_DENIED: "没有权限执行该操作",
  STREAMER_NOT_AVAILABLE: "该主播当前不可订阅",
  STREAMER_APPLICATION_DUPLICATE: "已有进行中的申请，请勿重复提交",
  STREAMER_APPLICATION_INVALID_STATE: "当前申请状态不允许该操作",
  STREAMER_ALREADY_CATALOGED: "该主播已在目录中",
  AI_CREDENTIAL_NOT_CONFIGURED: "尚未配置 AI 凭据",
  AI_CREDENTIAL_TEST_FAILED: "AI 凭据测试失败",
  FEEDBACK_RATE_LIMITED: "反馈提交过于频繁，请稍后再试",
  SETUP_CLOSED: "初始化已完成，无需再次执行",
  MUTATION_CONFLICT: "数据已在别处变，请刷新后重试",
  REVISION_CONFLICT: "数据版本冲突，请刷新后重试",
  DEVICE_NOT_FOUND: "设备不存在或已撤销",
  USER_NOT_FOUND: "用户不存在",
  LAST_ADMIN_PROTECTED: "至少需要保留一名管理员",
  SELF_PROTECTED: "不能对自己执行该操作",
  CSRF_INVALID: "安全校验失败，请刷新页面后重试",
  ORIGIN_INVALID: "请求来源校验失败，请刷新页面后重试",
  TICKET_NOT_FOUND: "工单不存在",
  ANNOUNCEMENT_NOT_FOUND: "公告不存在",
  AI_CREDENTIAL_NOT_FOUND: "AI 凭据不存在",
  NETWORK_ERROR: "网络连接失败，请检查网络后重试",
  INVALID_STATE: "当前状态不允许该操作",
  VALIDATION_FAILED: "输入内容不合法",
  NOT_CONFIGURED: "服务端尚未配置该功能",
};

/** 业务错误 → 友好文案；未知错误码回退到后端 message。 */
export function friendlyError(error: unknown): string {
  if (isApiError(error)) {
    return FRIENDLY_MESSAGES[error.code] ?? error.message;
  }
  return errorMessage(error);
}

// ---------------------------------------------------------------------------
// 会话桥接（避免 api ↔ session 循环依赖）
// ---------------------------------------------------------------------------

interface AuthBridge {
  /** 当前会话的 CSRF 令牌；未登录返回 `null`。 */
  getCsrfToken(): string | null;
  /** 会话失效：清空本地会话并跳转登录页。 */
  onSessionExpired(): void;
}

let authBridge: AuthBridge | null = null;

/**
 * 服务端在响应头 `X-CSRF-Token` 里轮换下发的令牌。
 *
 * `GET /auth/me` 每次读取都会轮换 CSRF（明文不落库，只能靠响应头带回来），
 * 因此页面刷新后必须靠它补齐；否则后续所有写请求都会 403 CSRF_INVALID。
 */
let rotatedCsrfToken: string | null = null;

/** 当前应携带的 CSRF 令牌：会话态优先，其次响应头轮换值。 */
export function currentCsrfToken(): string | null {
  return authBridge?.getCsrfToken() || rotatedCsrfToken;
}

/** 清空响应头轮换值（登出、会话失效时调用）。 */
export function clearRotatedCsrfToken(): void {
  rotatedCsrfToken = null;
}

/**
 * 主动找后端要一个新 CSRF 令牌。
 *
 * 多标签页、或另一处视图刚调过 `/auth/me` 时，本页手里的令牌会失效；
 * 此时写请求拿到 403 `CSRF_INVALID`，重取一次再重试即可，不该让用户看到错误。
 */
async function refreshCsrfToken(): Promise<boolean> {
  try {
    const response = await fetch(`${API_BASE}/auth/me`, {
      method: "GET",
      credentials: "include",
      cache: "no-store",
    });
    const token = response.headers.get("x-csrf-token");
    if (token) {
      rotatedCsrfToken = token;
      return true;
    }
  } catch {
    // 网络失败按「拿不到新令牌」处理，交给原有错误分支
  }
  return false;
}

/** 由 `SessionProvider` 在挂载时注入。 */
export function configureApiAuth(bridge: AuthBridge): void {
  authBridge = bridge;
}

// ---------------------------------------------------------------------------
// 设备 ID
// ---------------------------------------------------------------------------

let memoryDeviceId: string | null = null;

function createDeviceId(): string {
  const uuid = crypto.randomUUID();
  // randomUUID 带连字符，仍满足服务端字符集；截断到 36 位并保证 ≥8 位
  return uuid;
}

/** 读取（必要时生成）本设备的稳定 ID，持久化在 localStorage。 */
export function getDeviceId(): string {
  if (memoryDeviceId) return memoryDeviceId;
  try {
    const stored = window.localStorage.getItem(DEVICE_ID_KEY);
    if (stored && DEVICE_ID_PATTERN.test(stored)) {
      memoryDeviceId = stored;
      return stored;
    }
  } catch {
    // 隐私模式下 localStorage 不可用，退化为内存态
  }
  const generated = createDeviceId();
  memoryDeviceId = DEVICE_ID_PATTERN.test(generated) ? generated : "web-fallback-device";
  try {
    window.localStorage.setItem(DEVICE_ID_KEY, memoryDeviceId);
  } catch {
    // 忽略写入失败
  }
  return memoryDeviceId;
}

/** 仅测试/调试用：强制更换设备 ID。 */
export function resetDeviceId(): void {
  memoryDeviceId = null;
  try {
    window.localStorage.removeItem(DEVICE_ID_KEY);
  } catch {
    // 忽略
  }
}

// ---------------------------------------------------------------------------
// 请求核心
// ---------------------------------------------------------------------------

type Method = "GET" | "POST" | "PATCH" | "PUT" | "DELETE";

export interface RequestOptions {
  /** 附加查询参数，空值自动跳过。 */
  query?: Record<string, QueryValue>;
  /** 覆盖自动生成的 mutationId；传 `false` 表示不注入。 */
  mutationId?: string | false;
  /** 中止信号（用于页面卸载）。 */
  signal?: AbortSignal;
  /** 为 true 时 401 不触发全局跳转（会话探测、登录接口使用）。 */
  skipAuthRedirect?: boolean;
  /** 内部标记：CSRF 失效后已经重试过一次，避免无限递归。 */
  csrfRetried?: boolean;
}

/** 生成幂等键。 */
export function newMutationId(): string {
  return crypto.randomUUID();
}

function isUnsafeMethod(method: Method): boolean {
  return method !== "GET";
}

function withMutationId<TBody>(body: TBody, mutationId: string): TBody {
  if (body && typeof body === "object" && !Array.isArray(body)) {
    return { ...(body as Record<string, unknown>), mutationId } as TBody;
  }
  return body;
}

interface ErrorEnvelope {
  ok: false;
  error: { code?: unknown; message?: unknown };
}

function isErrorEnvelope(value: unknown): value is ErrorEnvelope {
  if (!value || typeof value !== "object") return false;
  const record = value as Record<string, unknown>;
  return record.ok === false && typeof record.error === "object" && record.error !== null;
}

interface SuccessEnvelope {
  ok: true;
  data: unknown;
}

function isSuccessEnvelope(value: unknown): value is SuccessEnvelope {
  if (!value || typeof value !== "object") return false;
  return (value as Record<string, unknown>).ok === true;
}

const SESSION_ERROR_CODES = new Set([
  "AUTH_SESSION_EXPIRED",
  "AUTH_SESSION_REQUIRED",
  "CSRF_INVALID",
  "ORIGIN_INVALID",
]);

/** 统一请求入口。 */
export async function request<T>(
  method: Method,
  path: string,
  body?: unknown,
  options: RequestOptions = {},
): Promise<T> {
  const query = options.query ? buildQuery(options.query) : "";
  const url = `${API_BASE}${path}${query}`;

  const headers = new Headers();
  headers.set("X-Request-Id", newMutationId());
  headers.set("X-Device-Id", getDeviceId());
  headers.set("Accept", "application/json");

  let payload: string | undefined;
  const mutationId =
    options.mutationId === false ? null : (options.mutationId ?? (isUnsafeMethod(method) ? newMutationId() : null));

  if (body !== undefined) {
    const prepared = mutationId === null ? body : withMutationId(body, mutationId);
    payload = JSON.stringify(prepared);
    headers.set("Content-Type", "application/json");
  }

  if (method === "DELETE" && mutationId) {
    headers.set("X-Mutation-Id", mutationId);
  }

  if (isUnsafeMethod(method)) {
    const csrf = currentCsrfToken();
    if (csrf) headers.set("X-CSRF-Token", csrf);
  }

  let response: Response;
  try {
    const init: RequestInit = {
      method,
      headers,
      credentials: "include",
      cache: "no-store",
    };
    if (payload !== undefined) init.body = payload;
    if (options.signal) init.signal = options.signal;
    response = await fetch(url, init);
  } catch (error) {
    if (error instanceof DOMException && error.name === "AbortError") {
      throw new ApiError("ABORTED", "请求已取消", 0);
    }
    throw new ApiError("NETWORK_ERROR", "网络连接失败，请检查网络后重试", 0);
  }

  const rotated = response.headers.get("x-csrf-token");
  if (rotated) rotatedCsrfToken = rotated;

  const text = await response.text();
  let parsed: unknown = null;
  if (text) {
    try {
      parsed = JSON.parse(text) as unknown;
    } catch {
      parsed = null;
    }
  }

  if (!response.ok || isErrorEnvelope(parsed)) {
    const code = isErrorEnvelope(parsed) && typeof parsed.error.code === "string"
      ? parsed.error.code
      : `HTTP_${response.status}`;
    const message = isErrorEnvelope(parsed) && typeof parsed.error.message === "string"
      ? parsed.error.message
      : response.status === 0
        ? "网络连接失败"
        : `请求失败（HTTP ${response.status}）`;

    if (response.status === 401 && !options.skipAuthRedirect) {
      if (SESSION_ERROR_CODES.has(code) || code.startsWith("AUTH_SESSION")) {
        authBridge?.onSessionExpired();
      }
    }

    // CSRF 令牌可能被另一处视图轮换掉：重取一次再重试，失败才向用户报错。
    if (code === "CSRF_INVALID" && isUnsafeMethod(method) && !options.csrfRetried) {
      const refreshed = await refreshCsrfToken();
      if (refreshed) {
        return request<T>(method, path, body, { ...options, csrfRetried: true });
      }
    }

    throw new ApiError(code, message, response.status);
  }

  if (isSuccessEnvelope(parsed)) {
    return parsed.data as T;
  }

  // 兜底：某些端点可能直接返回裸对象（例如 WS 握手前的探测），按原样收窄
  return parsed as T;
}

/** 列表接口兼容：既接受裸数组，也接受 `{items,total,limit,offset}` 分页壳。 */
export function unwrapItems<T>(data: Page<T> | T[] | null | undefined): T[] {
  if (!data) return [];
  if (Array.isArray(data)) return data;
  return data.items ?? [];
}

/** 分页接口兼容：裸数组按 `total=length` 补齐。 */
export function unwrapPage<T>(data: Page<T> | T[] | null | undefined): Page<T> {
  if (!data) return { items: [], total: 0, limit: 0, offset: 0 };
  if (Array.isArray(data)) {
    return { items: data, total: data.length, limit: data.length, offset: 0 };
  }
  return {
    items: data.items ?? [],
    total: data.total ?? 0,
    limit: data.limit ?? 0,
    offset: data.offset ?? 0,
  };
}

// ---------------------------------------------------------------------------
// 请求体类型
// ---------------------------------------------------------------------------

export interface RegisterCodeBody {
  email: string;
  captchaToken?: string;
}

export interface RegisterCompleteBody {
  email: string;
  code: string;
  password: string;
  displayName: string;
  captchaToken?: string;
}

export interface LoginBody {
  email: string;
  password: string;
  captchaToken?: string;
}

export interface PasswordResetRequestBody {
  email: string;
  captchaToken?: string;
}

export interface PasswordResetBody {
  email: string;
  code: string;
  password: string;
}

export interface SetupAdminBody {
  /** 服务端环境变量里配置的初始化令牌。 */
  token: string;
  email: string;
  password: string;
  displayName: string;
}

export interface ProfileUpdateBody {
  displayName: string;
}

export interface PasswordChangeBody {
  currentPassword: string;
  newPassword: string;
}

export interface SubscriptionCreateBody {
  streamerId: number;
}

export interface SubscriptionPatchBody {
  scheduleEnabled?: boolean;
  liveNotifyEnabled?: boolean;
  liveStatsEnabled?: boolean;
  sortOrder?: number;
  revision?: number;
}

export interface ScheduleCreateBody {
  streamerId: number;
  title: string;
  startAt: string;
  sourceKind: string;
  endAt?: string | null;
  participants?: string[];
  roomUrl?: string | null;
  confidence?: number;
}

export interface SchedulePatchBody {
  title?: string;
  startAt?: string;
  endAt?: string | null;
  roomUrl?: string | null;
}

export interface ApplicationCreateBody {
  requestedMid: string;
  requestedName: string;
  reason: string;
  requestedAvatarUrl?: string | null;
  sourceUrl?: string | null;
}

export interface ApplicationSupplementBody {
  /** 补充说明，写入申请的审核留言。 */
  reason: string;
  sourceUrl?: string | null;
}

export interface FeedbackCreateBody {
  category: FeedbackCategory;
  subject: string;
  body: string;
}

export interface FeedbackReplyBody {
  body: string;
}

export interface CatalogUpsertBody {
  /** 已有主播的内部 ID（可选，与 `mid` 二选一）。 */
  streamerId?: number;
  /** B 站 UID：库里还没有该主播时由服务端先建 `streamers` 行再落目录。 */
  mid?: string;
  name?: string;
  avatarUrl?: string;
  roomId?: string;
  status: CatalogStatus;
  sortOrder?: number;
}

export interface CatalogPatchBody {
  status?: CatalogStatus;
  sortOrder?: number;
}

export interface AiCredentialBody {
  name: string;
  provider: string;
  baseUrl: string;
  model: string;
  apiKey: string;
  enabled?: boolean;
  isDefault?: boolean;
}

export interface AiCredentialPatchBody {
  name?: string;
  provider?: string;
  baseUrl?: string;
  model?: string;
  apiKey?: string;
  enabled?: boolean;
  isDefault?: boolean;
}

export interface AnnouncementCreateBody {
  title: string;
  body: string;
  pinned?: boolean;
}

export interface AnnouncementPatchBody {
  title?: string;
  body?: string;
  pinned?: boolean;
}

export interface ReviewBody {
  /** 审核留言（驳回/要求补充资料时必填）。 */
  message: string;
}

export interface ApproveBody {
  /** 已有主播的内部 ID（可选，与 `mid` 二选一）。 */
  streamerId?: number;
  /**
   * 通过后落到目录里的主播 B 站 UID（通常就是申请里的 MID）。
   * 库里没有这个主播时服务端会先建行，所以审核通过不需要管理员先手工加主播。
   */
  mid?: string;
  message?: string;
}

export interface FeedbackStatusBody {
  status: FeedbackStatus;
}

/** `POST /sync/mutations` 的逐条结果；单条失败不影响其它条。 */
export interface SyncMutationOutcome {
  mutationId: string;
  status: "applied" | "skipped" | "failed" | "conflict";
  result?: JsonValue;
  error?: { code: string; message: string };
}

export type SyncMutationsResponse = SyncMutationOutcome[];

// ---------------------------------------------------------------------------
// 公共端点（无会话）
// ---------------------------------------------------------------------------

/** GET /auth-config */
export function getAuthConfig(options: RequestOptions = {}): Promise<PublicAuthConfig> {
  return request<PublicAuthConfig>("GET", "/auth-config", undefined, { ...options, skipAuthRedirect: true });
}

/** POST /register/request-code */
export function requestRegisterCode(
  body: RegisterCodeBody,
  options: RequestOptions = {},
): Promise<CodeSentResult> {
  return request<CodeSentResult>("POST", "/register/request-code", body, options);
}

/** POST /register/complete */
export function completeRegister(
  body: RegisterCompleteBody,
  options: RequestOptions = {},
): Promise<WebSessionView> {
  return request<WebSessionView>("POST", "/register/complete", body, options);
}

/** POST /login */
export function login(body: LoginBody, options: RequestOptions = {}): Promise<WebSessionView> {
  return request<WebSessionView>("POST", "/login", body, { ...options, skipAuthRedirect: true });
}

/** POST /password/forgot */
export function requestPasswordReset(
  body: PasswordResetRequestBody,
  options: RequestOptions = {},
): Promise<CodeSentResult> {
  return request<CodeSentResult>("POST", "/password/forgot", body, options);
}

/** POST /password/reset */
export function resetPassword(
  body: PasswordResetBody,
  options: RequestOptions = {},
): Promise<{ reset: boolean }> {
  return request<{ reset: boolean }>("POST", "/password/reset", body, options);
}

/** GET /setup/status */
export function getSetupStatus(options: RequestOptions = {}): Promise<SetupStatus> {
  return request<SetupStatus>("GET", "/setup/status", undefined, { ...options, skipAuthRedirect: true });
}

/** POST /setup/admin —— 首管理员初始化，成功后直接返回会话。 */
export function setupAdmin(
  body: SetupAdminBody,
  options: RequestOptions = {},
): Promise<WebSessionView> {
  return request<WebSessionView>("POST", "/setup/admin", body, options);
}

// ---------------------------------------------------------------------------
// 账号与会话
// ---------------------------------------------------------------------------

/** GET /auth/me */
export function getSession(options: RequestOptions = {}): Promise<WebSessionView> {
  return request<WebSessionView>("GET", "/auth/me", undefined, { ...options, skipAuthRedirect: true });
}

/** PATCH /auth/me */
export function updateProfile(
  body: ProfileUpdateBody,
  options: RequestOptions = {},
): Promise<WebUserView> {
  return request<WebUserView>("PATCH", "/auth/me", body, options);
}

/** POST /auth/password */
export function changePassword(
  body: PasswordChangeBody,
  options: RequestOptions = {},
): Promise<{ changed: boolean }> {
  return request<{ changed: boolean }>("POST", "/auth/password", body, options);
}

/** GET /auth/sessions */
export async function listSessions(options: RequestOptions = {}): Promise<WebSessionView[]> {
  const data = await request<Page<WebSessionView> | WebSessionView[]>("GET", "/auth/sessions", undefined, options);
  return unwrapItems(data);
}

/** DELETE /auth/sessions/{sessionId} */
export function revokeSession(
  sessionId: number,
  options: RequestOptions = {},
): Promise<{ revoked: boolean }> {
  return request<{ revoked: boolean }>("DELETE", `/auth/sessions/${sessionId}`, undefined, options);
}

/** POST /logout */
export function logout(options: RequestOptions = {}): Promise<{ loggedOut: boolean }> {
  return request<{ loggedOut: boolean }>("POST", "/logout", {}, { ...options, skipAuthRedirect: true });
}

/** GET /me/devices */
export async function listDevices(options: RequestOptions = {}): Promise<WebDeviceView[]> {
  const data = await request<Page<WebDeviceView> | WebDeviceView[]>("GET", "/me/devices", undefined, options);
  return unwrapItems(data);
}

/** DELETE /me/devices/{deviceId} */
export function revokeDevice(
  deviceId: string,
  options: RequestOptions = {},
): Promise<{ revoked: boolean }> {
  return request<{ revoked: boolean }>(
    "DELETE",
    `/me/devices/${encodeURIComponent(deviceId)}`,
    undefined,
    options,
  );
}

// ---------------------------------------------------------------------------
// 目录与订阅
// ---------------------------------------------------------------------------

/** GET /catalog */
export async function listCatalog(options: RequestOptions = {}): Promise<CatalogEntryView[]> {
  const data = await request<Page<CatalogEntryView> | CatalogEntryView[]>(
    "GET",
    "/catalog",
    undefined,
    options,
  );
  return unwrapItems(data);
}

/** GET /subscriptions */
export async function listSubscriptions(options: RequestOptions = {}): Promise<SubscriptionView[]> {
  const data = await request<Page<SubscriptionView> | SubscriptionView[]>(
    "GET",
    "/subscriptions",
    undefined,
    options,
  );
  return unwrapItems(data);
}

/** POST /subscriptions */
export function createSubscription(
  body: SubscriptionCreateBody,
  options: RequestOptions = {},
): Promise<SubscriptionView> {
  return request<SubscriptionView>("POST", "/subscriptions", body, options);
}

/** PATCH /subscriptions/{streamerId} */
export function updateSubscription(
  streamerId: number,
  body: SubscriptionPatchBody,
  options: RequestOptions = {},
): Promise<SubscriptionView> {
  return request<SubscriptionView>("PATCH", `/subscriptions/${streamerId}`, body, options);
}

/** DELETE /subscriptions/{streamerId} */
export function deleteSubscription(
  streamerId: number,
  options: RequestOptions = {},
): Promise<{ removed: boolean }> {
  return request<{ removed: boolean }>("DELETE", `/subscriptions/${streamerId}`, undefined, options);
}

// ---------------------------------------------------------------------------
// 日程
// ---------------------------------------------------------------------------

export interface ScheduleQuery {
  from?: string;
  to?: string;
  streamerId?: number;
}

/** GET /schedules */
export async function listSchedules(
  query: ScheduleQuery = {},
  options: RequestOptions = {},
): Promise<Schedule[]> {
  const data = await request<Page<Schedule> | Schedule[]>("GET", "/schedules", undefined, {
    ...options,
    query: { from: query.from, to: query.to, streamerId: query.streamerId, ...options.query },
  });
  return unwrapItems(data);
}

/** POST /schedules —— 请求体与 `models::NewSchedule` 同构。 */
export function createSchedule(
  body: ScheduleCreateBody,
  options: RequestOptions = {},
): Promise<Schedule> {
  return request<Schedule>("POST", "/schedules", body, options);
}

/** PATCH /schedules/{scheduleId} */
export function updateSchedule(
  scheduleId: number,
  body: SchedulePatchBody,
  options: RequestOptions = {},
): Promise<Schedule> {
  return request<Schedule>("PATCH", `/schedules/${scheduleId}`, body, options);
}

/** DELETE /schedules/{scheduleId} */
export function deleteSchedule(
  scheduleId: number,
  options: RequestOptions = {},
): Promise<{ deleted: boolean }> {
  return request<{ deleted: boolean }>("DELETE", `/schedules/${scheduleId}`, undefined, options);
}

// ---------------------------------------------------------------------------
// 主播申请
// ---------------------------------------------------------------------------

/** GET /streamer-applications */
export async function listApplications(options: RequestOptions = {}): Promise<ApplicationView[]> {
  const data = await request<Page<ApplicationView> | ApplicationView[]>(
    "GET",
    "/streamer-applications",
    undefined,
    options,
  );
  return unwrapItems(data);
}

/** POST /streamer-applications */
export function createApplication(
  body: ApplicationCreateBody,
  options: RequestOptions = {},
): Promise<ApplicationView> {
  return request<ApplicationView>("POST", "/streamer-applications", body, options);
}

/** GET /streamer-applications/{applicationId} */
export function getApplication(
  applicationId: number,
  options: RequestOptions = {},
): Promise<ApplicationView> {
  return request<ApplicationView>("GET", `/streamer-applications/${applicationId}`, undefined, options);
}

/** POST /streamer-applications/{applicationId}/supplement */
export function supplementApplication(
  applicationId: number,
  body: ApplicationSupplementBody,
  options: RequestOptions = {},
): Promise<ApplicationView> {
  return request<ApplicationView>(
    "POST",
    `/streamer-applications/${applicationId}/supplement`,
    body,
    options,
  );
}

/** POST /streamer-applications/{applicationId}/cancel */
export function cancelApplication(
  applicationId: number,
  options: RequestOptions = {},
): Promise<ApplicationView> {
  return request<ApplicationView>(
    "POST",
    `/streamer-applications/${applicationId}/cancel`,
    {},
    options,
  );
}

// ---------------------------------------------------------------------------
// 公告 / 通知 / 动态 / 授权
// ---------------------------------------------------------------------------

/** GET /announcements */
export async function listAnnouncements(options: RequestOptions = {}): Promise<AnnouncementView[]> {
  const data = await request<Page<AnnouncementView> | AnnouncementView[]>(
    "GET",
    "/announcements",
    undefined,
    options,
  );
  return unwrapItems(data);
}

/** POST /announcements/{announcementId}/read */
export function markAnnouncementRead(
  announcementId: number,
  options: RequestOptions = {},
): Promise<{ read: boolean }> {
  return request<{ read: boolean }>(
    "POST",
    `/announcements/${announcementId}/read`,
    {},
    options,
  );
}

/** POST /announcements/read-all */
export function markAllAnnouncementsRead(options: RequestOptions = {}): Promise<{ read: number }> {
  return request<{ read: number }>("POST", "/announcements/read-all", {}, options);
}

/** GET /me/notifications */
export async function listNotifications(options: RequestOptions = {}): Promise<NotificationView[]> {
  const data = await request<Page<NotificationView> | NotificationView[]>(
    "GET",
    "/me/notifications",
    undefined,
    options,
  );
  return unwrapItems(data);
}

/** POST /me/notifications/{notificationId}/read */
export function markNotificationRead(
  notificationId: number,
  options: RequestOptions = {},
): Promise<{ read: boolean }> {
  return request<{ read: boolean }>(
    "POST",
    `/me/notifications/${notificationId}/read`,
    {},
    options,
  );
}

/** POST /me/notifications/read-all */
export function markAllNotificationsRead(options: RequestOptions = {}): Promise<{ read: number }> {
  return request<{ read: number }>("POST", "/me/notifications/read-all", {}, options);
}

/** GET /me/activity */
export async function listActivity(options: RequestOptions = {}): Promise<ActivityItem[]> {
  const data = await request<Page<ActivityItem> | ActivityItem[]>(
    "GET",
    "/me/activity",
    undefined,
    options,
  );
  return unwrapItems(data);
}

/** GET /me/managed-streamers */
export async function listManagedStreamers(
  options: RequestOptions = {},
): Promise<ManagedStreamerView[]> {
  const data = await request<Page<ManagedStreamerView> | ManagedStreamerView[]>(
    "GET",
    "/me/managed-streamers",
    undefined,
    options,
  );
  return unwrapItems(data);
}

// ---------------------------------------------------------------------------
// 反馈
// ---------------------------------------------------------------------------

/** GET /feedback */
export async function listFeedback(options: RequestOptions = {}): Promise<FeedbackTicketView[]> {
  const data = await request<Page<FeedbackTicketView> | FeedbackTicketView[]>(
    "GET",
    "/feedback",
    undefined,
    options,
  );
  return unwrapItems(data);
}

/** POST /feedback */
export function createFeedback(
  body: FeedbackCreateBody,
  options: RequestOptions = {},
): Promise<FeedbackTicketView> {
  return request<FeedbackTicketView>("POST", "/feedback", body, options);
}

/** GET /feedback/{ticketId} */
export function getFeedback(
  ticketId: number,
  options: RequestOptions = {},
): Promise<FeedbackTicketView> {
  return request<FeedbackTicketView>("GET", `/feedback/${ticketId}`, undefined, options);
}

/** POST /feedback/{ticketId}/replies —— 后端返回单条回复，详情需另行刷新。 */
export function createFeedbackReply(
  ticketId: number,
  body: FeedbackReplyBody,
  options: RequestOptions = {},
): Promise<FeedbackReplyView> {
  return request<FeedbackReplyView>("POST", `/feedback/${ticketId}/replies`, body, options);
}

// ---------------------------------------------------------------------------
// 同步
// ---------------------------------------------------------------------------

/** GET /sync/bootstrap */
export function getBootstrap(options: RequestOptions = {}): Promise<WebBootstrap> {
  return request<WebBootstrap>("GET", "/sync/bootstrap", undefined, options);
}

/** GET /sync/changes */
export function getChanges(
  query: { cursor?: number; limit?: number } = {},
  options: RequestOptions = {},
): Promise<WebChangesPage> {
  return request<WebChangesPage>("GET", "/sync/changes", undefined, {
    ...options,
    query: { cursor: query.cursor, limit: query.limit, ...options.query },
  });
}

/** POST /sync/mutations */
export function postMutations(
  mutations: SyncMutationInput[],
  options: RequestOptions = {},
): Promise<SyncMutationsResponse> {
  return request<SyncMutationsResponse>(
    "POST",
    "/sync/mutations",
    { deviceId: getDeviceId(), mutations },
    options,
  );
}

/** POST /sync/ack —— 上报本设备已处理到的变更序号。 */
export function ackChanges(
  seq: number,
  options: RequestOptions = {},
): Promise<{ acked: boolean }> {
  return request<{ acked: boolean }>(
    "POST",
    "/sync/ack",
    { deviceId: getDeviceId(), seq },
    options,
  );
}

/** WebSocket 地址（同源、cookie 鉴权，故不放 token）。 */
export function webSocketUrl(): string {
  const protocol = window.location.protocol === "https:" ? "wss:" : "ws:";
  return `${protocol}//${window.location.host}${API_BASE}/ws`;
}

// ---------------------------------------------------------------------------
// 管理端：用户
// ---------------------------------------------------------------------------

export interface AdminUserQuery {
  /** 后端参数名为 query（匹配邮箱或昵称）。 */
  query?: string;
  role?: UserRole;
  status?: UserStatus;
  limit?: number;
  offset?: number;
}

/** GET /admin/users */
export async function adminListUsers(
  query: AdminUserQuery = {},
  options: RequestOptions = {},
): Promise<Page<WebUserView>> {
  const data = await request<Page<WebUserView> | WebUserView[]>("GET", "/admin/users", undefined, {
    ...options,
    query: {
      query: query.query,
      role: query.role,
      status: query.status,
      limit: query.limit,
      offset: query.offset,
      ...options.query,
    },
  });
  return unwrapPage(data);
}

/** GET /admin/users/{userId} */
export function adminGetUser(userId: number, options: RequestOptions = {}): Promise<WebUserView> {
  return request<WebUserView>("GET", `/admin/users/${userId}`, undefined, options);
}

/** POST /admin/users/{userId}/disable */
export function adminDisableUser(
  userId: number,
  options: RequestOptions = {},
): Promise<WebUserView> {
  return request<WebUserView>("POST", `/admin/users/${userId}/disable`, {}, options);
}

/** POST /admin/users/{userId}/restore */
export function adminRestoreUser(
  userId: number,
  options: RequestOptions = {},
): Promise<WebUserView> {
  return request<WebUserView>("POST", `/admin/users/${userId}/restore`, {}, options);
}

/** POST /admin/users/{userId}/delete */
export function adminDeleteUser(
  userId: number,
  options: RequestOptions = {},
): Promise<WebUserView> {
  return request<WebUserView>("POST", `/admin/users/${userId}/delete`, {}, options);
}

/** POST /admin/users/{userId}/role */
export function adminSetUserRole(
  userId: number,
  role: UserRole,
  options: RequestOptions = {},
): Promise<WebUserView> {
  return request<WebUserView>("POST", `/admin/users/${userId}/role`, { role }, options);
}

/** POST /admin/users/{userId}/sessions/revoke */
export function adminRevokeUserSessions(
  userId: number,
  options: RequestOptions = {},
): Promise<{ revoked: number }> {
  return request<{ revoked: number }>(
    "POST",
    `/admin/users/${userId}/sessions/revoke`,
    {},
    options,
  );
}

// ---------------------------------------------------------------------------
// 管理端：目录与授权
// ---------------------------------------------------------------------------

/** GET /admin/catalog —— includeHidden 为真时连同草稿/下架一起返回。 */
export async function adminListCatalog(
  query: { includeHidden?: boolean } = {},
  options: RequestOptions = {},
): Promise<CatalogEntryView[]> {
  const data = await request<Page<CatalogEntryView> | CatalogEntryView[]>(
    "GET",
    "/admin/catalog",
    undefined,
    {
      ...options,
      query: { includeHidden: query.includeHidden ? "true" : undefined, ...options.query },
    },
  );
  return unwrapItems(data);
}

/** POST /admin/catalog */
export function adminCreateCatalogEntry(
  body: CatalogUpsertBody,
  options: RequestOptions = {},
): Promise<CatalogEntryView> {
  return request<CatalogEntryView>("POST", "/admin/catalog", body, options);
}

/** PATCH /admin/catalog/{streamerId} */
export function adminUpdateCatalogEntry(
  streamerId: number,
  body: CatalogPatchBody,
  options: RequestOptions = {},
): Promise<CatalogEntryView> {
  return request<CatalogEntryView>("PATCH", `/admin/catalog/${streamerId}`, body, options);
}

/** B 站搜索命中的主播；`streamerId` / `catalogStatus` 表示本地库里是否已有。 */
export interface BiliSearchItem {
  mid: string;
  name: string;
  avatarUrl: string;
  sign: string;
  roomId: string | null;
  fans: number;
  isLive: boolean;
  streamerId: number | null;
  catalogStatus: CatalogStatus | null;
}

/** GET /admin/bilibili/search —— 管理端按关键词搜主播，用于搜索后直接加入目录。 */
export async function adminSearchBilibiliAccounts(
  keyword: string,
  limit = 20,
  options: RequestOptions = {},
): Promise<BiliSearchItem[]> {
  const data = await request<{ keyword: string; items: BiliSearchItem[] }>(
    "GET",
    "/admin/bilibili/search",
    undefined,
    {
      ...options,
      query: { q: keyword, limit: String(limit), ...options.query },
    },
  );
  return data.items ?? [];
}

/** GET /admin/streamers/{streamerId}/managers */
export async function adminListStreamerManagers(
  streamerId: number,
  options: RequestOptions = {},
): Promise<ManagerView[]> {
  const data = await request<Page<ManagerView> | ManagerView[]>(
    "GET",
    `/admin/streamers/${streamerId}/managers`,
    undefined,
    options,
  );
  return unwrapItems(data);
}

/** POST /admin/streamers/{streamerId}/managers */
export function adminGrantManager(
  streamerId: number,
  userId: number,
  options: RequestOptions = {},
): Promise<{ granted: boolean }> {
  return request<{ granted: boolean }>(
    "POST",
    `/admin/streamers/${streamerId}/managers`,
    { userId },
    options,
  );
}

/** DELETE /admin/streamers/{streamerId}/managers/{userId} */
export function adminRevokeManager(
  streamerId: number,
  userId: number,
  options: RequestOptions = {},
): Promise<{ revoked: boolean }> {
  return request<{ revoked: boolean }>(
    "DELETE",
    `/admin/streamers/${streamerId}/managers/${userId}`,
    undefined,
    options,
  );
}

// ---------------------------------------------------------------------------
// 管理端：主播申请审核
// ---------------------------------------------------------------------------

export interface AdminApplicationQuery {
  status?: ApplicationStatus;
  /** 后端参数名为 query（匹配申请人邮箱、昵称或 MID）。 */
  query?: string;
  limit?: number;
  offset?: number;
}

/** GET /admin/streamer-applications */
export async function adminListApplications(
  query: AdminApplicationQuery = {},
  options: RequestOptions = {},
): Promise<Page<ApplicationView>> {
  const data = await request<Page<ApplicationView> | ApplicationView[]>(
    "GET",
    "/admin/streamer-applications",
    undefined,
    {
      ...options,
      query: {
        status: query.status,
        query: query.query,
        limit: query.limit,
        offset: query.offset,
        ...options.query,
      },
    },
  );
  return unwrapPage(data);
}

/** POST /admin/streamer-applications/{applicationId}/approve */
export function adminApproveApplication(
  applicationId: number,
  body: ApproveBody,
  options: RequestOptions = {},
): Promise<ApplicationView> {
  return request<ApplicationView>(
    "POST",
    `/admin/streamer-applications/${applicationId}/approve`,
    body,
    options,
  );
}

/** POST /admin/streamer-applications/{applicationId}/reject */
export function adminRejectApplication(
  applicationId: number,
  body: ReviewBody,
  options: RequestOptions = {},
): Promise<ApplicationView> {
  return request<ApplicationView>(
    "POST",
    `/admin/streamer-applications/${applicationId}/reject`,
    body,
    options,
  );
}

/** POST /admin/streamer-applications/{applicationId}/request-info */
export function adminRequestApplicationInfo(
  applicationId: number,
  body: ReviewBody,
  options: RequestOptions = {},
): Promise<ApplicationView> {
  return request<ApplicationView>(
    "POST",
    `/admin/streamer-applications/${applicationId}/request-info`,
    body,
    options,
  );
}

// ---------------------------------------------------------------------------
// 管理端：AI 凭据与 B 站集成
// ---------------------------------------------------------------------------

/** GET /admin/ai-credentials */
export async function adminListAiCredentials(
  options: RequestOptions = {},
): Promise<AiCredentialView[]> {
  const data = await request<Page<AiCredentialView> | AiCredentialView[]>(
    "GET",
    "/admin/ai-credentials",
    undefined,
    options,
  );
  return unwrapItems(data);
}

/** POST /admin/ai-credentials */
export function adminCreateAiCredential(
  body: AiCredentialBody,
  options: RequestOptions = {},
): Promise<AiCredentialView> {
  return request<AiCredentialView>("POST", "/admin/ai-credentials", body, options);
}

/** PATCH /admin/ai-credentials/{credentialId} */
export function adminUpdateAiCredential(
  credentialId: number,
  body: AiCredentialPatchBody,
  options: RequestOptions = {},
): Promise<AiCredentialView> {
  return request<AiCredentialView>("PATCH", `/admin/ai-credentials/${credentialId}`, body, options);
}

/** DELETE /admin/ai-credentials/{credentialId} */
export function adminDeleteAiCredential(
  credentialId: number,
  options: RequestOptions = {},
): Promise<{ deleted: boolean }> {
  return request<{ deleted: boolean }>(
    "DELETE",
    `/admin/ai-credentials/${credentialId}`,
    undefined,
    options,
  );
}

/** POST /admin/ai-credentials/{credentialId}/test */
export function adminTestAiCredential(
  credentialId: number,
  options: RequestOptions = {},
): Promise<{ ok: boolean; message: string; testedAt?: string }> {
  return request<{ ok: boolean; message: string; testedAt?: string }>(
    "POST",
    `/admin/ai-credentials/${credentialId}/test`,
    {},
    options,
  );
}

/** GET /admin/integrations/bilibili */
export function adminGetBilibiliStatus(options: RequestOptions = {}): Promise<BilibiliStatusView> {
  return request<BilibiliStatusView>("GET", "/admin/integrations/bilibili", undefined, options);
}

/** POST /admin/integrations/bilibili/qr */
export function adminCreateBilibiliQr(
  options: RequestOptions = {},
): Promise<BilibiliQrSessionView> {
  return request<BilibiliQrSessionView>("POST", "/admin/integrations/bilibili/qr", {}, options);
}

/** GET /admin/integrations/bilibili/qr/{qrcodeKey} */
export function adminPollBilibiliQr(
  qrcodeKey: string,
  options: RequestOptions = {},
): Promise<BilibiliQrPollView> {
  return request<BilibiliQrPollView>(
    "GET",
    `/admin/integrations/bilibili/qr/${encodeURIComponent(qrcodeKey)}`,
    undefined,
    options,
  );
}

/** POST /admin/integrations/bilibili/logout */
export function adminLogoutBilibili(options: RequestOptions = {}): Promise<{ loggedOut: boolean }> {
  return request<{ loggedOut: boolean }>(
    "POST",
    "/admin/integrations/bilibili/logout",
    {},
    options,
  );
}

// ---------------------------------------------------------------------------
// 管理端：公告
// ---------------------------------------------------------------------------

/** GET /admin/announcements */
export async function adminListAnnouncements(
  options: RequestOptions = {},
): Promise<AnnouncementView[]> {
  const data = await request<Page<AnnouncementView> | AnnouncementView[]>(
    "GET",
    "/admin/announcements",
    undefined,
    options,
  );
  return unwrapItems(data);
}

/** POST /admin/announcements */
export function adminCreateAnnouncement(
  body: AnnouncementCreateBody,
  options: RequestOptions = {},
): Promise<AnnouncementView> {
  return request<AnnouncementView>("POST", "/admin/announcements", body, options);
}

/** PATCH /admin/announcements/{announcementId} */
export function adminUpdateAnnouncement(
  announcementId: number,
  body: AnnouncementPatchBody,
  options: RequestOptions = {},
): Promise<AnnouncementView> {
  return request<AnnouncementView>(
    "PATCH",
    `/admin/announcements/${announcementId}`,
    body,
    options,
  );
}

/** DELETE /admin/announcements/{announcementId} */
export function adminDeleteAnnouncement(
  announcementId: number,
  options: RequestOptions = {},
): Promise<{ deleted: boolean }> {
  return request<{ deleted: boolean }>(
    "DELETE",
    `/admin/announcements/${announcementId}`,
    undefined,
    options,
  );
}

/** POST /admin/announcements/{announcementId}/publish */
export function adminPublishAnnouncement(
  announcementId: number,
  options: RequestOptions = {},
): Promise<AnnouncementView> {
  return request<AnnouncementView>(
    "POST",
    `/admin/announcements/${announcementId}/publish`,
    {},
    options,
  );
}

/** POST /admin/announcements/{announcementId}/withdraw */
export function adminWithdrawAnnouncement(
  announcementId: number,
  options: RequestOptions = {},
): Promise<AnnouncementView> {
  return request<AnnouncementView>(
    "POST",
    `/admin/announcements/${announcementId}/withdraw`,
    {},
    options,
  );
}

// ---------------------------------------------------------------------------
// 管理端：反馈
// ---------------------------------------------------------------------------

export interface AdminFeedbackQuery {
  status?: FeedbackStatus;
  category?: string;
  limit?: number;
  offset?: number;
}

/** GET /admin/feedback */
export async function adminListFeedback(
  query: AdminFeedbackQuery = {},
  options: RequestOptions = {},
): Promise<Page<FeedbackTicketView>> {
  const data = await request<Page<FeedbackTicketView> | FeedbackTicketView[]>(
    "GET",
    "/admin/feedback",
    undefined,
    {
      ...options,
      query: {
        status: query.status,
        category: query.category,
        limit: query.limit,
        offset: query.offset,
        ...options.query,
      },
    },
  );
  return unwrapPage(data);
}

/** GET /admin/feedback/{ticketId} */
export function adminGetFeedback(
  ticketId: number,
  options: RequestOptions = {},
): Promise<FeedbackTicketView> {
  return request<FeedbackTicketView>("GET", `/admin/feedback/${ticketId}`, undefined, options);
}

/** POST /admin/feedback/{ticketId}/replies —— 返回单条回复，详情另行刷新。 */
export function adminReplyFeedback(
  ticketId: number,
  body: FeedbackReplyBody,
  options: RequestOptions = {},
): Promise<FeedbackReplyView> {
  return request<FeedbackReplyView>("POST", `/admin/feedback/${ticketId}/replies`, body, options);
}

/** POST /admin/feedback/{ticketId}/status */
export function adminSetFeedbackStatus(
  ticketId: number,
  status: FeedbackStatus,
  options: RequestOptions = {},
): Promise<FeedbackTicketView> {
  return request<FeedbackTicketView>(
    "POST",
    `/admin/feedback/${ticketId}/status`,
    { status },
    options,
  );
}

// ---------------------------------------------------------------------------
// 管理端：审计
// ---------------------------------------------------------------------------

export interface AuditQuery {
  action?: string;
  actorUserId?: number;
  entityType?: string;
  entityId?: string;
  streamerId?: number;
  beforeSeq?: number;
  limit?: number;
}

/** GET /admin/audit —— 后端返回裸数组，游标是 beforeSeq（无 total）。 */
export async function adminListAudit(
  query: AuditQuery = {},
  options: RequestOptions = {},
): Promise<AuditEventView[]> {
  const data = await request<Page<AuditEventView> | AuditEventView[]>(
    "GET",
    "/admin/audit",
    undefined,
    {
      ...options,
      query: {
        action: query.action,
        actorUserId: query.actorUserId,
        entityType: query.entityType,
        entityId: query.entityId,
        streamerId: query.streamerId,
        beforeSeq: query.beforeSeq,
        limit: query.limit,
        ...options.query,
      },
    },
  );
  return unwrapItems(data);
}

/** GET /admin/audit/verify */
export function adminVerifyAudit(
  query: { fromSeq?: number; toSeq?: number } = {},
  options: RequestOptions = {},
): Promise<AuditVerificationResult> {
  return request<AuditVerificationResult>("GET", "/admin/audit/verify", undefined, {
    ...options,
    query: { fromSeq: query.fromSeq, toSeq: query.toSeq, ...options.query },
  });
}

/** POST /admin/audit/checkpoint */
export function adminCreateAuditCheckpoint(
  options: RequestOptions = {},
): Promise<AuditCheckpointView> {
  return request<AuditCheckpointView>("POST", "/admin/audit/checkpoint", {}, options);
}

/** 把 JsonValue 负载安全地当对象读取（审计 payload 用）。 */
export function asJsonObject(value: JsonValue): Record<string, JsonValue> {
  if (value && typeof value === "object" && !Array.isArray(value)) {
    return value;
  }
  return {};
}
