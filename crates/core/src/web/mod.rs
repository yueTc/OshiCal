//! 多用户 Web 平台共享模型。
//!
//! 这一层只放三类东西：
//!
//! 1. 数据库行结构（`sqlx::FromRow`，snake_case，与列名一一对应）；
//! 2. 对外 DTO（`serde` camelCase，直接作为 Web API 的 `data` 返回）；
//! 3. 常量、校验函数与审计哈希链工具。
//!
//! 所有 SQL 都在 `crate::store::web_*` 模块里，这一层不碰数据库。

pub mod password;
pub mod schema;

pub use password::{
    generate_otp, generate_token, hash_password, hash_token, verify_password, verify_token_hash,
};
pub use schema::{initialize_web, WEB_SCHEMA_VERSION};

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

// ---------------------------------------------------------------------------
// 角色与状态白名单
// ---------------------------------------------------------------------------

pub const ROLE_USER: &str = "user";
pub const ROLE_ADMIN: &str = "admin";

pub const USER_STATUS_ACTIVE: &str = "active";
pub const USER_STATUS_DISABLED: &str = "disabled";
pub const USER_STATUS_DELETED: &str = "deleted";

pub const CATALOG_DRAFT: &str = "draft";
pub const CATALOG_LISTED: &str = "listed";
pub const CATALOG_UNLISTED: &str = "unlisted";
pub const CATALOG_ARCHIVED: &str = "archived";

pub const APPLICATION_PENDING: &str = "pending";
pub const APPLICATION_NEED_INFO: &str = "need_info";
pub const APPLICATION_APPROVED: &str = "approved";
pub const APPLICATION_REJECTED: &str = "rejected";
pub const APPLICATION_CANCELLED: &str = "cancelled";

pub const CODE_PURPOSE_REGISTER: &str = "register";
pub const CODE_PURPOSE_RESET: &str = "reset_password";

pub const ANNOUNCEMENT_DRAFT: &str = "draft";
pub const ANNOUNCEMENT_PUBLISHED: &str = "published";
pub const ANNOUNCEMENT_ARCHIVED: &str = "archived";

pub const FEEDBACK_NEW: &str = "new";
pub const FEEDBACK_IN_PROGRESS: &str = "in_progress";
pub const FEEDBACK_RESOLVED: &str = "resolved";
pub const FEEDBACK_REJECTED: &str = "rejected";

pub const MANAGER_SOURCE_MANUAL: &str = "manual";
pub const MANAGER_SOURCE_APPLICATION: &str = "application_approval";

pub const NOTIFICATION_FEEDBACK_REPLY: &str = "feedback_reply";
pub const NOTIFICATION_APPLICATION_UPDATE: &str = "application_update";
pub const NOTIFICATION_MANAGER_ASSIGNMENT: &str = "manager_assignment";
pub const NOTIFICATION_ACCOUNT_SECURITY: &str = "account_security";
pub const NOTIFICATION_SYSTEM: &str = "system";

/// 变更日志分层：目录/订阅/日程/申请/公告/通知/反馈/授权/账号。
pub const CHANGE_CATALOG: &str = "catalog";
pub const CHANGE_SUBSCRIPTION: &str = "subscription";
pub const CHANGE_SCHEDULE: &str = "schedule";
pub const CHANGE_APPLICATION: &str = "application";
pub const CHANGE_ANNOUNCEMENT: &str = "announcement";
pub const CHANGE_NOTIFICATION: &str = "notification";
pub const CHANGE_FEEDBACK: &str = "feedback";
pub const CHANGE_MANAGER: &str = "manager";
pub const CHANGE_ACCOUNT: &str = "account";

pub const OPERATION_UPSERT: &str = "upsert";
pub const OPERATION_DELETE: &str = "delete";

