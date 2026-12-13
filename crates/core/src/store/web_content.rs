//! 多用户 Web 端「内容侧」存储层：公告、站内通知、反馈工单、AI 凭据、我的动态。
//!
//! 职责边界：
//! - 本模块只写 SQL 与事务边界，不做 HTTP 层判断（谁能看什么由 server 侧决定，
//!   store 只按传入的 `user_id` / `include_unpublished` 过滤）；
//! - 「改业务表 + 记变更日志 + 写审计 + 发通知」必须在同一个 `BEGIN IMMEDIATE`
//!   事务里完成，复用 `crate::store::web_tx` 的共享写操作，保证审计链 `chain_seq`
//!   严格递增、通知去重不重放；
//! - 领域错误统一 `AppError::External { code, message }`，`code` 取自
//!   `crate::web::ERR_*`，由 server 侧映射 HTTP 状态；缺参/空串一类入参问题用
//!   `AppError::validation`；
//! - 时间统一 `crate::web::now_rfc3339()`，时间列一律按 RFC3339 文本比较；
//! - AI 凭据只存密文，加解密与脱敏（`crate::web::mask_api_key`）都在 server 侧。
//!
//! 写入点清单（改动这里时同步维护）：
//! - `create_announcement`：变更 `CHANGE_ANNOUNCEMENT` + 审计 `announcement.publish`
//!   （契约规定草稿创建也记这个动作，`after_json` 里带 `{"status":"draft"}`）；
//! - `update_announcement`：变更 + 审计 `announcement.publish`（白名单没有
//!   `announcement.update`，编辑按 publish 记，见交付说明的存疑点）；
//! - `set_announcement_status`：`published` → `announcement.publish`，其余（含
//!   `archived`）→ `announcement.withdraw`；
//! - `delete_announcement`：变更 `OPERATION_DELETE` + 审计 `announcement.withdraw`
//!   （`announcement_reads` 靠外键 `ON DELETE CASCADE` 清理）；
//! - `create_feedback_ticket`：变更 `CHANGE_FEEDBACK`（`user_id=Some`）+ 审计
//!   `feedback.reply`（契约规定创建工单复用该动作，`after_json` 带 `{"status":"new"}`）；
//! - `add_feedback_reply`：变更 + 审计 `feedback.reply`；管理员回复时给工单作者发
//!   `kind=feedback_reply` 通知，`dedupe_key=fb:{ticket_id}:{reply_id}`；
//! - `set_feedback_status`：变更 + 审计 `feedback.status`，并给工单作者发通知，
//!   `dedupe_key=fb:{ticket_id}:status:{status}`（重复设置同一状态天然去重）；
//! - `create_ai_credential` / `update_ai_credential`：审计 `ai_credential.create` /
//!   `ai_credential.update`，`after_json` 不含任何密文；
//! - `delete_ai_credential`：审计 `ai_credential.update`，`after_json` 为
//!   `{"deleted":true}`（契约指定的复用动作）；
//! - `record_ai_credential_test`：只写测试结果，**不写审计**（连通性测试不是管理动作）；
//! - 已读标记（公告 / 通知）不写审计、不写变更日志：已读是高频个人状态。

use serde_json::{json, Value};
use sqlx::SqliteConnection;

use super::web_tx::{append_audit, append_notification, append_web_change, begin_immediate};
use super::SqliteStore;
use crate::error::{AppError, AppResult};
use crate::web::{
    is_valid_announcement_status, is_valid_feedback_status, now_rfc3339, ActivityItem,
    AiCredentialRecord, AnnouncementRecord, AnnouncementView, AuditKey, FeedbackFilter,
    FeedbackReplyView, FeedbackTicketRecord, FeedbackTicketView, NewChangeEntry, NewNotification,
    NotificationRecord, NotificationView, WebActor, ANNOUNCEMENT_DRAFT, ANNOUNCEMENT_PUBLISHED,
    CHANGE_ANNOUNCEMENT, CHANGE_FEEDBACK, ERR_AI_CREDENTIAL_NOT_FOUND, ERR_ANNOUNCEMENT_NOT_FOUND,
    ERR_INVALID_STATE, ERR_TICKET_NOT_FOUND, FEEDBACK_IN_PROGRESS, FEEDBACK_NEW,
    NOTIFICATION_FEEDBACK_REPLY,
};

// ---------------------------------------------------------------------------
// 入参结构
// ---------------------------------------------------------------------------

/// 新增 AI 凭据的入参。
///
/// `encrypted_api_key` / `key_nonce` 由 server 侧 `SecretVault` 加密后传入，
/// store 只落库，不接触明文。契约固定了字段集合：**没有** `enabled` / `is_default`，
/// 因此新建的凭据一律 `enabled=1`、`is_default=0`、`key_version=1`，
/// 想要「设为默认」必须再走一次 `update_ai_credential`（同事务内先清空旧默认值）。
#[derive(Debug, Clone)]
pub struct NewAiCredential {
    pub name: String,
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub encrypted_api_key: String,
    pub key_nonce: String,
    pub created_by: i64,
}

/// AI 凭据局部更新：`None` 表示该列保持原值。
#[derive(Debug, Clone, Default)]
pub struct AiCredentialPatch {
    pub name: Option<String>,
    pub provider: Option<String>,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub encrypted_api_key: Option<String>,
    pub key_nonce: Option<String>,
    pub enabled: Option<bool>,
    pub is_default: Option<bool>,
}

// ---------------------------------------------------------------------------
// 行结构（私有）：字段名与 `crate::web` 的记录一致，多出来的列来自 JOIN
// ---------------------------------------------------------------------------

/// 公告列表行：`AnnouncementRecord` 的全部列 + 当前用户已读时间。
#[derive(Debug, Clone, sqlx::FromRow)]
struct AnnouncementRow {
    id: i64,
    title: String,
    body: String,
    status: String,
    pinned: i64,
    published_at: Option<String>,
    created_at: String,
    updated_at: String,
    read_at: Option<String>,
}

impl AnnouncementRow {
    fn into_view(self) -> AnnouncementView {
        AnnouncementView {
            id: self.id,
            title: self.title,
            body: self.body,
            status: self.status,
            pinned: self.pinned != 0,
            published_at: self.published_at,
            created_at: self.created_at,
            updated_at: self.updated_at,
            read_at: self.read_at,
        }
    }
}

/// 反馈工单行：`FeedbackTicketRecord` 的全部列 + 提交者邮箱。
#[derive(Debug, Clone, sqlx::FromRow)]
struct FeedbackTicketRow {
    id: i64,
    user_id: i64,
    user_email: Option<String>,
    category: String,
    subject: String,
    body: String,
    status: String,
    priority: i64,
    created_at: String,
    updated_at: String,
}

impl FeedbackTicketRow {
    fn into_view(self, replies: Vec<FeedbackReplyView>) -> FeedbackTicketView {
        FeedbackTicketView {
            id: self.id,
            user_id: self.user_id,
            user_email: self.user_email,
            category: self.category,
            subject: self.subject,
            body: self.body,
            status: self.status,
            priority: self.priority,
            created_at: self.created_at,
            updated_at: self.updated_at,
            replies,
        }
    }
}

/// 反馈回复行：`FeedbackReplyRecord` 的全部列 + 作者显示名。
#[derive(Debug, Clone, sqlx::FromRow)]
struct FeedbackReplyRow {
    id: i64,
    ticket_id: i64,
    author_id: i64,
    author_display_name: Option<String>,
    body: String,
    is_admin: i64,
    created_at: String,
}

impl FeedbackReplyRow {
    fn into_view(self) -> FeedbackReplyView {
        FeedbackReplyView {
            id: self.id,
            ticket_id: self.ticket_id,
            author_id: self.author_id,
            author_display_name: self.author_display_name,
            body: self.body,
            is_admin: self.is_admin != 0,
            created_at: self.created_at,
        }
    }
}

/// 动态聚合：本人通知行。
#[derive(Debug, Clone, sqlx::FromRow)]
struct ActivityNotificationRow {
    title: String,
    body: String,
    related_type: Option<String>,
    related_id: Option<i64>,
    created_at: String,
}

/// 动态聚合：本人审计事件行。
#[derive(Debug, Clone, sqlx::FromRow)]
struct ActivityAuditRow {
    action: String,
    entity_type: String,
    entity_id: Option<String>,
    created_at: String,
}

