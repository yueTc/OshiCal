/**
 * 多用户网页端的类型定义。
 *
 * 唯一来源：`crates/core/src/web/mod.rs` 的 DTO（全部 `rename_all = "camelCase"`）
 * 与 `crates/core/src/models.rs` 的 `Schedule` / `WeeklyScheduleRule`。
 * 字段名、可空性必须与 Rust 结构体一一对应：`Option<T>` → `T | null`，
 * `#[serde(default)]` 的集合/计数字段在 TS 里仍是必填（服务端总会下发）。
 *
 * 约定：
 * 1. 枚举字段在 Rust 侧是 `String`，这里用字面量联合类型收窄，便于穷尽分支；
 * 2. 时间字段一律是 RFC3339 UTC 字符串（服务端 `now_rfc3339()` 生成）；
 * 3. 不写 `any`，不确定的 JSON 负载用 `JsonValue` / `unknown`。
 */

/** 递归 JSON 值，用于审计快照与变更负载。 */
export type JsonValue =
  | null
  | boolean
  | number
  | string
  | JsonValue[]
  | { [key: string]: JsonValue };

// ---------------------------------------------------------------------------
// 枚举字面量
// ---------------------------------------------------------------------------

/** `ROLE_USER` / `ROLE_ADMIN` */
export type UserRole = "user" | "admin";

/** `USER_STATUS_*` */
export type UserStatus = "active" | "disabled" | "deleted";

/** `CATALOG_*` */
export type CatalogStatus = "draft" | "listed" | "unlisted" | "archived";

/** `APPLICATION_*` */
export type ApplicationStatus =
  | "pending"
  | "need_info"
  | "approved"
  | "rejected"
  | "cancelled";

/** `ANNOUNCEMENT_*` */
export type AnnouncementStatus = "draft" | "published" | "archived";

/** `FEEDBACK_*` */
export type FeedbackStatus = "new" | "in_progress" | "resolved" | "rejected";

/** `MANAGER_SOURCE_*` */
export type ManagerSource = "manual" | "application_approval";

/** `NOTIFICATION_*` */
export type NotificationKind =
  | "feedback_reply"
  | "application_update"
  | "manager_assignment"
  | "account_security"
  | "system";

/** `CHANGE_*`：变更流的实体类型。 */
export type ChangeKind =
  | "catalog"
  | "subscription"
  | "schedule"
  | "application"
  | "announcement"
  | "notification"
  | "feedback"
  | "manager"
  | "account";

/** `OPERATION_*` */
export type ChangeOperation = "upsert" | "delete";

/** 反馈分类（前端固定选项，服务端只做长度校验）。 */
export type FeedbackCategory = "bug" | "feature" | "schedule" | "account" | "other";

/** 验证码提供方：`CaptchaConfig.provider` */
export type CaptchaProvider = "turnstile" | "none";

// ---------------------------------------------------------------------------
// 账号与会话
// ---------------------------------------------------------------------------

/** 对应用户端 `WebUserView`。 */
export interface WebUserView {
  id: number;
  email: string;
  displayName: string;
  role: UserRole;
  status: UserStatus;
  emailVerifiedAt: string | null;
  lastLoginAt: string | null;
  disabledAt: string | null;
  createdAt: string;
  updatedAt: string;
  subscriptionCount: number;
  managedStreamerCount: number;
  openApplicationCount: number;
}

/** 对应 `WebSessionView`；`GET /auth/sessions` 返回的条目 `csrfToken` 为空串。 */
export interface WebSessionView {
  sessionId: number;
  user: WebUserView;
  csrfToken: string;
  permissionVersion: number;
  expiresAt: string;
}

/** `GET /me/devices` 的条目（服务端从 `WebDeviceRecord` 投影）。 */
export interface WebDeviceView {
  deviceId: string;
  name: string;
  platform: string;
  appVersion: string;
  lastSeenAt: string;
  lastAckSeq: number;
  revokedAt: string | null;
}

/** `GET /auth-config` 的响应（`PublicAuthConfig`）。 */
export interface PublicAuthConfig {
  captchaProvider: CaptchaProvider;
  captchaSiteKey: string | null;
  registrationEnabled: boolean;
  passwordMinLength: number;
  passwordMaxLength: number;
  setupOpen: boolean;
  serverTime: string;
}

/** `GET /setup/status` 的响应（`SetupStatus`）。 */
export interface SetupStatus {
  setupOpen: boolean;
  adminExists: boolean;
  tokenConfigured: boolean;
  serverTime: string;
}

// ---------------------------------------------------------------------------
// 目录与订阅
// ---------------------------------------------------------------------------

/** 对应 `CatalogEntryView`。 */
export interface CatalogEntryView {
  streamerId: number;
  mid: string;
  name: string;
  avatarUrl: string;
  roomId: string | null;
  liveUrl: string | null;
  catalogStatus: CatalogStatus;
  sortOrder: number;
  createdAt: string;
  updatedAt: string;
}