// 稳定错误码（见设计文档 §9.5）
pub const ERR_AUTH_INVALID_CREDENTIALS: &str = "AUTH_INVALID_CREDENTIALS";
pub const ERR_AUTH_SESSION_EXPIRED: &str = "AUTH_SESSION_EXPIRED";
pub const ERR_AUTH_CODE_INVALID: &str = "AUTH_CODE_INVALID";
pub const ERR_AUTH_CODE_EXPIRED: &str = "AUTH_CODE_EXPIRED";
pub const ERR_AUTH_RATE_LIMITED: &str = "AUTH_RATE_LIMITED";
pub const ERR_CAPTCHA_INVALID: &str = "CAPTCHA_INVALID";
pub const ERR_CAPTCHA_UNAVAILABLE: &str = "CAPTCHA_UNAVAILABLE";
pub const ERR_PERMISSION_DENIED: &str = "PERMISSION_DENIED";
pub const ERR_STREAMER_NOT_AVAILABLE: &str = "STREAMER_NOT_AVAILABLE";
pub const ERR_APPLICATION_DUPLICATE: &str = "STREAMER_APPLICATION_DUPLICATE";
pub const ERR_APPLICATION_INVALID_STATE: &str = "STREAMER_APPLICATION_INVALID_STATE";
pub const ERR_STREAMER_ALREADY_CATALOGED: &str = "STREAMER_ALREADY_CATALOGED";
pub const ERR_AI_CREDENTIAL_NOT_CONFIGURED: &str = "AI_CREDENTIAL_NOT_CONFIGURED";
pub const ERR_AI_CREDENTIAL_TEST_FAILED: &str = "AI_CREDENTIAL_TEST_FAILED";
pub const ERR_FEEDBACK_RATE_LIMITED: &str = "FEEDBACK_RATE_LIMITED";
pub const ERR_EMAIL_UNAVAILABLE: &str = "EMAIL_UNAVAILABLE";
pub const ERR_SETUP_CLOSED: &str = "SETUP_CLOSED";
pub const ERR_MUTATION_CONFLICT: &str = "MUTATION_CONFLICT";
pub const ERR_DEVICE_NOT_FOUND: &str = "DEVICE_NOT_FOUND";
pub const ERR_EMAIL_TAKEN: &str = "EMAIL_TAKEN";
pub const ERR_DISPLAY_NAME_INVALID: &str = "DISPLAY_NAME_INVALID";
pub const ERR_PASSWORD_TOO_WEAK: &str = "PASSWORD_TOO_WEAK";
pub const ERR_USER_NOT_FOUND: &str = "USER_NOT_FOUND";
pub const ERR_LAST_ADMIN: &str = "LAST_ADMIN_PROTECTED";
pub const ERR_SELF_PROTECTED: &str = "SELF_PROTECTED";
pub const ERR_SESSION_REQUIRED: &str = "AUTH_SESSION_REQUIRED";
pub const ERR_CSRF_INVALID: &str = "CSRF_INVALID";
pub const ERR_ORIGIN_INVALID: &str = "ORIGIN_INVALID";
pub const ERR_TICKET_NOT_FOUND: &str = "TICKET_NOT_FOUND";
pub const ERR_ANNOUNCEMENT_NOT_FOUND: &str = "ANNOUNCEMENT_NOT_FOUND";
pub const ERR_AI_CREDENTIAL_NOT_FOUND: &str = "AI_CREDENTIAL_NOT_FOUND";
pub const ERR_REVISION_CONFLICT: &str = "REVISION_CONFLICT";
pub const ERR_INVALID_STATE: &str = "INVALID_STATE";

/// 审计动作白名单（设计文档 §8.11）。
pub const AUDIT_ACTIONS: &[&str] = &[
    "auth.register",
    "auth.login",
    "auth.password_reset",
    "auth.logout",
    "auth.session_revoke",
    "auth.force_logout",
    "admin.setup",
    "admin.recover",
    "user.disable",
    "user.restore",
    "user.delete",
    "user.anonymize",
    "user.role_change",
    "streamer_application.create",
    "streamer_application.approve",
    "streamer_application.reject",
    "streamer_application.request_info",
    "streamer_application.cancel",
    "streamer_catalog.create",
    "streamer_catalog.update",
    "schedule.create",
    "schedule.update",
    "schedule.delete",
    "schedule.cancel",
    "weekly_rule.create",
    "weekly_rule.update",
    "weekly_rule.delete",
    "subscription.create",
    "subscription.update",
    "subscription.delete",
    "streamer_manager.grant",
    "streamer_manager.revoke",
    "ai_credential.create",
    "ai_credential.update",
    "ai_credential.test",
    "ai_credential.delete",
    "announcement.create",
    "announcement.publish",
    "announcement.withdraw",
    "announcement.delete",
    "feedback.create",
    "feedback.reply",
    "feedback.status",
    "bilibili.login",
    "bilibili.rotate",
    "bilibili.logout",
    "bilibili.collector_interrupt",
    "audit.access",
    "audit.export",
    "audit.verify",
];

pub fn is_known_audit_action(action: &str) -> bool {
    AUDIT_ACTIONS.contains(&action)
}

pub fn is_valid_role(role: &str) -> bool {
    matches!(role, ROLE_USER | ROLE_ADMIN)
}

pub fn is_valid_user_status(status: &str) -> bool {
    matches!(
        status,
        USER_STATUS_ACTIVE | USER_STATUS_DISABLED | USER_STATUS_DELETED
    )
}

pub fn is_valid_catalog_status(status: &str) -> bool {
    matches!(
        status,
        CATALOG_DRAFT | CATALOG_LISTED | CATALOG_UNLISTED | CATALOG_ARCHIVED
    )
}