/// 动态聚合：本人申请单行。
#[derive(Debug, Clone, sqlx::FromRow)]
struct ActivityApplicationRow {
    id: i64,
    requested_name: String,
    requested_mid: String,
    status: String,
    created_at: String,
}

// ---------------------------------------------------------------------------
// 共享 SQL 片段
// ---------------------------------------------------------------------------

const SELECT_ANNOUNCEMENT: &str =
    "SELECT id, title, body, status, pinned, created_by, updated_by, \
     published_at, created_at, updated_at FROM announcements WHERE id = ?1";

const SELECT_FEEDBACK_TICKET: &str = "SELECT id, user_id, category, subject, body, status, \
     priority, created_at, updated_at FROM feedback_tickets WHERE id = ?1";

const SELECT_AI_CREDENTIAL: &str = "SELECT id, name, provider, base_url, model, \
     encrypted_api_key, key_nonce, key_version, enabled, is_default, last_test_at, \
     last_test_status, last_error, created_by, created_at, updated_at \
     FROM ai_credentials WHERE id = ?1";

// ---------------------------------------------------------------------------
// 小工具
// ---------------------------------------------------------------------------

/// 领域错误：`code` 取 `crate::web::ERR_*`，`message` 给前端提示与日志。
fn domain_error(code: &str, message: impl Into<String>) -> AppError {
    AppError::External {
        code: code.to_owned(),
        message: message.into(),
    }
}

/// 必填文本：trim 后非空且不超过字符上限，返回规范化后的值。
fn require_text(value: &str, field: &str, max_chars: usize) -> AppResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(AppError::validation(format!("{field}不能为空")));
    }
    if trimmed.chars().count() > max_chars {
        return Err(AppError::validation(format!(
            "{field}长度不能超过 {max_chars} 个字符"
        )));
    }
    Ok(trimmed.to_owned())
}

/// 可选文本：`Some("  ")` 视为非法（明确要改却给了空值），`None` 表示不修改。
fn optional_text(value: Option<&str>, field: &str, max_chars: usize) -> AppResult<Option<String>> {
    match value {
        Some(raw) => Ok(Some(require_text(raw, field, max_chars)?)),
        None => Ok(None),
    }
}

/// 通知摘要：按字符截断，避免把完整正文/回复复制进通知行。
fn excerpt(text: &str, max_chars: usize) -> String {
    let cleaned = text.trim();
    if cleaned.chars().count() <= max_chars {
        return cleaned.to_owned();
    }
    let mut out: String = cleaned.chars().take(max_chars).collect();
    out.push('…');
    out
}

/// 写一条内容侧审计事件；`before` / `after` 必须是已脱敏的 JSON（不得含密文）。
///
/// 参数虽多，但都是「谁 + 改了什么 + 改成什么」的审计必需项；拆成结构体会让每个
/// 调用点都多写一层包装，故保留平铺签名并显式豁免参数个数检查。
#[allow(clippy::too_many_arguments)]
async fn push_audit(
    conn: &mut SqliteConnection,
    audit: &AuditKey,
    actor: &WebActor,
    action: &str,
    entity_type: &str,
    entity_id: i64,
    before: Option<Value>,
    after: Option<Value>,
) -> AppResult<()> {
    let mut input = actor.audit_input(action, entity_type, entity_id.to_string());
    input.before_json = before.map(|value| value.to_string());
    input.after_json = after.map(|value| value.to_string());
    append_audit(conn, audit, &input).await?;
    Ok(())
}

fn announcement_view_from_record(record: AnnouncementRecord) -> AnnouncementView {
    AnnouncementView {
        id: record.id,
        title: record.title,
        body: record.body,
        status: record.status,
        pinned: record.pinned != 0,
        published_at: record.published_at,
        created_at: record.created_at,
        updated_at: record.updated_at,
        read_at: None,
    }
}

/// 公告变更载荷：`web_changes.payload_json`，前端据此刷新公告列表。
fn announcement_payload(record: &AnnouncementRecord) -> Value {
    json!({
        "id": record.id,
        "title": record.title,
        "status": record.status,
        "pinned": record.pinned != 0,
        "publishedAt": record.published_at,
        "createdAt": record.created_at,
        "updatedAt": record.updated_at,
    })
}

/// 反馈工单变更载荷（不含正文，避免变更流扩散敏感内容）。
fn feedback_payload(record: &FeedbackTicketRecord) -> Value {
    json!({
        "id": record.id,
        "status": record.status,
        "priority": record.priority,
        "updatedAt": record.updated_at,
    })
}

/// AI 凭据审计/日志载荷：**只含元信息与状态，不含密文/nonce**。
fn ai_credential_payload(record: &AiCredentialRecord) -> Value {
    json!({
        "id": record.id,
        "name": record.name,
        "provider": record.provider,
        "baseUrl": record.base_url,
        "model": record.model,
        "keyVersion": record.key_version,
        "enabled": record.enabled != 0,
        "isDefault": record.is_default != 0,
        "lastTestStatus": record.last_test_status,
        "updatedAt": record.updated_at,
    })
}

/// 反馈状态中文标签，用于通知标题与动态正文。
fn feedback_status_label(status: &str) -> &'static str {
    match status {
        FEEDBACK_NEW => "待处理",
        FEEDBACK_IN_PROGRESS => "处理中",
        crate::web::FEEDBACK_RESOLVED => "已解决",
        crate::web::FEEDBACK_REJECTED => "已驳回",
        _ => "状态更新",
    }
}

/// 申请状态中文标签。
fn application_status_label(status: &str) -> &'static str {
    use crate::web::{
        APPLICATION_APPROVED, APPLICATION_CANCELLED, APPLICATION_NEED_INFO, APPLICATION_PENDING,
        APPLICATION_REJECTED,
    };
    match status {
        APPLICATION_PENDING => "待审核",
        APPLICATION_NEED_INFO => "待补充资料",
        APPLICATION_APPROVED => "已通过",
        APPLICATION_REJECTED => "已驳回",
        APPLICATION_CANCELLED => "已撤销",
        _ => "状态更新",
    }
}

/// 审计动作 → 中文标题；未登记的中文映射时原样输出动作名（不做静默丢弃）。
fn audit_action_title(action: &str) -> String {
    let title = match action {
        "auth.register" => "注册账号",
        "auth.login" => "登录",
        "auth.password_reset" => "重置密码",
        "auth.logout" => "退出登录",
        "auth.session_revoke" => "撤销会话",
        "auth.force_logout" => "强制下线",
        "admin.setup" => "初始化管理员",
        "admin.recover" => "恢复管理员",
        "user.disable" => "禁用账号",
        "user.restore" => "恢复账号",
        "user.delete" => "删除账号",
        "user.anonymize" => "匿名化账号",
        "user.role_change" => "变更账号角色",
        "streamer_application.create" => "提交主播申请",
        "streamer_application.approve" => "通过主播申请",
        "streamer_application.reject" => "驳回主播申请",
        "streamer_application.request_info" => "要求补充申请资料",
        "streamer_application.cancel" => "撤销主播申请",
        "streamer_catalog.create" => "上架主播",
        "streamer_catalog.update" => "更新主播目录",
        "schedule.create" => "创建日程",
        "schedule.update" => "更新日程",
        "schedule.delete" => "删除日程",
        "schedule.cancel" => "取消日程",
        "weekly_rule.create" => "创建每周规则",
        "weekly_rule.update" => "更新每周规则",
        "weekly_rule.delete" => "删除每周规则",
        "subscription.create" => "新增订阅",
        "subscription.update" => "调整订阅",
        "subscription.delete" => "取消订阅",
        "streamer_manager.grant" => "授予维护权限",
        "streamer_manager.revoke" => "撤销维护权限",
        "ai_credential.create" => "新增 AI 凭据",
        "ai_credential.update" => "更新 AI 凭据",
        "ai_credential.delete" => "删除 AI 凭据",
        "ai_credential.test" => "测试 AI 凭据",
        "announcement.create" => "创建公告",
        "announcement.publish" => "发布公告",
        "announcement.withdraw" => "撤回公告",
        "announcement.delete" => "删除公告",
        "feedback.create" => "提交反馈",
        "feedback.reply" => "回复反馈",
        "feedback.status" => "更新反馈状态",
        "bilibili.login" => "绑定 B 站账号",
        "bilibili.rotate" => "刷新 B 站凭据",
        "bilibili.logout" => "解绑 B 站账号",
        "bilibili.collector_interrupt" => "中断采集",
        "audit.access" => "查看审计日志",
        "audit.export" => "导出审计日志",
        "audit.verify" => "校验审计链",
        _ => return action.to_owned(),
    };
    title.to_owned()
}