/** 对应 `SubscriptionView`。 */
export interface SubscriptionView {
  streamerId: number;
  mid: string;
  name: string;
  avatarUrl: string;
  roomId: string | null;
  liveUrl: string | null;
  catalogStatus: CatalogStatus;
  scheduleEnabled: boolean;
  liveNotifyEnabled: boolean;
  liveStatsEnabled: boolean;
  sortOrder: number;
  revision: number;
  createdAt: string;
  updatedAt: string;
}

/** 对应 `ManagedStreamerView`。 */
export interface ManagedStreamerView {
  streamerId: number;
  mid: string;
  name: string;
  avatarUrl: string;
  active: boolean;
  source: ManagerSource;
  grantedAt: string;
  revokedAt: string | null;
}

/** 对应 `ManagerView`。 */
export interface ManagerView {
  userId: number;
  email: string;
  displayName: string;
  active: boolean;
  source: ManagerSource;
  grantedAt: string;
  revokedAt: string | null;
}

// ---------------------------------------------------------------------------
// 日程
// ---------------------------------------------------------------------------

/** 对应 `models::Schedule`（共享日程，按订阅 + 授权过滤）。 */
export interface Schedule {
  id: number;
  streamerId: number;
  streamerName: string;
  streamerAvatar: string;
  participants: string[];
  title: string;
  startAt: string;
  endAt: string | null;
  roomUrl: string | null;
  roomOwnerMid: string | null;
  roomOwnerName: string | null;
  sourceKind: string;
  sourcePostId: string | null;
  sourceImageUrl: string | null;
  sourceAuthorMid: string | null;
  sourceFingerprint: string | null;
  sourceIdentity: string | null;
  sourcePublishedAt: string | null;
  weeklyRuleId: number | null;
  weeklyOccurrenceDate: string | null;
  confidence: number;
  manualLocked: boolean;
  sourceChanged: boolean;
  cancelled: boolean;
  revision: number;
  createdAt: string;
  updatedAt: string;
}

/** 对应 `models::WeeklyScheduleRule`。 */
export interface WeeklyScheduleRule {
  id: number;
  ruleKey: string;
  streamerId: number;
  title: string;
  weekdaysMask: number;
  startTime: string;
  endTime: string | null;
  timezone: string;
  roomUrl: string | null;
  effectiveFrom: string;
  effectiveUntil: string | null;
  enabled: boolean;
  revision: number;
  createdAt: string;
  updatedAt: string;
}

// ---------------------------------------------------------------------------
// 主播申请
// ---------------------------------------------------------------------------

/** 对应 `ApplicationView`。 */
export interface ApplicationView {
  id: number;
  applicantUserId: number;
  applicantEmail: string | null;
  applicantDisplayName: string | null;
  requestedMid: string;
  requestedName: string;
  requestedAvatarUrl: string | null;
  sourceUrl: string | null;
  reason: string;
  status: ApplicationStatus;
  canonicalStreamerId: number | null;
  reviewedBy: number | null;
  reviewedAt: string | null;
  reviewMessage: string | null;
  createdAt: string;
  updatedAt: string;
}

// ---------------------------------------------------------------------------
// 公告 / 通知 / 反馈 / 动态
// ---------------------------------------------------------------------------

/** 对应 `AnnouncementView`。 */
export interface AnnouncementView {
  id: number;
  title: string;
  body: string;
  status: AnnouncementStatus;
  pinned: boolean;
  publishedAt: string | null;
  createdAt: string;
  updatedAt: string;
  /** 当前用户的已读时间；未读为 `null`。 */
  readAt: string | null;
}

/** 对应 `NotificationView`。 */
export interface NotificationView {
  id: number;
  kind: NotificationKind;
  title: string;
  body: string;
  relatedType: string | null;
  relatedId: number | null;
  readAt: string | null;
  createdAt: string;
  expiresAt: string | null;
}

/** 对应 `FeedbackReplyView`。 */
export interface FeedbackReplyView {
  id: number;
  ticketId: number;
  authorId: number;
  authorDisplayName: string | null;
  body: string;
  isAdmin: boolean;
  createdAt: string;
}

/** 对应 `FeedbackTicketView`。 */
export interface FeedbackTicketView {
  id: number;
  userId: number;
  userEmail: string | null;
  category: string;
  subject: string;
  body: string;
  status: FeedbackStatus;
  priority: number;
  createdAt: string;
  updatedAt: string;
  replies: FeedbackReplyView[];
}

/** 对应 `ActivityItem`；`kind` 为 `notification | audit | application`。 */
export interface ActivityItem {
  kind: string;
  title: string;
  body: string;
  createdAt: string;
  relatedType: string | null;
  relatedId: number | null;
}