pub fn is_valid_application_status(status: &str) -> bool {
    matches!(
        status,
        APPLICATION_PENDING
            | APPLICATION_NEED_INFO
            | APPLICATION_APPROVED
            | APPLICATION_REJECTED
            | APPLICATION_CANCELLED
    )
}

pub fn is_valid_feedback_status(status: &str) -> bool {
    matches!(
        status,
        FEEDBACK_NEW | FEEDBACK_IN_PROGRESS | FEEDBACK_RESOLVED | FEEDBACK_REJECTED
    )
}

pub fn is_valid_announcement_status(status: &str) -> bool {
    matches!(
        status,
        ANNOUNCEMENT_DRAFT | ANNOUNCEMENT_PUBLISHED | ANNOUNCEMENT_ARCHIVED
    )
}

pub fn is_valid_notification_kind(kind: &str) -> bool {
    matches!(
        kind,
        NOTIFICATION_FEEDBACK_REPLY
            | NOTIFICATION_APPLICATION_UPDATE
            | NOTIFICATION_MANAGER_ASSIGNMENT
            | NOTIFICATION_ACCOUNT_SECURITY
            | NOTIFICATION_SYSTEM
    )
}

// ---------------------------------------------------------------------------
// 通用工具
// ---------------------------------------------------------------------------

pub fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub fn sha256_hex(input: &[u8]) -> String {
    hex_lower(&Sha256::digest(input))
}

/// 邮箱规范化：`trim + lowercase`，并拒绝明显不合法的输入。
pub fn normalize_email(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 254 {
        return None;
    }
    if trimmed.chars().any(char::is_control) || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let mut parts = trimmed.split('@');
    let local = parts.next()?;
    let domain = parts.next()?;
    if parts.next().is_some() || local.is_empty() || domain.is_empty() {
        return None;
    }
    if !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

/// 密码策略：12–128 个字符（按 char 计），拒绝纯空白与控制字符。
pub fn validate_password(value: &str) -> Result<(), String> {
    let length = value.chars().count();
    if !(12..=128).contains(&length) {
        return Err("密码长度需为 12–128 个字符".to_owned());
    }
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return Err("密码不能包含控制字符或全部为空白".to_owned());
    }
    Ok(())
}

/// 设备 ID：8–64 位，允许字母数字与 `-_.:`，服务端统一校验。
pub fn is_valid_device_id(value: &str) -> bool {
    let length = value.chars().count();
    (8..=64).contains(&length)
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | ':'))
}

pub fn redact_email(email: &str) -> String {
    match email.split_once('@') {
        Some((local, domain)) => {
            let prefix: String = local.chars().take(2).collect();
            format!("{prefix}***@{domain}")
        }
        None => "***".to_owned(),
    }
}

/// API key 掩码：只保留前 4 位与后 2 位。
pub fn mask_api_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 8 {
        return "****".to_owned();
    }
    let head: String = chars.iter().take(4).collect();
    let tail: String = chars
        .iter()
        .rev()
        .take(2)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{head}****{tail}")
}

pub fn json_value(raw: Option<&str>) -> Value {
    match raw {
        Some(text) => serde_json::from_str(text).unwrap_or(Value::Null),
        None => Value::Null,
    }
}