/// 审计实体类型 → 中文标签；未登记时原样输出。
fn entity_type_label(entity_type: &str) -> &str {
    match entity_type {
        "announcement" => "公告",
        "feedback_ticket" => "反馈工单",
        "ai_credential" => "AI 凭据",
        "streamer_application" => "主播申请",
        "streamer_catalog" | "streamer" => "主播",
        "schedule" => "日程",
        "weekly_rule" => "每周规则",
        "subscription" => "订阅",
        "web_user" | "user" => "账号",
        "bilibili_account" => "B 站账号",
        "audit" => "审计",
        other => other,
    }
}

/// 审计事件的动态正文：`实体 #id`，无 entity_id 时只输出实体标签。
fn audit_activity_body(entity_type: &str, entity_id: Option<&str>) -> String {
    let label = entity_type_label(entity_type);
    match entity_id {
        Some(value) if !value.is_empty() => format!("{label} #{value}"),
        _ => label.to_owned(),
    }
}

// ---------------------------------------------------------------------------
// 公告
// ---------------------------------------------------------------------------

impl SqliteStore {
    /// 公告列表：`include_unpublished=true` 时不过滤状态（管理员视图）。
    ///
    /// 排序固定 `pinned DESC, published_at DESC, id DESC`；草稿没有 `published_at`，
    /// SQLite 的 NULL 在 DESC 里排最后，因此草稿只会出现在管理端列表尾部。
    /// `user_id` 有值时 LEFT JOIN `announcement_reads` 填充 `read_at`
    /// （绑定 NULL 时该条件永不匹配，等价于不 JOIN）。
    pub async fn list_announcements(
        &self,
        user_id: Option<i64>,
        include_unpublished: bool,
        limit: i64,
        offset: i64,
    ) -> AppResult<(Vec<AnnouncementView>, i64)> {
        let limit = limit.clamp(1, 200);
        let offset = offset.max(0);
        let include_flag: i64 = if include_unpublished { 1 } else { 0 };

        let rows = sqlx::query_as::<_, AnnouncementRow>(
            "SELECT a.id, a.title, a.body, a.status, a.pinned, a.created_by, a.updated_by, \
                    a.published_at, a.created_at, a.updated_at, r.read_at \
             FROM announcements a \
             LEFT JOIN announcement_reads r \
                    ON r.announcement_id = a.id AND r.user_id = ?1 \
             WHERE (?2 = 1 OR a.status = 'published') \
             ORDER BY a.pinned DESC, a.published_at DESC, a.id DESC \
             LIMIT ?3 OFFSET ?4",
        )
        .bind(user_id)
        .bind(include_flag)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM announcements WHERE (?1 = 1 OR status = 'published')",
        )
        .bind(include_flag)
        .fetch_one(&self.pool)
        .await?;