// ---------------------------------------------------------------------------
// 管理端：AI 凭据 / B 站 / 审计
// ---------------------------------------------------------------------------

/** 对应 `AiCredentialView`（只返回掩码，不含明文）。 */
export interface AiCredentialView {
  id: number;
  name: string;
  provider: string;
  baseUrl: string;
  model: string;
  apiKeyMasked: string;
  keyVersion: number;
  enabled: boolean;
  isDefault: boolean;
  lastTestAt: string | null;
  lastTestStatus: string | null;
  lastError: string | null;
  createdAt: string;
  updatedAt: string;
}

/** 对应 `AuditEventView`。 */
export interface AuditEventView {
  id: number;
  chainSeq: number;
  eventHash: string;
  prevHash: string;
  auditKeyId: string;
  actorUserId: number | null;
  actorEmail: string | null;
  actorRole: string;
  action: string;
  entityType: string;
  entityId: string | null;
  streamerId: number | null;
  scheduleId: number | null;
  applicationId: number | null;
  beforeJson: JsonValue;
  afterJson: JsonValue;
  requestId: string | null;
  createdAt: string;
}

/** `GET /admin/audit/verify` 的响应（`AuditVerification`）。 */
export interface AuditVerificationResult {
  ok: boolean;
  checked: number;
  fromSeq: number;
  toSeq: number;
  firstBadSeq: number | null;
}

/** `POST /admin/audit/checkpoint` 的响应（`AuditCheckpointRecord` 投影）。 */
export interface AuditCheckpointView {
  chainSeq: number;
  eventHash: string;
  keyId: string;
  createdAt: string;
}

/** `GET /admin/integrations/bilibili` 的响应。 */
export interface BilibiliStatusView {
  configured: boolean;
  updatedAt: string | null;
  accountName: string | null;
}

/** `POST /admin/integrations/bilibili/qr` 的响应。 */
export interface BilibiliQrSessionView {
  qrcodeKey: string;
  url: string;
  expiresAt: string;
}

/** `GET /admin/integrations/bilibili/qr/{key}` 的响应。 */
export interface BilibiliQrPollView {
  status: string;
  message: string;
  accountName: string | null;
}

// ---------------------------------------------------------------------------
// 同步
// ---------------------------------------------------------------------------

/** 对应 `WebChangeEntry`。 */
export interface WebChangeEntry {
  seq: number;
  kind: ChangeKind;
  entityType: string;
  entityId: string;
  operation: ChangeOperation;
  payload: JsonValue;
  createdAt: string;
}

/** 对应 `WebChangesPage`。 */
export interface WebChangesPage {
  cursor: number;
  latestSeq: number;
  hasMore: boolean;
  resetRequired: boolean;
  changes: WebChangeEntry[];
}

/** 对应 `WebBootstrap`。 */
export interface WebBootstrap {
  cursor: number;
  latestSeq: number;
  permissionVersion: number;
  user: WebUserView;
  catalog: CatalogEntryView[];
  subscriptions: SubscriptionView[];
  managedStreamers: ManagedStreamerView[];
  schedules: Schedule[];
  weeklyRules: WeeklyScheduleRule[];
  announcements: AnnouncementView[];
  notifications: NotificationView[];
  unreadAnnouncementCount: number;
  unreadNotificationCount: number;
  serverTime: string;
}

/** `POST /sync/mutations` 的条目入参。 */
export interface SyncMutationInput {
  mutationId: string;
  entity: string;
  operation: ChangeOperation;
  payload: JsonValue;
  baseRevision?: number;
}

/** `POST /sync/mutations` 的条目结果。 */
export interface SyncMutationResult {
  mutationId: string;
  status: string;
  result?: JsonValue;
  error?: { code: string; message: string };
}

/** 对应 `PermissionSnapshot`。 */
export interface PermissionSnapshot {
  permissionVersion: number;
  managedStreamerIds: number[];
  subscribedStreamerIds: number[];
}

// ---------------------------------------------------------------------------
// 通用响应壳
// ---------------------------------------------------------------------------

/** `web_page()` 的分页壳：`{items,total,limit,offset}`。 */
export interface Page<T> {
  items: T[];
  total: number;
  limit: number;
  offset: number;
}

/** `{sent:true, retryAfterSeconds}` */
export interface CodeSentResult {
  sent: boolean;
  retryAfterSeconds: number;
}

/** WebSocket 下行消息。 */
export type WebSocketMessage =
  | { type: "hello"; permissionVersion: number; cursor: number; serverTime: string }
  | { type: "changes"; changes: WebChangeEntry[]; cursor: number }
  | { type: "auth_context_changed"; permissionVersion: number }
  | { type: "access_revoked"; streamerIds: number[] };