// ---------------------------------------------------------------------------
// 数据库行结构
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WebUserRecord {
    pub id: i64,
    pub email: String,
    pub email_normalized: String,
    pub display_name: String,
    pub password_hash: String,
    pub role: String,
    pub status: String,
    pub email_verified_at: Option<String>,
    pub last_login_at: Option<String>,
    pub failed_login_count: i64,
    pub locked_until: Option<String>,
    pub disabled_at: Option<String>,
    pub deleted_at: Option<String>,
    pub anonymized_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WebSessionRecord {
    pub id: i64,
    pub user_id: i64,
    pub token_hash: String,
    pub csrf_hash: String,
    pub created_at: String,
    pub last_seen_at: Option<String>,
    pub expires_at: String,
    pub revoked_at: Option<String>,
    pub ip_hash: Option<String>,
    pub user_agent_hash: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AuthCodeRecord {
    pub id: i64,
    pub email: String,
    pub purpose: String,
    pub code_hash: String,
    pub expires_at: String,
    pub attempt_count: i64,
    pub consumed_at: Option<String>,
    pub request_ip_hash: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WebDeviceRecord {
    pub id: i64,
    pub user_id: i64,
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub app_version: String,
    pub last_seen_at: String,
    pub last_ack_seq: i64,
    pub created_at: String,
    pub revoked_at: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MutationReceiptRecord {
    pub id: i64,
    pub user_id: i64,
    pub device_id: String,
    pub mutation_id: String,
    pub entity_type: String,
    pub operation: String,
    pub request_hash: String,
    pub result_json: String,
    pub applied_at: String,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CatalogRecord {
    pub id: i64,
    pub streamer_id: i64,
    pub catalog_status: String,
    pub sort_order: i64,
    pub created_by: Option<i64>,
    pub archived_by: Option<i64>,
    pub archived_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SubscriptionRecord {
    pub id: i64,
    pub user_id: i64,
    pub streamer_id: i64,
    pub schedule_enabled: i64,
    pub live_notify_enabled: i64,
    pub live_stats_enabled: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ManagerRecord {
    pub id: i64,
    pub user_id: i64,
    pub streamer_id: i64,
    pub active: i64,
    pub source: String,
    pub application_id: Option<i64>,
    pub granted_by: i64,
    pub granted_at: String,
    pub revoked_by: Option<i64>,
    pub revoked_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ApplicationRecord {
    pub id: i64,
    pub applicant_user_id: i64,
    pub requested_mid: String,
    pub requested_name: String,
    pub requested_avatar_url: Option<String>,
    pub source_url: Option<String>,
    pub reason: String,
    pub status: String,
    pub canonical_streamer_id: Option<i64>,
    pub reviewed_by: Option<i64>,
    pub reviewed_at: Option<String>,
    pub review_message: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AnnouncementRecord {
    pub id: i64,
    pub title: String,
    pub body: String,
    pub status: String,
    pub pinned: i64,
    pub created_by: i64,
    pub updated_by: Option<i64>,
    pub published_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct NotificationRecord {
    pub id: i64,
    pub user_id: i64,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub related_type: Option<String>,
    pub related_id: Option<i64>,
    pub dedupe_key: String,
    pub read_at: Option<String>,
    pub created_at: String,
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct FeedbackTicketRecord {
    pub id: i64,
    pub user_id: i64,
    pub category: String,
    pub subject: String,
    pub body: String,
    pub status: String,
    pub priority: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct FeedbackReplyRecord {
    pub id: i64,
    pub ticket_id: i64,
    pub author_id: i64,
    pub body: String,
    pub is_admin: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AiCredentialRecord {
    pub id: i64,
    pub name: String,
    pub provider: String,
    pub base_url: String,
    pub model: String,
    /// 服务端 AES-256-GCM 密文（base64(nonce || ciphertext)），只在服务端解密。
    pub encrypted_api_key: String,
    pub key_nonce: String,
    pub key_version: i64,
    pub enabled: i64,
    pub is_default: i64,
    pub last_test_at: Option<String>,
    pub last_test_status: Option<String>,
    pub last_error: Option<String>,
    pub created_by: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AuditEventRecord {
    pub id: i64,
    pub chain_seq: i64,
    pub prev_hash: String,
    pub event_hash: String,
    pub audit_key_id: String,
    pub actor_user_id: Option<i64>,
    pub actor_device_id: Option<String>,
    pub actor_role: String,
    pub action: String,
    pub entity_type: String,
    pub entity_id: Option<String>,
    pub streamer_id: Option<i64>,
    pub schedule_id: Option<i64>,
    pub application_id: Option<i64>,
    pub before_json: Option<String>,
    pub after_json: Option<String>,
    pub request_id: Option<String>,
    pub ip_hash: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WebChangeRecord {
    pub seq: i64,
    pub kind: String,
    pub entity_type: String,
    pub entity_id: String,
    pub operation: String,
    pub streamer_id: Option<i64>,
    pub user_id: Option<i64>,
    pub requires_subscription: i64,
    pub payload_json: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AuditCheckpointRecord {
    pub id: i64,
    pub chain_seq: i64,
    pub event_hash: String,
    pub signature: String,
    pub key_id: String,
    pub created_at: String,
}

// ---------------------------------------------------------------------------
// 输入结构
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct NewWebUser {
    pub email: String,
    pub email_normalized: String,
    pub display_name: String,
    pub password_hash: String,
    pub role: String,
    pub status: String,
    pub email_verified_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct NewWebSession {
    pub user_id: i64,
    pub token_hash: String,
    pub csrf_hash: String,
    pub created_at: String,
    pub expires_at: String,
    pub ip_hash: Option<String>,
    pub user_agent_hash: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewAuthCode {
    pub email: String,
    pub purpose: String,
    pub code_hash: String,
    pub expires_at: String,
    pub request_ip_hash: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct NewWebDevice {
    pub user_id: i64,
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub app_version: String,
    pub last_seen_at: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct NewApplication {
    pub applicant_user_id: i64,
    pub requested_mid: String,
    pub requested_name: String,
    pub requested_avatar_url: Option<String>,
    pub source_url: Option<String>,
    pub reason: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default)]
pub struct WebUserFilter {
    pub query: Option<String>,
    pub role: Option<String>,
    pub status: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ApplicationFilter {
    pub status: Option<String>,
    pub applicant_user_id: Option<i64>,
    pub query: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct AuditFilter {
    pub action: Option<String>,
    pub actor_user_id: Option<i64>,
    pub entity_type: Option<String>,
    pub entity_id: Option<String>,
    pub streamer_id: Option<i64>,
    pub before_seq: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct FeedbackFilter {
    pub status: Option<String>,
    pub user_id: Option<i64>,
}

/// 新增变更日志行的入参。
#[derive(Debug, Clone)]
pub struct NewChangeEntry {
    pub kind: String,
    pub entity_type: String,
    pub entity_id: String,
    pub operation: String,
    pub streamer_id: Option<i64>,
    pub user_id: Option<i64>,
    pub requires_subscription: bool,
    pub payload_json: Option<String>,
}

impl NewChangeEntry {
    pub fn upsert(
        kind: &str,
        entity_type: &str,
        entity_id: impl Into<String>,
        payload: Value,
    ) -> Self {
        Self {
            kind: kind.to_owned(),
            entity_type: entity_type.to_owned(),
            entity_id: entity_id.into(),
            operation: OPERATION_UPSERT.to_owned(),
            streamer_id: None,
            user_id: None,
            requires_subscription: false,
            payload_json: Some(payload.to_string()),
        }
    }

    pub fn delete(kind: &str, entity_type: &str, entity_id: impl Into<String>) -> Self {
        Self {
            kind: kind.to_owned(),
            entity_type: entity_type.to_owned(),
            entity_id: entity_id.into(),
            operation: OPERATION_DELETE.to_owned(),
            streamer_id: None,
            user_id: None,
            requires_subscription: false,
            payload_json: None,
        }
    }

    pub fn for_streamer(mut self, streamer_id: i64) -> Self {
        self.streamer_id = Some(streamer_id);
        self
    }

    pub fn for_user(mut self, user_id: i64) -> Self {
        self.user_id = Some(user_id);
        self
    }

    pub fn requires_subscription(mut self, value: bool) -> Self {
        self.requires_subscription = value;
        self
    }
}

/// 发起一次写操作的操作者身份。
///
/// 由 server 侧的会话中间件构造，贯穿「权限校验 → 写入 → 变更日志 → 审计」。
#[derive(Debug, Clone)]
pub struct WebActor {
    pub user_id: i64,
    pub device_id: Option<String>,
    pub role: String,
    pub ip_hash: Option<String>,
    pub request_id: Option<String>,
}

impl WebActor {
    pub fn new(user_id: i64, role: impl Into<String>) -> Self {
        Self {
            user_id,
            device_id: None,
            role: role.into(),
            ip_hash: None,
            request_id: None,
        }
    }

    pub fn is_admin(&self) -> bool {
        self.role == ROLE_ADMIN
    }

    /// 构造一条审计入参；`created_at` 由这里统一取当前时间。
    pub fn audit_input(
        &self,
        action: &str,
        entity_type: &str,
        entity_id: impl Into<Option<String>>,
    ) -> AuditEventInput {
        AuditEventInput {
            actor_user_id: Some(self.user_id),
            actor_device_id: self.device_id.clone(),
            actor_role: self.role.clone(),
            action: action.to_owned(),
            entity_type: entity_type.to_owned(),
            entity_id: entity_id.into(),
            streamer_id: None,
            schedule_id: None,
            application_id: None,
            before_json: None,
            after_json: None,
            request_id: self.request_id.clone(),
            ip_hash: self.ip_hash.clone(),
            created_at: now_rfc3339(),
        }
    }
}

/// 幂等写键：客户端生成的 `mutationId` + 设备 + 请求指纹。
#[derive(Debug, Clone)]
pub struct MutationKey {
    pub mutation_id: String,
    pub device_id: String,
    pub request_hash: String,
}

/// 订阅偏好的局部更新。
#[derive(Debug, Clone, Default)]
pub struct SubscriptionPatch {
    pub schedule_enabled: Option<bool>,
    pub live_notify_enabled: Option<bool>,
    pub live_stats_enabled: Option<bool>,
    pub sort_order: Option<i64>,
    /// 客户端持有的 `revision`；给出时必须与服务端一致。
    pub revision: Option<i64>,
}

/// 新增站内通知的入参。
#[derive(Debug, Clone)]
pub struct NewNotification {
    pub user_id: i64,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub related_type: Option<String>,
    pub related_id: Option<i64>,
    pub dedupe_key: String,
    pub created_at: String,
    pub expires_at: Option<String>,
}

// ---------------------------------------------------------------------------
// 审计哈希链
// ---------------------------------------------------------------------------

pub const AUDIT_GENESIS_HASH: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Clone)]
pub struct AuditKey {
    pub key_id: String,
    key: Vec<u8>,
}

impl std::fmt::Debug for AuditKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AuditKey")
            .field("key_id", &self.key_id)
            .field("key", &"[redacted]")
            .finish()
    }
}

impl AuditKey {
    pub fn new(key_id: impl Into<String>, key: Vec<u8>) -> Self {
        Self {
            key_id: key_id.into(),
            key,
        }
    }

    /// 审计事件哈希：`HMAC-SHA256(key, prev_hash || "\n" || canonical)`。
    pub fn hash(&self, prev_hash: &str, canonical: &str) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).expect("HMAC 接受任意长度密钥");
        mac.update(prev_hash.as_bytes());
        mac.update(b"\n");
        mac.update(canonical.as_bytes());
        hex_lower(&mac.finalize().into_bytes())
    }
}

#[derive(Debug, Clone, Default)]
pub struct AuditEventInput {
    pub actor_user_id: Option<i64>,
    pub actor_device_id: Option<String>,
    pub actor_role: String,
    pub action: String,
    pub entity_type: String,
    pub entity_id: Option<String>,
    pub streamer_id: Option<i64>,
    pub schedule_id: Option<i64>,
    pub application_id: Option<i64>,
    pub before_json: Option<String>,
    pub after_json: Option<String>,
    pub request_id: Option<String>,
    pub ip_hash: Option<String>,
    pub created_at: String,
}

fn canonical_opt(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or("")
}

fn canonical_num(value: Option<i64>) -> String {
    value.map(|value| value.to_string()).unwrap_or_default()
}

/// 规范化审计正文；字段顺序固定，换行分隔，`created_at` 参与哈希。
pub fn audit_canonical(chain_seq: i64, input: &AuditEventInput) -> String {
    [
        "v1".to_owned(),
        chain_seq.to_string(),
        canonical_num(input.actor_user_id),
        canonical_opt(&input.actor_device_id).to_owned(),
        input.actor_role.clone(),
        input.action.clone(),
        input.entity_type.clone(),
        canonical_opt(&input.entity_id).to_owned(),
        canonical_num(input.streamer_id),
        canonical_num(input.schedule_id),
        canonical_num(input.application_id),
        canonical_opt(&input.before_json).to_owned(),
        canonical_opt(&input.after_json).to_owned(),
        canonical_opt(&input.request_id).to_owned(),
        canonical_opt(&input.ip_hash).to_owned(),
        input.created_at.clone(),
    ]
    .join("\n")
}

/// 便于测试与校验：从记录重算哈希。
pub fn audit_recompute(key: &AuditKey, record: &AuditEventRecord) -> String {
    let input = AuditEventInput {
        actor_user_id: record.actor_user_id,
        actor_device_id: record.actor_device_id.clone(),
        actor_role: record.actor_role.clone(),
        action: record.action.clone(),
        entity_type: record.entity_type.clone(),
        entity_id: record.entity_id.clone(),
        streamer_id: record.streamer_id,
        schedule_id: record.schedule_id,
        application_id: record.application_id,
        before_json: record.before_json.clone(),
        after_json: record.after_json.clone(),
        request_id: record.request_id.clone(),
        ip_hash: record.ip_hash.clone(),
        created_at: record.created_at.clone(),
    };
    key.hash(
        &record.prev_hash,
        &audit_canonical(record.chain_seq, &input),
    )
}

// ---------------------------------------------------------------------------
// 对外 DTO
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebUserView {
    pub id: i64,
    pub email: String,
    pub display_name: String,
    pub role: String,
    pub status: String,
    pub email_verified_at: Option<String>,
    pub last_login_at: Option<String>,
    pub disabled_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub subscription_count: i64,
    #[serde(default)]
    pub managed_streamer_count: i64,
    #[serde(default)]
    pub open_application_count: i64,
}

impl WebUserView {
    pub fn from_record(record: &WebUserRecord) -> Self {
        Self {
            id: record.id,
            email: record.email.clone(),
            display_name: record.display_name.clone(),
            role: record.role.clone(),
            status: record.status.clone(),
            email_verified_at: record.email_verified_at.clone(),
            last_login_at: record.last_login_at.clone(),
            disabled_at: record.disabled_at.clone(),
            created_at: record.created_at.clone(),
            updated_at: record.updated_at.clone(),
            subscription_count: 0,
            managed_streamer_count: 0,
            open_application_count: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSessionView {
    pub session_id: i64,
    pub user: WebUserView,
    pub csrf_token: String,
    pub permission_version: i64,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEntryView {
    pub streamer_id: i64,
    pub mid: String,
    pub name: String,
    pub avatar_url: String,
    pub room_id: Option<String>,
    pub live_url: Option<String>,
    pub catalog_status: String,
    pub sort_order: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionView {
    pub streamer_id: i64,
    pub mid: String,
    pub name: String,
    pub avatar_url: String,
    pub room_id: Option<String>,
    pub live_url: Option<String>,
    pub catalog_status: String,
    pub schedule_enabled: bool,
    pub live_notify_enabled: bool,
    pub live_stats_enabled: bool,
    pub sort_order: i64,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedStreamerView {
    pub streamer_id: i64,
    pub mid: String,
    pub name: String,
    pub avatar_url: String,
    pub active: bool,
    pub source: String,
    pub granted_at: String,
    pub revoked_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerView {
    pub user_id: i64,
    pub email: String,
    pub display_name: String,
    pub active: bool,
    pub source: String,
    pub granted_at: String,
    pub revoked_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationView {
    pub id: i64,
    pub applicant_user_id: i64,
    #[serde(default)]
    pub applicant_email: Option<String>,
    #[serde(default)]
    pub applicant_display_name: Option<String>,
    pub requested_mid: String,
    pub requested_name: String,
    pub requested_avatar_url: Option<String>,
    pub source_url: Option<String>,
    pub reason: String,
    pub status: String,
    pub canonical_streamer_id: Option<i64>,
    pub reviewed_by: Option<i64>,
    pub reviewed_at: Option<String>,
    pub review_message: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl ApplicationView {
    pub fn from_record(record: &ApplicationRecord) -> Self {
        Self {
            id: record.id,
            applicant_user_id: record.applicant_user_id,
            applicant_email: None,
            applicant_display_name: None,
            requested_mid: record.requested_mid.clone(),
            requested_name: record.requested_name.clone(),
            requested_avatar_url: record.requested_avatar_url.clone(),
            source_url: record.source_url.clone(),
            reason: record.reason.clone(),
            status: record.status.clone(),
            canonical_streamer_id: record.canonical_streamer_id,
            reviewed_by: record.reviewed_by,
            reviewed_at: record.reviewed_at.clone(),
            review_message: record.review_message.clone(),
            created_at: record.created_at.clone(),
            updated_at: record.updated_at.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnouncementView {
    pub id: i64,
    pub title: String,
    pub body: String,
    pub status: String,
    pub pinned: bool,
    pub published_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub read_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationView {
    pub id: i64,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub related_type: Option<String>,
    pub related_id: Option<i64>,
    pub read_at: Option<String>,
    pub created_at: String,
    pub expires_at: Option<String>,
}

impl NotificationView {
    pub fn from_record(record: &NotificationRecord) -> Self {
        Self {
            id: record.id,
            kind: record.kind.clone(),
            title: record.title.clone(),
            body: record.body.clone(),
            related_type: record.related_type.clone(),
            related_id: record.related_id,
            read_at: record.read_at.clone(),
            created_at: record.created_at.clone(),
            expires_at: record.expires_at.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackReplyView {
    pub id: i64,
    pub ticket_id: i64,
    pub author_id: i64,
    #[serde(default)]
    pub author_display_name: Option<String>,
    pub body: String,
    pub is_admin: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackTicketView {
    pub id: i64,
    pub user_id: i64,
    #[serde(default)]
    pub user_email: Option<String>,
    pub category: String,
    pub subject: String,
    pub body: String,
    pub status: String,
    pub priority: i64,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub replies: Vec<FeedbackReplyView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiCredentialView {
    pub id: i64,
    pub name: String,
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub api_key_masked: String,
    pub key_version: i64,
    pub enabled: bool,
    pub is_default: bool,
    pub last_test_at: Option<String>,
    pub last_test_status: Option<String>,
    pub last_error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEventView {
    pub id: i64,
    pub chain_seq: i64,
    pub event_hash: String,
    pub prev_hash: String,
    pub audit_key_id: String,
    pub actor_user_id: Option<i64>,
    #[serde(default)]
    pub actor_email: Option<String>,
    pub actor_role: String,
    pub action: String,
    pub entity_type: String,
    pub entity_id: Option<String>,
    pub streamer_id: Option<i64>,
    pub schedule_id: Option<i64>,
    pub application_id: Option<i64>,
    pub before_json: Value,
    pub after_json: Value,
    pub request_id: Option<String>,
    pub created_at: String,
}

impl AuditEventView {
    pub fn from_record(record: &AuditEventRecord) -> Self {
        Self {
            id: record.id,
            chain_seq: record.chain_seq,
            event_hash: record.event_hash.clone(),
            prev_hash: record.prev_hash.clone(),
            audit_key_id: record.audit_key_id.clone(),
            actor_user_id: record.actor_user_id,
            actor_email: None,
            actor_role: record.actor_role.clone(),
            action: record.action.clone(),
            entity_type: record.entity_type.clone(),
            entity_id: record.entity_id.clone(),
            streamer_id: record.streamer_id,
            schedule_id: record.schedule_id,
            application_id: record.application_id,
            before_json: json_value(record.before_json.as_deref()),
            after_json: json_value(record.after_json.as_deref()),
            request_id: record.request_id.clone(),
            created_at: record.created_at.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityItem {
    /// `notification` | `audit` | `application`
    pub kind: String,
    pub title: String,
    pub body: String,
    pub created_at: String,
    pub related_type: Option<String>,
    pub related_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionSnapshot {
    pub permission_version: i64,
    pub managed_streamer_ids: Vec<i64>,
    pub subscribed_streamer_ids: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebChangeEntry {
    pub seq: i64,
    pub kind: String,
    pub entity_type: String,
    pub entity_id: String,
    pub operation: String,
    pub payload: Value,
    pub created_at: String,
}

impl WebChangeEntry {
    pub fn from_record(record: &WebChangeRecord) -> Self {
        Self {
            seq: record.seq,
            kind: record.kind.clone(),
            entity_type: record.entity_type.clone(),
            entity_id: record.entity_id.clone(),
            operation: record.operation.clone(),
            payload: json_value(record.payload_json.as_deref()),
            created_at: record.created_at.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebChangesPage {
    pub cursor: i64,
    pub latest_seq: i64,
    pub has_more: bool,
    pub reset_required: bool,
    pub changes: Vec<WebChangeEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebBootstrap {
    pub cursor: i64,
    pub latest_seq: i64,
    pub permission_version: i64,
    pub user: WebUserView,
    pub catalog: Vec<CatalogEntryView>,
    pub subscriptions: Vec<SubscriptionView>,
    pub managed_streamers: Vec<ManagedStreamerView>,
    pub schedules: Vec<crate::models::Schedule>,
    pub weekly_rules: Vec<crate::models::WeeklyScheduleRule>,
    pub announcements: Vec<AnnouncementView>,
    pub notifications: Vec<NotificationView>,
    pub unread_announcement_count: i64,
    pub unread_notification_count: i64,
    pub server_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutationReceipt {
    pub mutation_id: String,
    pub entity_type: String,
    pub operation: String,
    pub result: Value,
    pub applied_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupStatus {
    pub setup_open: bool,
    pub admin_exists: bool,
    pub token_configured: bool,
    pub server_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicAuthConfig {
    pub captcha_provider: String,
    pub captcha_site_key: Option<String>,
    pub registration_enabled: bool,
    pub password_min_length: usize,
    pub password_max_length: usize,
    pub setup_open: bool,
    pub server_time: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_normalization_is_strict() {
        assert_eq!(
            normalize_email("  User@Example.COM ").as_deref(),
            Some("user@example.com")
        );
        assert_eq!(normalize_email("user@example"), None);
        assert_eq!(normalize_email("user@@example.com"), None);
        assert_eq!(normalize_email("user name@example.com"), None);
    }

    #[test]
    fn password_policy_bounds() {
        assert!(validate_password("12345678901").is_err());
        assert!(validate_password("123456789012").is_ok());
        assert!(validate_password(&"a".repeat(129)).is_err());
    }

    #[test]
    fn device_ids_are_validated() {
        assert!(is_valid_device_id("web-abcdef12"));
        assert!(!is_valid_device_id("short"));
        assert!(!is_valid_device_id("web abcdef12"));
    }

    #[test]
    fn audit_chain_is_deterministic_and_key_bound() {
        let key = AuditKey::new("test-1", b"fixture".to_vec());
        let input = AuditEventInput {
            actor_user_id: Some(7),
            actor_role: ROLE_ADMIN.to_owned(),
            action: "user.disable".to_owned(),
            entity_type: "user".to_owned(),
            entity_id: Some("9".to_owned()),
            created_at: "2026-01-01T00:00:00+00:00".to_owned(),
            ..Default::default()
        };
        let canonical = audit_canonical(1, &input);
        let first = key.hash(AUDIT_GENESIS_HASH, &canonical);
        let second = key.hash(AUDIT_GENESIS_HASH, &canonical);
        assert_eq!(first, second);
        assert_eq!(first.len(), 64);
        let other = AuditKey::new("test-1", b"other".to_vec());
        assert_ne!(first, other.hash(AUDIT_GENESIS_HASH, &canonical));
    }

    #[test]
    fn api_keys_are_masked() {
        assert_eq!(mask_api_key("sk-abcdefghijklmn"), "sk-a****mn");
        assert_eq!(mask_api_key("short"), "****");
    }
}