        Ok((
            rows.into_iter().map(AnnouncementRow::into_view).collect(),
            total,
        ))
    }

    /// 单条公告；不存在返回 `Ok(None)`（由 server 侧决定 404 还是忽略）。
    pub async fn announcement_record(&self, id: i64) -> AppResult<Option<AnnouncementRecord>> {
        let record = sqlx::query_as::<_, AnnouncementRecord>(SELECT_ANNOUNCEMENT)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(record)
    }

    /// 创建公告：始终以 `draft` 落库，发布走 `set_announcement_status`。
    ///
    /// 事务内：插入 → 变更 `CHANGE_ANNOUNCEMENT` → 审计 `announcement.publish`
    /// （`after_json` 含 `{"status":"draft"}`，契约要求草稿创建复用该动作）。
    pub async fn create_announcement(
        &self,
        title: &str,
        body: &str,
        pinned: bool,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<AnnouncementView> {
        let title = require_text(title, "公告标题", 120)?;
        let body = require_text(body, "公告内容", 20_000)?;
        let now = now_rfc3339();

        let mut tx = begin_immediate(&self.pool).await?;
        let pinned_flag: i64 = if pinned { 1 } else { 0 };
        let inserted = sqlx::query(
            "INSERT INTO announcements \
                 (title, body, status, pinned, created_by, updated_by, published_at, \
                  created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8)",
        )
        .bind(&title)
        .bind(&body)
        .bind(ANNOUNCEMENT_DRAFT)
        .bind(pinned_flag)
        .bind(actor.user_id)
        .bind(actor.user_id)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        let id = inserted.last_insert_rowid();

        let record = sqlx::query_as::<_, AnnouncementRecord>(SELECT_ANNOUNCEMENT)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        let payload = announcement_payload(&record);

        append_web_change(
            &mut tx,
            &NewChangeEntry::upsert(
                CHANGE_ANNOUNCEMENT,
                "announcement",
                id.to_string(),
                payload.clone(),
            ),
        )
        .await?;
        push_audit(
            &mut tx,
            audit,
            actor,
            "announcement.publish",
            "announcement",
            id,
            None,
            Some(payload),
        )
        .await?;
        tx.commit().await?;

        Ok(announcement_view_from_record(record))
    }

    /// 编辑公告：只改 `Some` 字段（`COALESCE` 保留原值），并刷新 `updated_at` / `updated_by`。
    pub async fn update_announcement(
        &self,
        id: i64,
        title: Option<&str>,
        body: Option<&str>,
        pinned: Option<bool>,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<AnnouncementView> {
        let before = self
            .announcement_record(id)
            .await?
            .ok_or_else(|| domain_error(ERR_ANNOUNCEMENT_NOT_FOUND, format!("公告 {id} 不存在")))?;
        // 先校验再进事务：入参非法时不留半成品写。
        let title = optional_text(title, "公告标题", 120)?;
        let body = optional_text(body, "公告内容", 20_000)?;

        let now = now_rfc3339();
        let mut tx = begin_immediate(&self.pool).await?;
        sqlx::query(
            "UPDATE announcements SET \
                 title = COALESCE(?1, title), \
                 body = COALESCE(?2, body), \
                 pinned = COALESCE(?3, pinned), \
                 updated_at = ?4, \
                 updated_by = ?5 \
             WHERE id = ?6",
        )
        .bind(title.as_deref())
        .bind(body.as_deref())
        .bind(pinned.map(|value| if value { 1_i64 } else { 0_i64 }))
        .bind(&now)
        .bind(actor.user_id)
        .bind(id)
        .execute(&mut *tx)
        .await?;

        let record = sqlx::query_as::<_, AnnouncementRecord>(SELECT_ANNOUNCEMENT)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        let payload = announcement_payload(&record);

        append_web_change(
            &mut tx,
            &NewChangeEntry::upsert(
                CHANGE_ANNOUNCEMENT,
                "announcement",
                id.to_string(),
                payload.clone(),
            ),
        )
        .await?;
        push_audit(
            &mut tx,
            audit,
            actor,
            "announcement.publish",
            "announcement",
            id,
            Some(announcement_payload(&before)),
            Some(payload),
        )
        .await?;
        tx.commit().await?;

        Ok(announcement_view_from_record(record))
    }

    /// 状态流转：`published` 时把 `published_at` 置为当前时间，其它状态保留历史发布时间。
    pub async fn set_announcement_status(
        &self,
        id: i64,
        status: &str,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<AnnouncementView> {
        let status = status.trim();
        if !is_valid_announcement_status(status) {
            return Err(domain_error(
                ERR_INVALID_STATE,
                format!("公告状态不合法: {status}"),
            ));
        }
        let before = self
            .announcement_record(id)
            .await?
            .ok_or_else(|| domain_error(ERR_ANNOUNCEMENT_NOT_FOUND, format!("公告 {id} 不存在")))?;

        let now = now_rfc3339();
        let published_at = if status == ANNOUNCEMENT_PUBLISHED {
            Some(now.clone())
        } else {
            before.published_at.clone()
        };

        let mut tx = begin_immediate(&self.pool).await?;
        sqlx::query(
            "UPDATE announcements SET status = ?1, published_at = ?2, updated_at = ?3, \
                 updated_by = ?4 \
             WHERE id = ?5",
        )
        .bind(status)
        .bind(published_at.as_deref())
        .bind(&now)
        .bind(actor.user_id)
        .bind(id)
        .execute(&mut *tx)
        .await?;

        let record = sqlx::query_as::<_, AnnouncementRecord>(SELECT_ANNOUNCEMENT)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        let payload = announcement_payload(&record);
        let action = if status == ANNOUNCEMENT_PUBLISHED {
            "announcement.publish"
        } else {
            "announcement.withdraw"
        };

        append_web_change(
            &mut tx,
            &NewChangeEntry::upsert(
                CHANGE_ANNOUNCEMENT,
                "announcement",
                id.to_string(),
                payload.clone(),
            ),
        )
        .await?;
        push_audit(
            &mut tx,
            audit,
            actor,
            action,
            "announcement",
            id,
            Some(announcement_payload(&before)),
            Some(payload),
        )
        .await?;
        tx.commit().await?;

        Ok(announcement_view_from_record(record))
    }

    /// 物理删除公告；`announcement_reads` 由外键 `ON DELETE CASCADE` 清理。
    /// 幂等：不存在时返回 `false`，不写变更/审计。
    pub async fn delete_announcement(
        &self,
        id: i64,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<bool> {
        let before = match self.announcement_record(id).await? {
            Some(record) => record,
            None => return Ok(false),
        };

        let mut tx = begin_immediate(&self.pool).await?;
        sqlx::query("DELETE FROM announcements WHERE id = ?1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        append_web_change(
            &mut tx,
            &NewChangeEntry::delete(CHANGE_ANNOUNCEMENT, "announcement", id.to_string()),
        )
        .await?;
        push_audit(
            &mut tx,
            audit,
            actor,
            "announcement.withdraw",
            "announcement",
            id,
            Some(announcement_payload(&before)),
            Some(json!({ "deleted": true, "id": id })),
        )
        .await?;
        tx.commit().await?;

        Ok(true)
    }

    /// 标记单条公告已读；重复标记会刷新 `read_at`（`ON CONFLICT DO UPDATE`）。
    ///
    /// 只允许对「已发布」公告落已读行：草稿/归档公告对普通用户不可见，
    /// 越权 id 统一按「公告不存在」处理，避免通过错误码枚举草稿 id。
    pub async fn mark_announcement_read(
        &self,
        user_id: i64,
        announcement_id: i64,
    ) -> AppResult<()> {
        let exists: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM announcements WHERE id = ?1 AND status = 'published'",
        )
        .bind(announcement_id)
        .fetch_optional(&self.pool)
        .await?;
        if exists.is_none() {
            return Err(domain_error(
                ERR_ANNOUNCEMENT_NOT_FOUND,
                format!("公告 {announcement_id} 不存在"),
            ));
        }

        let now = now_rfc3339();
        sqlx::query(
            "INSERT INTO announcement_reads (user_id, announcement_id, read_at) \
             VALUES (?1, ?2, ?3) \
             ON CONFLICT(user_id, announcement_id) DO UPDATE SET read_at = excluded.read_at",
        )
        .bind(user_id)
        .bind(announcement_id)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 一键已读：把全部已发布公告批量插入已读表，返回新增行数。
    pub async fn mark_all_announcements_read(&self, user_id: i64) -> AppResult<u64> {
        let now = now_rfc3339();
        let result = sqlx::query(
            "INSERT INTO announcement_reads (user_id, announcement_id, read_at) \
             SELECT ?1, a.id, ?2 FROM announcements a WHERE a.status = 'published' \
             ON CONFLICT(user_id, announcement_id) DO NOTHING",
        )
        .bind(user_id)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// 未读公告数：已发布公告数减去该用户的已读行数（一条 SQL，负值收敛到 0）。
    pub async fn unread_announcement_count(&self, user_id: i64) -> AppResult<i64> {
        let count: i64 = sqlx::query_scalar(
            "SELECT (SELECT COUNT(*) FROM announcements WHERE status = 'published') \
                  - (SELECT COUNT(*) FROM announcement_reads r \
                        JOIN announcements a ON a.id = r.announcement_id \
                        WHERE r.user_id = ?1 AND a.status = 'published')",
        )
        .bind(user_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(count.max(0))
    }
}

// ---------------------------------------------------------------------------
// 站内通知
// ---------------------------------------------------------------------------

impl SqliteStore {
    /// 未读通知分页：`read_at IS NULL` 且未过期，按 `created_at DESC, id DESC`。
    pub async fn list_notifications(
        &self,
        user_id: i64,
        limit: i64,
        offset: i64,
    ) -> AppResult<(Vec<NotificationView>, i64)> {
        let limit = limit.clamp(1, 200);
        let offset = offset.max(0);
        let now = now_rfc3339();

        let rows = sqlx::query_as::<_, NotificationRecord>(
            "SELECT id, user_id, kind, title, body, related_type, related_id, dedupe_key, \
                    read_at, created_at, expires_at \
             FROM user_notifications \
             WHERE user_id = ?1 AND read_at IS NULL \
               AND (expires_at IS NULL OR expires_at > ?2) \
             ORDER BY created_at DESC, id DESC \
             LIMIT ?3 OFFSET ?4",
        )
        .bind(user_id)
        .bind(&now)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM user_notifications \
             WHERE user_id = ?1 AND read_at IS NULL \
               AND (expires_at IS NULL OR expires_at > ?2)",
        )
        .bind(user_id)
        .bind(&now)
        .fetch_one(&self.pool)
        .await?;

        Ok((
            rows.iter().map(NotificationView::from_record).collect(),
            total,
        ))
    }

    /// 标记单条通知已读；仅本人未读的通知会被更新，返回是否真的改了行。
    pub async fn mark_notification_read(
        &self,
        user_id: i64,
        notification_id: i64,
    ) -> AppResult<bool> {
        let now = now_rfc3339();
        let result = sqlx::query(
            "UPDATE user_notifications SET read_at = ?1 \
             WHERE id = ?2 AND user_id = ?3 AND read_at IS NULL",
        )
        .bind(&now)
        .bind(notification_id)
        .bind(user_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// 全部已读，返回本次更新的行数。
    pub async fn mark_all_notifications_read(&self, user_id: i64) -> AppResult<u64> {
        let now = now_rfc3339();
        let result = sqlx::query(
            "UPDATE user_notifications SET read_at = ?1 \
             WHERE user_id = ?2 AND read_at IS NULL",
        )
        .bind(&now)
        .bind(user_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected())
    }

    /// 未读通知数（含过期过滤），用于顶部角标。
    pub async fn unread_notification_count(&self, user_id: i64) -> AppResult<i64> {
        let now = now_rfc3339();
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM user_notifications \
             WHERE user_id = ?1 AND read_at IS NULL \
               AND (expires_at IS NULL OR expires_at > ?2)",
        )
        .bind(user_id)
        .bind(&now)
        .fetch_one(&self.pool)
        .await?;
        Ok(count)
    }
}

// ---------------------------------------------------------------------------
// 反馈工单
// ---------------------------------------------------------------------------

impl SqliteStore {
    /// 提交反馈：事务内插入 `status='new'` → 变更 `CHANGE_FEEDBACK`（`user_id=Some`）
    /// → 审计 `feedback.reply`（创建工单复用该动作，`after_json` 含 `{"status":"new"}`）。
    ///
    /// 24 小时 5 条的限流由 server 侧用 `count_feedback_since` 判定，
    /// store 不做隐式限流（避免限流口径散落在两层）。
    pub async fn create_feedback_ticket(
        &self,
        user_id: i64,
        category: &str,
        subject: &str,
        body: &str,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<FeedbackTicketView> {
        let category = require_text(category, "反馈分类", 32)?;
        let subject = require_text(subject, "反馈主题", 120)?;
        let body = require_text(body, "反馈内容", 4_000)?;
        let now = now_rfc3339();

        let mut tx = begin_immediate(&self.pool).await?;
        let inserted = sqlx::query(
            "INSERT INTO feedback_tickets \
                 (user_id, category, subject, body, status, priority, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7)",
        )
        .bind(user_id)
        .bind(&category)
        .bind(&subject)
        .bind(&body)
        .bind(FEEDBACK_NEW)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        let id = inserted.last_insert_rowid();

        let record = sqlx::query_as::<_, FeedbackTicketRecord>(SELECT_FEEDBACK_TICKET)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        let payload = feedback_payload(&record);

        append_web_change(
            &mut tx,
            &NewChangeEntry::upsert(CHANGE_FEEDBACK, "feedback_ticket", id.to_string(), payload)
                .for_user(user_id),
        )
        .await?;
        push_audit(
            &mut tx,
            audit,
            actor,
            "feedback.reply",
            "feedback_ticket",
            id,
            None,
            Some(json!({
                "id": id,
                "status": FEEDBACK_NEW,
                "category": category,
                "subject": subject,
            })),
        )
        .await?;
        tx.commit().await?;

        self.feedback_ticket_view(id)
            .await?
            .ok_or_else(|| domain_error(ERR_TICKET_NOT_FOUND, format!("反馈工单 {id} 不存在")))
    }

    /// 反馈列表：`filter.user_id` 有值时只查该用户（用户端），`filter.status` 可选。
    ///
    /// 排序 `updated_at DESC`；列表不展开回复（回复只在 `feedback_ticket_view` 里带），
    /// 避免列表页 N+1 查询。
    pub async fn list_feedback_tickets(
        &self,
        filter: &FeedbackFilter,
        limit: i64,
        offset: i64,
    ) -> AppResult<(Vec<FeedbackTicketView>, i64)> {
        let limit = limit.clamp(1, 200);
        let offset = offset.max(0);
        let status = filter.status.as_deref().map(str::trim);

        let rows = sqlx::query_as::<_, FeedbackTicketRow>(
            "SELECT t.id, t.user_id, u.email AS user_email, t.category, t.subject, t.body, \
                    t.status, t.priority, t.created_at, t.updated_at \
             FROM feedback_tickets t \
             LEFT JOIN web_users u ON u.id = t.user_id \
             WHERE (?1 IS NULL OR t.user_id = ?1) \
               AND (?2 IS NULL OR t.status = ?2) \
             ORDER BY t.updated_at DESC, t.id DESC \
             LIMIT ?3 OFFSET ?4",
        )
        .bind(filter.user_id)
        .bind(status)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM feedback_tickets t \
             WHERE (?1 IS NULL OR t.user_id = ?1) \
               AND (?2 IS NULL OR t.status = ?2)",
        )
        .bind(filter.user_id)
        .bind(status)
        .fetch_one(&self.pool)
        .await?;

        Ok((
            rows.into_iter()
                .map(|row| row.into_view(Vec::new()))
                .collect(),
            total,
        ))
    }

    /// 单条工单记录（不含回复）；不存在返回 `None`。
    pub async fn feedback_ticket_record(&self, id: i64) -> AppResult<Option<FeedbackTicketRecord>> {
        let record = sqlx::query_as::<_, FeedbackTicketRecord>(SELECT_FEEDBACK_TICKET)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(record)
    }

    /// 工单详情：带提交者邮箱与全部回复（`created_at ASC, id ASC`）。
    pub async fn feedback_ticket_view(&self, id: i64) -> AppResult<Option<FeedbackTicketView>> {
        let Some(record) = self.feedback_ticket_record(id).await? else {
            return Ok(None);
        };
        let user_email: Option<String> =
            sqlx::query_scalar("SELECT email FROM web_users WHERE id = ?1")
                .bind(record.user_id)
                .fetch_optional(&self.pool)
                .await?;
        let replies = self.feedback_reply_views(id).await?;

        Ok(Some(FeedbackTicketView {
            id: record.id,
            user_id: record.user_id,
            user_email,
            category: record.category,
            subject: record.subject,
            body: record.body,
            status: record.status,
            priority: record.priority,
            created_at: record.created_at,
            updated_at: record.updated_at,
            replies,
        }))
    }

    async fn feedback_reply_views(&self, ticket_id: i64) -> AppResult<Vec<FeedbackReplyView>> {
        let rows = sqlx::query_as::<_, FeedbackReplyRow>(
            "SELECT r.id, r.ticket_id, r.author_id, u.display_name AS author_display_name, \
                    r.body, r.is_admin, r.created_at \
             FROM feedback_replies r \
             LEFT JOIN web_users u ON u.id = r.author_id \
             WHERE r.ticket_id = ?1 \
             ORDER BY r.created_at ASC, r.id ASC",
        )
        .bind(ticket_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(FeedbackReplyRow::into_view).collect())
    }

    /// 追加回复。
    ///
    /// 事务内顺序：插入回复 → 管理员回复且工单仍为 `new` 时提升为 `in_progress`
    /// → 刷新工单 `updated_at` → 管理员回复给作者发通知（`dedupe_key=fb:{ticket}:{reply}`）
    /// → 变更 → 审计 `feedback.reply`。
    pub async fn add_feedback_reply(
        &self,
        ticket_id: i64,
        author_id: i64,
        body: &str,
        is_admin: bool,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<FeedbackReplyView> {
        let body = require_text(body, "回复内容", 4_000)?;
        let now = now_rfc3339();

        let mut tx = begin_immediate(&self.pool).await?;
        let ticket = sqlx::query_as::<_, FeedbackTicketRecord>(SELECT_FEEDBACK_TICKET)
            .bind(ticket_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| {
                domain_error(ERR_TICKET_NOT_FOUND, format!("反馈工单 {ticket_id} 不存在"))
            })?;

        let inserted = sqlx::query(
            "INSERT INTO feedback_replies (ticket_id, author_id, body, is_admin, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .bind(ticket_id)
        .bind(author_id)
        .bind(&body)
        .bind(if is_admin { 1_i64 } else { 0_i64 })
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        let reply_id = inserted.last_insert_rowid();

        let next_status = if is_admin && ticket.status == FEEDBACK_NEW {
            FEEDBACK_IN_PROGRESS.to_owned()
        } else {
            ticket.status.clone()
        };
        sqlx::query("UPDATE feedback_tickets SET status = ?1, updated_at = ?2 WHERE id = ?3")
            .bind(&next_status)
            .bind(&now)
            .bind(ticket_id)
            .execute(&mut *tx)
            .await?;

        if is_admin {
            let notification = NewNotification {
                user_id: ticket.user_id,
                kind: NOTIFICATION_FEEDBACK_REPLY.to_owned(),
                title: "反馈工单有新回复".to_owned(),
                body: excerpt(&body, 120),
                related_type: Some("feedback_ticket".to_owned()),
                related_id: Some(ticket_id),
                dedupe_key: format!("fb:{ticket_id}:{reply_id}"),
                created_at: now.clone(),
                expires_at: None,
            };
            append_notification(&mut tx, &notification).await?;
        }

        let record = sqlx::query_as::<_, FeedbackTicketRecord>(SELECT_FEEDBACK_TICKET)
            .bind(ticket_id)
            .fetch_one(&mut *tx)
            .await?;
        let payload = json!({
            "id": record.id,
            "status": record.status,
            "priority": record.priority,
            "lastReplyId": reply_id,
            "lastReplyAt": now,
            "updatedAt": record.updated_at,
        });

        append_web_change(
            &mut tx,
            &NewChangeEntry::upsert(
                CHANGE_FEEDBACK,
                "feedback_ticket",
                ticket_id.to_string(),
                payload,
            )
            .for_user(ticket.user_id),
        )
        .await?;
        push_audit(
            &mut tx,
            audit,
            actor,
            "feedback.reply",
            "feedback_ticket",
            ticket_id,
            Some(feedback_payload(&ticket)),
            Some(json!({
                "id": ticket_id,
                "replyId": reply_id,
                "isAdmin": is_admin,
                "status": record.status,
            })),
        )
        .await?;
        tx.commit().await?;

        let author_display_name: Option<String> =
            sqlx::query_scalar("SELECT display_name FROM web_users WHERE id = ?1")
                .bind(author_id)
                .fetch_optional(&self.pool)
                .await?;

        Ok(FeedbackReplyView {
            id: reply_id,
            ticket_id,
            author_id,
            author_display_name,
            body,
            is_admin,
            created_at: now,
        })
    }

    /// 管理员改状态：更新状态与 `updated_at`，给工单作者发通知，写变更与审计。
    ///
    /// 通知 `dedupe_key=fb:{ticket}:status:{status}`：重复设置同一状态不会产生重复通知。
    pub async fn set_feedback_status(
        &self,
        id: i64,
        status: &str,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<FeedbackTicketView> {
        let status = status.trim();
        if !is_valid_feedback_status(status) {
            return Err(domain_error(
                ERR_INVALID_STATE,
                format!("反馈状态不合法: {status}"),
            ));
        }
        let before = self
            .feedback_ticket_record(id)
            .await?
            .ok_or_else(|| domain_error(ERR_TICKET_NOT_FOUND, format!("反馈工单 {id} 不存在")))?;
        let now = now_rfc3339();

        let mut tx = begin_immediate(&self.pool).await?;
        sqlx::query("UPDATE feedback_tickets SET status = ?1, updated_at = ?2 WHERE id = ?3")
            .bind(status)
            .bind(&now)
            .bind(id)
            .execute(&mut *tx)
            .await?;

        let record = sqlx::query_as::<_, FeedbackTicketRecord>(SELECT_FEEDBACK_TICKET)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;

        let label = feedback_status_label(status);
        let notification = NewNotification {
            user_id: record.user_id,
            kind: NOTIFICATION_FEEDBACK_REPLY.to_owned(),
            title: format!("反馈工单状态：{label}"),
            body: format!(
                "《{subject}》已更新为{label}",
                subject = excerpt(&record.subject, 40)
            ),
            related_type: Some("feedback_ticket".to_owned()),
            related_id: Some(id),
            dedupe_key: format!("fb:{id}:status:{status}"),
            created_at: now,
            expires_at: None,
        };
        append_notification(&mut tx, &notification).await?;

        let payload = json!({
            "id": record.id,
            "status": record.status,
            "priority": record.priority,
            "updatedAt": record.updated_at,
        });
        append_web_change(
            &mut tx,
            &NewChangeEntry::upsert(CHANGE_FEEDBACK, "feedback_ticket", id.to_string(), payload)
                .for_user(record.user_id),
        )
        .await?;
        push_audit(
            &mut tx,
            audit,
            actor,
            "feedback.status",
            "feedback_ticket",
            id,
            Some(feedback_payload(&before)),
            Some(json!({
                "id": id,
                "status": record.status,
                "from": before.status,
            })),
        )
        .await?;
        tx.commit().await?;

        self.feedback_ticket_view(id)
            .await?
            .ok_or_else(|| domain_error(ERR_TICKET_NOT_FOUND, format!("反馈工单 {id} 不存在")))
    }

    /// 统计该用户在 `since`（RFC3339 文本比较）之后的工单数；server 侧据此判定
    /// 24 小时 5 条的 `ERR_FEEDBACK_RATE_LIMITED`。
    pub async fn count_feedback_since(&self, user_id: i64, since: &str) -> AppResult<i64> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM feedback_tickets WHERE user_id = ?1 AND created_at >= ?2",
        )
        .bind(user_id)
        .bind(since.trim())
        .fetch_one(&self.pool)
        .await?;
        Ok(count)
    }
}

// ---------------------------------------------------------------------------
// AI 凭据（store 只存密文，不碰加解密）
// ---------------------------------------------------------------------------

impl SqliteStore {
    /// 全部凭据：默认凭据排最前，其余按创建顺序。
    pub async fn list_ai_credentials(&self) -> AppResult<Vec<AiCredentialRecord>> {
        let records = sqlx::query_as::<_, AiCredentialRecord>(
            "SELECT id, name, provider, base_url, model, encrypted_api_key, key_nonce, \
                    key_version, enabled, is_default, last_test_at, last_test_status, last_error, \
                    created_by, created_at, updated_at \
             FROM ai_credentials \
             ORDER BY is_default DESC, id ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(records)
    }

    /// 单条凭据（含密文字段，仅供 server 侧解密使用）。
    pub async fn ai_credential(&self, id: i64) -> AppResult<Option<AiCredentialRecord>> {
        let record = sqlx::query_as::<_, AiCredentialRecord>(SELECT_AI_CREDENTIAL)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(record)
    }

    /// 新增凭据：`enabled=1`、`is_default=0`、`key_version=1`（契约入参无这两个开关），
    /// 审计 `ai_credential.create`，`after_json` 不含密文。
    pub async fn create_ai_credential(
        &self,
        input: &NewAiCredential,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<AiCredentialRecord> {
        let name = require_text(&input.name, "凭据名称", 64)?;
        let provider = require_text(&input.provider, "服务商标识", 32)?;
        let base_url = require_text(&input.base_url, "接口地址", 512)?;
        let model = require_text(&input.model, "模型名称", 120)?;
        let encrypted_api_key = require_text(&input.encrypted_api_key, "凭据密文", 4_096)?;
        let key_nonce = require_text(&input.key_nonce, "凭据 nonce", 256)?;
        let now = now_rfc3339();

        let mut tx = begin_immediate(&self.pool).await?;
        let inserted = sqlx::query(
            "INSERT INTO ai_credentials \
                 (name, provider, base_url, model, encrypted_api_key, key_nonce, key_version, \
                  enabled, is_default, last_test_at, last_test_status, last_error, created_by, \
                  created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 1, 0, NULL, NULL, NULL, ?7, ?8, ?9)",
        )
        .bind(&name)
        .bind(&provider)
        .bind(&base_url)
        .bind(&model)
        .bind(&encrypted_api_key)
        .bind(&key_nonce)
        .bind(input.created_by)
        .bind(&now)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        let id = inserted.last_insert_rowid();

        let record = sqlx::query_as::<_, AiCredentialRecord>(SELECT_AI_CREDENTIAL)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        push_audit(
            &mut tx,
            audit,
            actor,
            "ai_credential.create",
            "ai_credential",
            id,
            None,
            Some(ai_credential_payload(&record)),
        )
        .await?;
        tx.commit().await?;

        Ok(record)
    }

    /// 更新凭据：只改 `Some` 字段；`is_default=1` 时先把其它行的默认标记清零
    /// （部分唯一索引 `idx_ai_credentials_default` 要求全局只有一个 1）；
    /// 密文/nonce 变化时 `key_version + 1` 并清空上一次测试结果（旧测试不再代表新密钥）。
    pub async fn update_ai_credential(
        &self,
        id: i64,
        patch: &AiCredentialPatch,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<AiCredentialRecord> {
        let before = self.ai_credential(id).await?.ok_or_else(|| {
            domain_error(ERR_AI_CREDENTIAL_NOT_FOUND, format!("AI 凭据 {id} 不存在"))
        })?;

        let name = optional_text(patch.name.as_deref(), "凭据名称", 64)?;
        let provider = optional_text(patch.provider.as_deref(), "服务商标识", 32)?;
        let base_url = optional_text(patch.base_url.as_deref(), "接口地址", 512)?;
        let model = optional_text(patch.model.as_deref(), "模型名称", 120)?;
        let encrypted_api_key =
            optional_text(patch.encrypted_api_key.as_deref(), "凭据密文", 4_096)?;
        let key_nonce = optional_text(patch.key_nonce.as_deref(), "凭据 nonce", 256)?;
        let key_changed = encrypted_api_key.is_some() || key_nonce.is_some();
        let key_bump: i64 = if key_changed { 1 } else { 0 };
        let now = now_rfc3339();

        let mut tx = begin_immediate(&self.pool).await?;
        if patch.is_default == Some(true) {
            sqlx::query(
                "UPDATE ai_credentials SET is_default = 0 WHERE is_default = 1 AND id <> ?1",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "UPDATE ai_credentials SET \
                 name = COALESCE(?1, name), \
                 provider = COALESCE(?2, provider), \
                 base_url = COALESCE(?3, base_url), \
                 model = COALESCE(?4, model), \
                 encrypted_api_key = COALESCE(?5, encrypted_api_key), \
                 key_nonce = COALESCE(?6, key_nonce), \
                 key_version = key_version + ?7, \
                 enabled = COALESCE(?8, enabled), \
                 is_default = COALESCE(?9, is_default), \
                 last_test_at = CASE WHEN ?7 = 1 THEN NULL ELSE last_test_at END, \
                 last_test_status = CASE WHEN ?7 = 1 THEN NULL ELSE last_test_status END, \
                 last_error = CASE WHEN ?7 = 1 THEN NULL ELSE last_error END, \
                 updated_at = ?10 \
             WHERE id = ?11",
        )
        .bind(name.as_deref())
        .bind(provider.as_deref())
        .bind(base_url.as_deref())
        .bind(model.as_deref())
        .bind(encrypted_api_key.as_deref())
        .bind(key_nonce.as_deref())
        .bind(key_bump)
        .bind(patch.enabled.map(|value| if value { 1_i64 } else { 0_i64 }))
        .bind(
            patch
                .is_default
                .map(|value| if value { 1_i64 } else { 0_i64 }),
        )
        .bind(&now)
        .bind(id)
        .execute(&mut *tx)
        .await?;

        let record = sqlx::query_as::<_, AiCredentialRecord>(SELECT_AI_CREDENTIAL)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        push_audit(
            &mut tx,
            audit,
            actor,
            "ai_credential.update",
            "ai_credential",
            id,
            Some(ai_credential_payload(&before)),
            Some(ai_credential_payload(&record)),
        )
        .await?;
        tx.commit().await?;

        Ok(record)
    }

    /// 删除凭据；幂等返回 `false`。审计动作按契约复用 `ai_credential.update`，
    /// `after_json` 为 `{"deleted":true}`。
    pub async fn delete_ai_credential(
        &self,
        id: i64,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<bool> {
        let before = match self.ai_credential(id).await? {
            Some(record) => record,
            None => return Ok(false),
        };

        let mut tx = begin_immediate(&self.pool).await?;
        sqlx::query("DELETE FROM ai_credentials WHERE id = ?1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        push_audit(
            &mut tx,
            audit,
            actor,
            "ai_credential.update",
            "ai_credential",
            id,
            Some(ai_credential_payload(&before)),
            Some(json!({ "deleted": true, "id": id, "name": before.name })),
        )
        .await?;
        tx.commit().await?;

        Ok(true)
    }

    /// 记录一次连通性测试结果。
    ///
    /// **不写审计**：测试是运维动作而非管理动作，写审计会淹没真正的凭据变更；
    /// 测试失败原因只落 `last_error`（server 侧需脱敏后传入）。
    pub async fn record_ai_credential_test(
        &self,
        id: i64,
        status: &str,
        error: Option<&str>,
    ) -> AppResult<()> {
        let status = require_text(status, "测试状态", 32)?;
        let now = now_rfc3339();
        let result = sqlx::query(
            "UPDATE ai_credentials SET last_test_at = ?1, last_test_status = ?2, \
                 last_error = ?3, updated_at = ?4 \
             WHERE id = ?5",
        )
        .bind(&now)
        .bind(&status)
        .bind(error.map(str::trim))
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await?;

        if result.rows_affected() == 0 {
            return Err(domain_error(
                ERR_AI_CREDENTIAL_NOT_FOUND,
                format!("AI 凭据 {id} 不存在"),
            ));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// 我的动态
// ---------------------------------------------------------------------------

impl SqliteStore {
    /// 合并三类动态：本人通知 + 本人审计事件（`actor_user_id`）+ 本人主播申请。
    ///
    /// 三路各取 `limit` 条后在内存里按 `created_at DESC` 合并截断——单用户三类
    /// 数据量都很小，避免写 UNION 子查询让 SQL 难以索引。
    pub async fn user_activity(&self, user_id: i64, limit: i64) -> AppResult<Vec<ActivityItem>> {
        let limit = limit.clamp(1, 200);
        let now = now_rfc3339();

        let notifications = sqlx::query_as::<_, ActivityNotificationRow>(
            "SELECT id, title, body, related_type, related_id, created_at \
             FROM user_notifications \
             WHERE user_id = ?1 AND (expires_at IS NULL OR expires_at > ?2) \
             ORDER BY created_at DESC, id DESC \
             LIMIT ?3",
        )
        .bind(user_id)
        .bind(&now)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        let audits = sqlx::query_as::<_, ActivityAuditRow>(
            "SELECT action, entity_type, entity_id, created_at \
             FROM audit_events \
             WHERE actor_user_id = ?1 \
             ORDER BY chain_seq DESC \
             LIMIT ?2",
        )
        .bind(user_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        let applications = sqlx::query_as::<_, ActivityApplicationRow>(
            "SELECT id, requested_name, requested_mid, status, created_at \
             FROM streamer_applications \
             WHERE applicant_user_id = ?1 \
             ORDER BY created_at DESC, id DESC \
             LIMIT ?2",
        )
        .bind(user_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        let mut items: Vec<ActivityItem> =
            Vec::with_capacity(notifications.len() + audits.len() + applications.len());
        for row in notifications {
            items.push(ActivityItem {
                kind: "notification".to_owned(),
                title: row.title,
                body: row.body,
                created_at: row.created_at,
                related_type: row.related_type,
                related_id: row.related_id,
            });
        }
        for row in audits {
            let title = audit_action_title(&row.action);
            let body = audit_activity_body(&row.entity_type, row.entity_id.as_deref());
            let related_id = row
                .entity_id
                .as_deref()
                .and_then(|value| value.parse::<i64>().ok());
            items.push(ActivityItem {
                kind: "audit".to_owned(),
                title,
                body,
                created_at: row.created_at,
                related_type: Some(row.entity_type),
                related_id,
            });
        }
        for row in applications {
            let status_label = application_status_label(&row.status);
            items.push(ActivityItem {
                kind: "application".to_owned(),
                title: format!("主播申请 · {status_label}"),
                body: format!(
                    "{name}（UID {mid}）",
                    name = row.requested_name,
                    mid = row.requested_mid
                ),
                created_at: row.created_at,
                related_type: Some("streamer_application".to_owned()),
                related_id: Some(row.id),
            });
        }

        items.sort_by_key(|item| std::cmp::Reverse(item.created_at.clone()));
        items.truncate(limit as usize);
        Ok(items)
    }
}

// ---------------------------------------------------------------------------
// 单元测试（只写不跑；构建与执行统一交 CI）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use crate::store::web_tx::{append_notification, begin_immediate};
    use crate::web::{
        now_rfc3339, AuditKey, NewNotification, WebActor, ANNOUNCEMENT_DRAFT,
        ANNOUNCEMENT_PUBLISHED, FEEDBACK_IN_PROGRESS, FEEDBACK_NEW, NOTIFICATION_FEEDBACK_REPLY,
        ROLE_ADMIN, ROLE_USER,
    };

    use super::{AiCredentialPatch, NewAiCredential, SqliteStore};

    /// 测试用审计密钥：真实环境由 server 的 `AuditKey` 注入，这里只要长度合法。
    fn test_key() -> AuditKey {
        AuditKey::new("test-key", vec![7_u8; 32])
    }

    /// 直接插一行 `web_users`：内容侧模块不依赖 `web_auth` 的注册流程。
    async fn insert_user(store: &SqliteStore, email: &str, role: &str) -> i64 {
        let now = now_rfc3339();
        let result = sqlx::query(
            "INSERT INTO web_users \
                 (email, email_normalized, display_name, password_hash, role, status, \
                  created_at, updated_at) \
             VALUES (?1, ?1, ?1, 'test-hash', ?2, 'active', ?3, ?4)",
        )
        .bind(email)
        .bind(role)
        .bind(&now)
        .bind(&now)
        .execute(&store.pool)
        .await
        .expect("插入测试用户失败");
        result.last_insert_rowid()
    }

    #[tokio::test]
    async fn announcement_draft_publish_and_read_marks() {
        let store = SqliteStore::in_memory().await.expect("in_memory 失败");
        let admin = insert_user(&store, "admin@example.com", ROLE_ADMIN).await;
        let user = insert_user(&store, "user@example.com", ROLE_USER).await;
        let actor = WebActor::new(admin, ROLE_ADMIN);
        let key = test_key();

        let draft = store
            .create_announcement("维护公告", "今晚 23:00 停机维护", true, &actor, &key)
            .await
            .expect("创建公告失败");
        assert_eq!(draft.status, ANNOUNCEMENT_DRAFT);
        assert_eq!(draft.published_at, None);
        assert!(draft.pinned);

        // 草稿不出现在普通用户列表里，也不计入 total
        let (items, total) = store
            .list_announcements(Some(user), false, 20, 0)
            .await
            .expect("列表失败");
        assert!(items.is_empty());
        assert_eq!(total, 0);

        let published = store
            .set_announcement_status(draft.id, ANNOUNCEMENT_PUBLISHED, &actor, &key)
            .await
            .expect("发布失败");
        assert_eq!(published.status, ANNOUNCEMENT_PUBLISHED);
        assert!(published.published_at.is_some());

        let (items, total) = store
            .list_announcements(Some(user), false, 20, 0)
            .await
            .expect("列表失败");
        assert_eq!(total, 1);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, draft.id);
        assert!(items[0].read_at.is_none());
        assert_eq!(store.unread_announcement_count(user).await.unwrap(), 1);

        store
            .mark_announcement_read(user, draft.id)
            .await
            .expect("标记已读失败");
        let (items, _) = store
            .list_announcements(Some(user), false, 20, 0)
            .await
            .expect("列表失败");
        assert!(items[0].read_at.is_some());
        assert_eq!(store.unread_announcement_count(user).await.unwrap(), 0);

        // 再建一条草稿：普通用户看不到，管理员（include_unpublished）能看到两条
        store
            .create_announcement("草稿", "未发布内容", false, &actor, &key)
            .await
            .expect("创建草稿失败");
        let (visible, total) = store
            .list_announcements(Some(user), false, 20, 0)
            .await
            .expect("列表失败");
        assert_eq!(total, 1);
        assert_eq!(visible.len(), 1);

        let (all, total) = store
            .list_announcements(Some(admin), true, 20, 0)
            .await
            .expect("管理端列表失败");
        assert_eq!(total, 2);
        assert_eq!(all.len(), 2);
    }

    #[tokio::test]
    async fn notification_dedupe_keeps_single_row() {
        let store = SqliteStore::in_memory().await.expect("in_memory 失败");
        let user = insert_user(&store, "user@example.com", ROLE_USER).await;
        let now = now_rfc3339();
        let notification = NewNotification {
            user_id: user,
            kind: NOTIFICATION_FEEDBACK_REPLY.to_owned(),
            title: "反馈工单有新回复".to_owned(),
            body: "已处理".to_owned(),
            related_type: Some("feedback_ticket".to_owned()),
            related_id: Some(1),
            dedupe_key: "fb:1:1".to_owned(),
            created_at: now,
            expires_at: None,
        };

        let mut tx = begin_immediate(&store.pool).await.expect("事务失败");
        assert!(append_notification(&mut tx, &notification)
            .await
            .expect("首次写通知失败"));
        assert!(!append_notification(&mut tx, &notification)
            .await
            .expect("重复写通知应被去重"));
        tx.commit().await.expect("提交失败");

        let (items, total) = store.list_notifications(user, 20, 0).await.unwrap();
        assert_eq!(total, 1);
        assert_eq!(items.len(), 1);
        assert!(items[0].read_at.is_none());
        assert_eq!(store.unread_notification_count(user).await.unwrap(), 1);

        let marked = store
            .mark_notification_read(user, items[0].id)
            .await
            .unwrap();
        assert!(marked);
        // 重复标记不再影响行
        assert!(!store
            .mark_notification_read(user, items[0].id)
            .await
            .unwrap());
        assert_eq!(store.unread_notification_count(user).await.unwrap(), 0);
        // 列表按契约只返回未读
        let (items, total) = store.list_notifications(user, 20, 0).await.unwrap();
        assert_eq!(total, 0);
        assert!(items.is_empty());
    }

    #[tokio::test]
    async fn admin_reply_promotes_status_and_notifies_author() {
        let store = SqliteStore::in_memory().await.expect("in_memory 失败");
        let user = insert_user(&store, "user@example.com", ROLE_USER).await;
        let admin = insert_user(&store, "admin@example.com", ROLE_ADMIN).await;
        let user_actor = WebActor::new(user, ROLE_USER);
        let admin_actor = WebActor::new(admin, ROLE_ADMIN);
        let key = test_key();

        let ticket = store
            .create_feedback_ticket(user, "bug", "登录失败", "点了没反应", &user_actor, &key)
            .await
            .expect("创建工单失败");
        assert_eq!(ticket.status, FEEDBACK_NEW);
        assert_eq!(ticket.user_email.as_deref(), Some("user@example.com"));
        assert!(ticket.replies.is_empty());
        assert_eq!(
            store
                .count_feedback_since(user, "1970-01-01T00:00:00Z")
                .await
                .unwrap(),
            1
        );

        let reply = store
            .add_feedback_reply(ticket.id, admin, "已修复，请重试", true, &admin_actor, &key)
            .await
            .expect("管理员回复失败");
        assert!(reply.is_admin);
        assert_eq!(
            reply.author_display_name.as_deref(),
            Some("admin@example.com")
        );

        let view = store
            .feedback_ticket_view(ticket.id)
            .await
            .expect("读取工单失败")
            .expect("工单应存在");
        assert_eq!(view.status, FEEDBACK_IN_PROGRESS);
        assert_eq!(view.replies.len(), 1);

        let (notices, total) = store.list_notifications(user, 20, 0).await.unwrap();
        assert_eq!(total, 1);
        assert_eq!(notices[0].kind, NOTIFICATION_FEEDBACK_REPLY);
        assert_eq!(notices[0].related_type.as_deref(), Some("feedback_ticket"));
        assert_eq!(notices[0].related_id, Some(ticket.id));

        // 用户自己的回复不产生通知
        store
            .add_feedback_reply(ticket.id, user, "还是不行", false, &user_actor, &key)
            .await
            .expect("用户回复失败");
        let (_, total) = store.list_notifications(user, 20, 0).await.unwrap();
        assert_eq!(total, 1);
        assert_eq!(
            store
                .feedback_ticket_view(ticket.id)
                .await
                .unwrap()
                .unwrap()
                .replies
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn ai_credential_default_is_exclusive() {
        let store = SqliteStore::in_memory().await.expect("in_memory 失败");
        let admin = insert_user(&store, "admin@example.com", ROLE_ADMIN).await;
        let actor = WebActor::new(admin, ROLE_ADMIN);
        let key = test_key();

        let make = |name: &str, cipher: &str, nonce: &str| NewAiCredential {
            name: name.to_owned(),
            provider: "openai".to_owned(),
            base_url: "https://api.openai.com/v1".to_owned(),
            model: "gpt-4o-mini".to_owned(),
            encrypted_api_key: cipher.to_owned(),
            key_nonce: nonce.to_owned(),
            created_by: admin,
        };

        let first = store
            .create_ai_credential(&make("主凭据", "cipher-1", "nonce-1"), &actor, &key)
            .await
            .expect("创建凭据失败");
        let second = store
            .create_ai_credential(&make("备凭据", "cipher-2", "nonce-2"), &actor, &key)
            .await
            .expect("创建凭据失败");
        assert_eq!(first.is_default, 0);
        assert_eq!(first.key_version, 1);

        let first = store
            .update_ai_credential(
                first.id,
                &AiCredentialPatch {
                    is_default: Some(true),
                    ..Default::default()
                },
                &actor,
                &key,
            )
            .await
            .expect("设为默认失败");
        assert_eq!(first.is_default, 1);

        let second = store
            .update_ai_credential(
                second.id,
                &AiCredentialPatch {
                    is_default: Some(true),
                    ..Default::default()
                },
                &actor,
                &key,
            )
            .await
            .expect("切换默认失败");
        assert_eq!(second.is_default, 1);

        let reloaded = store.ai_credential(first.id).await.unwrap().unwrap();
        assert_eq!(reloaded.is_default, 0);

        // 密文变化：key_version +1，并清空上一次测试结果
        store
            .record_ai_credential_test(second.id, "ok", None)
            .await
            .expect("写测试结果失败");
        let rotated = store
            .update_ai_credential(
                second.id,
                &AiCredentialPatch {
                    encrypted_api_key: Some("cipher-3".to_owned()),
                    key_nonce: Some("nonce-3".to_owned()),
                    ..Default::default()
                },
                &actor,
                &key,
            )
            .await
            .expect("轮换密钥失败");
        assert_eq!(rotated.key_version, second.key_version + 1);
        assert!(rotated.last_test_at.is_none());
        assert!(rotated.last_test_status.is_none());
        assert_eq!(rotated.is_default, 1);
    }
}
