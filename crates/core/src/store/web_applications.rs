//! 主播上架申请与审核事务（多用户网页端）。
//!
//! 职责：
//! - `streamer_applications` 的提交、补充资料、撤回、审核（拒绝 / 要求补充 / 通过）；
//! - 审核通过与「目录上架 + 维护授权 + 默认订阅 + 站内通知 + 变更日志 + 审计 + 提权版本」联动。
//!
//! 事务边界：
//! - 每个写方法自成一个 `BEGIN IMMEDIATE` 事务，事务内完成「业务写入 → 变更日志 → 审计」；
//!   任一步返回 `Err` 时由 `Transaction` 的 `Drop` 自动回滚，绝不留下半成品；
//! - 审核通过必须原子：`upsert_catalog_row` / `grant_manager_row` / `insert_subscription_row`
//!   与申请状态更新同事务，杜绝「主播已上架但申请人没有维护权」的中间状态（docs/23 §6.4）。
//!
//! 依赖：
//! - 事务与共享写入由 [`crate::store::web_tx`] 提供；
//! - 目录 / 维护授权 / 订阅行的底层写入由 [`crate::store::web_catalog`] 提供，
//!   这里只调用契约里的三个函数，不假设它还导出别的东西。
//!
//! 审计动作口径（docs/24 §6，动作必须在 `crate::web::AUDIT_ACTIONS` 白名单内）：
//! - 提交申请、补充资料 → `streamer_application.create`
//!   （白名单里没有 `streamer_application.update`，写未登记动作会被 `append_audit` 拒绝）；
//! - 撤回 → `streamer_application.cancel`；
//! - 审核拒绝 → `streamer_application.reject`；要求补充资料 → `streamer_application.request_info`；
//! - 审核通过 → `streamer_application.approve`。

use sqlx::{QueryBuilder, Sqlite, SqliteConnection};

use crate::error::{AppError, AppResult};
use crate::store::web_tx::{
    append_audit, append_notification, append_web_change, begin_immediate, bump_permission_version,
};
use crate::store::SqliteStore;
use crate::web::{
    now_rfc3339, ApplicationFilter, ApplicationRecord, ApplicationView, AuditKey, NewApplication,
    NewChangeEntry, NewNotification, WebActor, APPLICATION_APPROVED, APPLICATION_CANCELLED,
    APPLICATION_NEED_INFO, APPLICATION_PENDING, APPLICATION_REJECTED, CATALOG_LISTED,
    CHANGE_APPLICATION, CHANGE_CATALOG, CHANGE_SUBSCRIPTION, ERR_APPLICATION_DUPLICATE,
    ERR_APPLICATION_INVALID_STATE, ERR_PERMISSION_DENIED, MANAGER_SOURCE_APPLICATION,
    NOTIFICATION_APPLICATION_UPDATE,
};

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

/// 变更日志 / 审计里的实体类型：申请单。
const ENTITY_APPLICATION: &str = "streamer_application";
/// 变更日志里的实体类型：主播目录。
const ENTITY_STREAMER: &str = "streamer";
/// 变更日志里的实体类型：订阅。
const ENTITY_SUBSCRIPTION: &str = "subscription";

const ACTION_APPLICATION_CREATE: &str = "streamer_application.create";
const ACTION_APPLICATION_CANCEL: &str = "streamer_application.cancel";
const ACTION_APPLICATION_REJECT: &str = "streamer_application.reject";
const ACTION_APPLICATION_REQUEST_INFO: &str = "streamer_application.request_info";
const ACTION_APPLICATION_APPROVE: &str = "streamer_application.approve";

/// 申请理由上限（docs/23 §6.4：10–2000 字；下限由 server 侧校验，这里只兜底上限）。
const MAX_REASON_CHARS: usize = 2000;
/// 列表分页上限，避免一次拉走整表。
const MAX_LIST_LIMIT: i64 = 200;

/// 申请视图的显式列：申请单本体 + `web_users` 里的申请人联系信息。
const APPLICATION_VIEW_COLUMNS: &str = "a.id, a.applicant_user_id, u.email AS applicant_email, \
     u.display_name AS applicant_display_name, a.requested_mid, a.requested_name, \
     a.requested_avatar_url, a.source_url, a.reason, a.status, a.canonical_streamer_id, \
     a.reviewed_by, a.reviewed_at, a.review_message, a.created_at, a.updated_at";

/// 申请视图的 FROM 子句：左连 `web_users`，账号被匿名化时仍能返回申请行。
const APPLICATION_VIEW_FROM: &str = " FROM streamer_applications a \
     LEFT JOIN web_users u ON u.id = a.applicant_user_id";

/// 申请记录的显式列（不含 JOIN 出来的字段）。
const APPLICATION_RECORD_COLUMNS: &str = "id, applicant_user_id, requested_mid, requested_name, \
     requested_avatar_url, source_url, reason, status, canonical_streamer_id, reviewed_by, \
     reviewed_at, review_message, created_at, updated_at";

// ---------------------------------------------------------------------------
// 私有行结构
// ---------------------------------------------------------------------------

/// 一行「申请 + 申请人信息」，字段名与 `ApplicationView` 对齐。
#[derive(Debug, sqlx::FromRow)]
struct ApplicationRow {
    id: i64,
    applicant_user_id: i64,
    applicant_email: Option<String>,
    applicant_display_name: Option<String>,
    requested_mid: String,
    requested_name: String,
    requested_avatar_url: Option<String>,
    source_url: Option<String>,
    reason: String,
    status: String,
    canonical_streamer_id: Option<i64>,
    reviewed_by: Option<i64>,
    reviewed_at: Option<String>,
    review_message: Option<String>,
    created_at: String,
    updated_at: String,
}

impl ApplicationRow {
    fn into_view(self) -> ApplicationView {
        ApplicationView {
            id: self.id,
            applicant_user_id: self.applicant_user_id,
            applicant_email: self.applicant_email,
            applicant_display_name: self.applicant_display_name,
            requested_mid: self.requested_mid,
            requested_name: self.requested_name,
            requested_avatar_url: self.requested_avatar_url,
            source_url: self.source_url,
            reason: self.reason,
            status: self.status,
            canonical_streamer_id: self.canonical_streamer_id,
            reviewed_by: self.reviewed_by,
            reviewed_at: self.reviewed_at,
            review_message: self.review_message,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

// ---------------------------------------------------------------------------
// 内部工具
// ---------------------------------------------------------------------------

/// 构造「已存在待审核申请」领域错误，code 走 `ERR_APPLICATION_DUPLICATE`。
fn duplicate_application_error() -> AppError {
    AppError::External {
        code: ERR_APPLICATION_DUPLICATE.to_owned(),
        message: "该主播已有一条待审核的申请，请等待处理或先撤回".to_owned(),
    }
}

/// 构造「状态不允许该操作」领域错误，code 走 `ERR_APPLICATION_INVALID_STATE`。
fn invalid_state_error(current: &str) -> AppError {
    AppError::External {
        code: ERR_APPLICATION_INVALID_STATE.to_owned(),
        message: format!("申请当前状态为 {current}，不允许执行该操作"),
    }
}

/// 管理员动作的二次防线：server 层已校验，store 层再拒一次，避免绕过 handler 直接调用。
fn ensure_admin(actor: &WebActor) -> AppResult<()> {
    if actor.is_admin() {
        return Ok(());
    }
    Err(AppError::External {
        code: ERR_PERMISSION_DENIED.to_owned(),
        message: "需要管理员权限".to_owned(),
    })
}

/// `pending` / `need_info` 是「还可以被审核处理」的开放状态。
fn is_open_status(status: &str) -> bool {
    matches!(status, APPLICATION_PENDING | APPLICATION_NEED_INFO)
}

fn application_not_found(id: i64) -> AppError {
    AppError::not_found(format!("主播申请 {id}"))
}

/// 唯一索引冲突（并发下两次提交同一 MID）也翻译成领域错误码。
fn is_unique_violation(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(database) => database.message().contains("UNIQUE constraint failed"),
        _ => false,
    }
}

/// 转义 `LIKE` 通配符，配合 `ESCAPE '\'` 使用。
fn escape_like(keyword: &str) -> String {
    keyword
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// 按 `ApplicationFilter` 追加 WHERE 条件；只拼占位符，不拼用户输入。
fn push_application_filter(qb: &mut QueryBuilder<'_, Sqlite>, filter: &ApplicationFilter) {
    qb.push(" WHERE 1 = 1");
    if let Some(status) = filter.status.as_deref() {
        qb.push(" AND a.status = ").push_bind(status.to_owned());
    }
    // 用户端：只看自己的申请。
    if let Some(applicant_user_id) = filter.applicant_user_id {
        qb.push(" AND a.applicant_user_id = ")
            .push_bind(applicant_user_id);
    }
    if let Some(query) = filter.query.as_deref() {
        let keyword = query.trim();
        if !keyword.is_empty() {
            let pattern = format!("%{}%", escape_like(keyword));
            qb.push(" AND (a.requested_name LIKE ")
                .push_bind(pattern.clone())
                .push(" ESCAPE '\\' OR a.requested_mid LIKE ")
                .push_bind(pattern)
                .push(" ESCAPE '\\' OR a.reason LIKE ")
                .push_bind(format!("%{}%", escape_like(keyword)))
                .push(" ESCAPE '\\')");
        }
    }
}

/// 事务内读取申请记录（不加 JOIN，供状态机判断使用）。
async fn fetch_application_record(
    conn: &mut SqliteConnection,
    id: i64,
) -> AppResult<Option<ApplicationRecord>> {
    let sql = format!(
        "SELECT {} FROM streamer_applications WHERE id = ?",
        APPLICATION_RECORD_COLUMNS
    );
    Ok(sqlx::query_as::<_, ApplicationRecord>(&sql)
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?)
}

/// 事务内读取申请视图（带申请人邮箱 / 昵称）。
async fn fetch_application_view(
    conn: &mut SqliteConnection,
    id: i64,
) -> AppResult<Option<ApplicationView>> {
    let sql = format!(
        "SELECT {}{} WHERE a.id = ?",
        APPLICATION_VIEW_COLUMNS, APPLICATION_VIEW_FROM
    );
    let row = sqlx::query_as::<_, ApplicationRow>(&sql)
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(row.map(ApplicationRow::into_view))
}

/// 申请单的变更日志 / 审计载荷（camelCase 由 `ApplicationView` 的 serde 决定）。
fn application_payload(view: &ApplicationView) -> AppResult<serde_json::Value> {
    Ok(serde_json::to_value(view)?)
}

// ---------------------------------------------------------------------------
// 实现
// ---------------------------------------------------------------------------

impl SqliteStore {
    /// 提交主播上架申请。
    ///
    /// 事务内：查重（同申请人 + 同 `requested_mid` 且状态为 `pending` / `need_info`）→
    /// 写申请行 → 变更日志 `application` → 审计 `streamer_application.create`。
    pub async fn create_application(
        &self,
        input: &NewApplication,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<ApplicationView> {
        let requested_mid = input.requested_mid.trim().to_owned();
        let requested_name = input.requested_name.trim().to_owned();
        let reason = input.reason.trim().to_owned();
        if requested_mid.is_empty() {
            return Err(AppError::validation("申请的主播 MID 不能为空"));
        }
        if requested_name.is_empty() {
            return Err(AppError::validation("申请的主播昵称不能为空"));
        }
        if reason.is_empty() {
            return Err(AppError::validation("申请理由不能为空"));
        }
        if reason.chars().count() > MAX_REASON_CHARS {
            return Err(AppError::validation(format!(
                "申请理由最多 {} 个字符",
                MAX_REASON_CHARS
            )));
        }

        let created_at = if input.created_at.trim().is_empty() {
            now_rfc3339()
        } else {
            input.created_at.clone()
        };
        let updated_at = if input.updated_at.trim().is_empty() {
            created_at.clone()
        } else {
            input.updated_at.clone()
        };

        let mut tx = begin_immediate(self.pool()).await?;

        // 同申请人同 MID 只允许一条开放申请（docs/23 §6.4）。
        let duplicate: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM streamer_applications \
             WHERE applicant_user_id = ?1 AND requested_mid = ?2 AND status IN (?3, ?4) \
             LIMIT 1",
        )
        .bind(input.applicant_user_id)
        .bind(&requested_mid)
        .bind(APPLICATION_PENDING)
        .bind(APPLICATION_NEED_INFO)
        .fetch_optional(&mut *tx)
        .await?;
        if duplicate.is_some() {
            return Err(duplicate_application_error());
        }

        let inserted = sqlx::query(
            "INSERT INTO streamer_applications (applicant_user_id, requested_mid, requested_name, \
             requested_avatar_url, source_url, reason, status, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )
        .bind(input.applicant_user_id)
        .bind(&requested_mid)
        .bind(&requested_name)
        .bind(&input.requested_avatar_url)
        .bind(&input.source_url)
        .bind(&reason)
        .bind(APPLICATION_PENDING)
        .bind(&created_at)
        .bind(&updated_at)
        .execute(&mut *tx)
        .await;

        let id = match inserted {
            Ok(result) => result.last_insert_rowid(),
            Err(error) => {
                // 兜底：并发提交撞上部分唯一索引时也返回同一个领域错误码。
                if is_unique_violation(&error) {
                    return Err(duplicate_application_error());
                }
                return Err(error.into());
            }
        };

        let view = fetch_application_view(&mut tx, id)
            .await?
            .ok_or_else(|| application_not_found(id))?;
        let payload = application_payload(&view)?;

        let entry = NewChangeEntry::upsert(
            CHANGE_APPLICATION,
            ENTITY_APPLICATION,
            id.to_string(),
            payload.clone(),
        )
        .for_user(view.applicant_user_id);
        append_web_change(&mut tx, &entry).await?;

        let mut audit_input = actor.audit_input(
            ACTION_APPLICATION_CREATE,
            ENTITY_APPLICATION,
            Some(id.to_string()),
        );
        audit_input.application_id = Some(id);
        audit_input.after_json = Some(payload.to_string());
        append_audit(&mut tx, audit, &audit_input).await?;

        tx.commit().await?;
        Ok(view)
    }

    /// 管理员 / 用户端共用的申请列表：`created_at DESC`，返回 (当前页, 同条件总数)。
    pub async fn list_applications(
        &self,
        filter: &ApplicationFilter,
        limit: i64,
        offset: i64,
    ) -> AppResult<(Vec<ApplicationView>, i64)> {
        let limit = limit.clamp(1, MAX_LIST_LIMIT);
        let offset = offset.max(0);

        let mut count_builder = QueryBuilder::<Sqlite>::new("SELECT COUNT(*)");
        count_builder.push(APPLICATION_VIEW_FROM);
        push_application_filter(&mut count_builder, filter);
        let total: i64 = count_builder
            .build_query_scalar()
            .fetch_one(self.pool())
            .await?;

        let mut builder = QueryBuilder::<Sqlite>::new("SELECT ");
        builder.push(APPLICATION_VIEW_COLUMNS);
        builder.push(APPLICATION_VIEW_FROM);
        push_application_filter(&mut builder, filter);
        builder.push(" ORDER BY a.created_at DESC, a.id DESC LIMIT ");
        builder.push_bind(limit);
        builder.push(" OFFSET ");
        builder.push_bind(offset);

        let rows = builder
            .build_query_as::<ApplicationRow>()
            .fetch_all(self.pool())
            .await?;
        Ok((
            rows.into_iter().map(ApplicationRow::into_view).collect(),
            total,
        ))
    }

    /// 读取申请记录（不含申请人联系信息）；不存在返回 `None`，由调用方决定 404 口径。
    pub async fn application_record(&self, id: i64) -> AppResult<Option<ApplicationRecord>> {
        let sql = format!(
            "SELECT {} FROM streamer_applications WHERE id = ?",
            APPLICATION_RECORD_COLUMNS
        );
        Ok(sqlx::query_as::<_, ApplicationRecord>(&sql)
            .bind(id)
            .fetch_optional(self.pool())
            .await?)
    }

    /// 读取申请视图（带申请人邮箱 / 昵称）。
    pub async fn application_view(&self, id: i64) -> AppResult<Option<ApplicationView>> {
        let sql = format!(
            "SELECT {}{} WHERE a.id = ?",
            APPLICATION_VIEW_COLUMNS, APPLICATION_VIEW_FROM
        );
        let row = sqlx::query_as::<_, ApplicationRow>(&sql)
            .bind(id)
            .fetch_optional(self.pool())
            .await?;
        Ok(row.map(ApplicationRow::into_view))
    }

    /// 申请人在 `need_info` 状态下补充材料：更新理由 / 来源链接后回到 `pending`。
    ///
    /// 只有申请人本人可以补充；非本人按 404 处理，不泄漏申请是否存在（docs/24 §0）。
    pub async fn supplement_application(
        &self,
        id: i64,
        applicant_user_id: i64,
        reason: &str,
        source_url: Option<&str>,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<ApplicationView> {
        let reason = reason.trim().to_owned();
        if reason.is_empty() {
            return Err(AppError::validation("补充说明不能为空"));
        }
        if reason.chars().count() > MAX_REASON_CHARS {
            return Err(AppError::validation(format!(
                "补充说明最多 {} 个字符",
                MAX_REASON_CHARS
            )));
        }

        let mut tx = begin_immediate(self.pool()).await?;
        let record = fetch_application_record(&mut tx, id)
            .await?
            .ok_or_else(|| application_not_found(id))?;
        if record.applicant_user_id != applicant_user_id {
            return Err(application_not_found(id));
        }
        if record.status != APPLICATION_NEED_INFO {
            return Err(invalid_state_error(&record.status));
        }

        let now = now_rfc3339();
        let updated = sqlx::query(
            "UPDATE streamer_applications SET reason = ?1, source_url = ?2, status = ?3, \
             updated_at = ?4 WHERE id = ?5",
        )
        .bind(&reason)
        .bind(source_url)
        .bind(APPLICATION_PENDING)
        .bind(&now)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(application_not_found(id));
        }

        let view = fetch_application_view(&mut tx, id)
            .await?
            .ok_or_else(|| application_not_found(id))?;
        let payload = application_payload(&view)?;

        let entry = NewChangeEntry::upsert(
            CHANGE_APPLICATION,
            ENTITY_APPLICATION,
            id.to_string(),
            payload.clone(),
        )
        .for_user(view.applicant_user_id);
        append_web_change(&mut tx, &entry).await?;

        // 白名单没有 streamer_application.update，补充资料复用 create 动作。
        let mut audit_input = actor.audit_input(
            ACTION_APPLICATION_CREATE,
            ENTITY_APPLICATION,
            Some(id.to_string()),
        );
        audit_input.application_id = Some(id);
        audit_input.before_json = Some(
            serde_json::json!({ "status": record.status, "reason": record.reason }).to_string(),
        );
        audit_input.after_json = Some(payload.to_string());
        append_audit(&mut tx, audit, &audit_input).await?;

        tx.commit().await?;
        Ok(view)
    }

    /// 申请人撤回申请：`pending` / `need_info` → `cancelled`。
    pub async fn cancel_application(
        &self,
        id: i64,
        applicant_user_id: i64,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<ApplicationView> {
        let mut tx = begin_immediate(self.pool()).await?;
        let record = fetch_application_record(&mut tx, id)
            .await?
            .ok_or_else(|| application_not_found(id))?;
        if record.applicant_user_id != applicant_user_id {
            return Err(application_not_found(id));
        }
        if !is_open_status(&record.status) {
            return Err(invalid_state_error(&record.status));
        }

        let now = now_rfc3339();
        let updated = sqlx::query(
            "UPDATE streamer_applications SET status = ?1, updated_at = ?2 WHERE id = ?3",
        )
        .bind(APPLICATION_CANCELLED)
        .bind(&now)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(application_not_found(id));
        }

        let view = fetch_application_view(&mut tx, id)
            .await?
            .ok_or_else(|| application_not_found(id))?;
        let payload = application_payload(&view)?;

        let entry = NewChangeEntry::upsert(
            CHANGE_APPLICATION,
            ENTITY_APPLICATION,
            id.to_string(),
            payload.clone(),
        )
        .for_user(view.applicant_user_id);
        append_web_change(&mut tx, &entry).await?;

        let mut audit_input = actor.audit_input(
            ACTION_APPLICATION_CANCEL,
            ENTITY_APPLICATION,
            Some(id.to_string()),
        );
        audit_input.application_id = Some(id);
        audit_input.before_json = Some(serde_json::json!({ "status": record.status }).to_string());
        audit_input.after_json = Some(payload.to_string());
        append_audit(&mut tx, audit, &audit_input).await?;

        tx.commit().await?;
        Ok(view)
    }

    /// 管理员拒绝申请：写 `reviewed_by` / `reviewed_at` / `review_message`，并给申请人发站内通知。
    pub async fn reject_application(
        &self,
        id: i64,
        message: &str,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<ApplicationView> {
        ensure_admin(actor)?;
        let message = message.trim().to_owned();
        if message.is_empty() {
            return Err(AppError::validation("拒绝申请必须填写原因"));
        }

        let mut tx = begin_immediate(self.pool()).await?;
        let record = fetch_application_record(&mut tx, id)
            .await?
            .ok_or_else(|| application_not_found(id))?;
        if !is_open_status(&record.status) {
            return Err(invalid_state_error(&record.status));
        }

        let now = now_rfc3339();
        let updated = sqlx::query(
            "UPDATE streamer_applications SET status = ?1, reviewed_by = ?2, reviewed_at = ?3, \
             review_message = ?4, updated_at = ?5 WHERE id = ?6",
        )
        .bind(APPLICATION_REJECTED)
        .bind(actor.user_id)
        .bind(&now)
        .bind(&message)
        .bind(&now)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(application_not_found(id));
        }

        let notification = NewNotification {
            user_id: record.applicant_user_id,
            kind: NOTIFICATION_APPLICATION_UPDATE.to_owned(),
            title: "主播上架申请未通过".to_owned(),
            body: format!(
                "你提交的主播「{}」上架申请未通过。原因：{}",
                record.requested_name, message
            ),
            related_type: Some(ENTITY_APPLICATION.to_owned()),
            related_id: Some(id),
            dedupe_key: format!("app:{}:{}", id, APPLICATION_REJECTED),
            created_at: now.clone(),
            expires_at: None,
        };
        append_notification(&mut tx, &notification).await?;

        let view = fetch_application_view(&mut tx, id)
            .await?
            .ok_or_else(|| application_not_found(id))?;
        let payload = application_payload(&view)?;

        let entry = NewChangeEntry::upsert(
            CHANGE_APPLICATION,
            ENTITY_APPLICATION,
            id.to_string(),
            payload.clone(),
        )
        .for_user(view.applicant_user_id);
        append_web_change(&mut tx, &entry).await?;

        let mut audit_input = actor.audit_input(
            ACTION_APPLICATION_REJECT,
            ENTITY_APPLICATION,
            Some(id.to_string()),
        );
        audit_input.application_id = Some(id);
        audit_input.before_json = Some(serde_json::json!({ "status": record.status }).to_string());
        audit_input.after_json = Some(payload.to_string());
        append_audit(&mut tx, audit, &audit_input).await?;

        tx.commit().await?;
        Ok(view)
    }

    /// 管理员要求申请人补充资料：`pending` / `need_info` → `need_info`，并给申请人发站内通知。
    pub async fn request_application_info(
        &self,
        id: i64,
        message: &str,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<ApplicationView> {
        ensure_admin(actor)?;
        let message = message.trim().to_owned();
        if message.is_empty() {
            return Err(AppError::validation("要求补充资料必须填写说明"));
        }

        let mut tx = begin_immediate(self.pool()).await?;
        let record = fetch_application_record(&mut tx, id)
            .await?
            .ok_or_else(|| application_not_found(id))?;
        if !is_open_status(&record.status) {
            return Err(invalid_state_error(&record.status));
        }

        let now = now_rfc3339();
        let updated = sqlx::query(
            "UPDATE streamer_applications SET status = ?1, reviewed_by = ?2, reviewed_at = ?3, \
             review_message = ?4, updated_at = ?5 WHERE id = ?6",
        )
        .bind(APPLICATION_NEED_INFO)
        .bind(actor.user_id)
        .bind(&now)
        .bind(&message)
        .bind(&now)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(application_not_found(id));
        }

        let notification = NewNotification {
            user_id: record.applicant_user_id,
            kind: NOTIFICATION_APPLICATION_UPDATE.to_owned(),
            title: "主播上架申请需要补充资料".to_owned(),
            body: format!(
                "你提交的主播「{}」上架申请需要补充资料：{}。请补充后重新提交。",
                record.requested_name, message
            ),
            related_type: Some(ENTITY_APPLICATION.to_owned()),
            related_id: Some(id),
            dedupe_key: format!("app:{}:{}", id, APPLICATION_NEED_INFO),
            created_at: now.clone(),
            expires_at: None,
        };
        append_notification(&mut tx, &notification).await?;

        let view = fetch_application_view(&mut tx, id)
            .await?
            .ok_or_else(|| application_not_found(id))?;
        let payload = application_payload(&view)?;

        let entry = NewChangeEntry::upsert(
            CHANGE_APPLICATION,
            ENTITY_APPLICATION,
            id.to_string(),
            payload.clone(),
        )
        .for_user(view.applicant_user_id);
        append_web_change(&mut tx, &entry).await?;

        let mut audit_input = actor.audit_input(
            ACTION_APPLICATION_REQUEST_INFO,
            ENTITY_APPLICATION,
            Some(id.to_string()),
        );
        audit_input.application_id = Some(id);
        audit_input.before_json = Some(serde_json::json!({ "status": record.status }).to_string());
        audit_input.after_json = Some(payload.to_string());
        append_audit(&mut tx, audit, &audit_input).await?;

        tx.commit().await?;
        Ok(view)
    }

    /// 审核通过：一个事务内完成「上架 → 授权维护 → 默认订阅 → 申请落章 → 通知 → 变更日志 → 提权 → 审计」。
    ///
    /// 顺序严格固定：任何一步失败都整体回滚，不会出现主播已上架而申请人没有维护权的中间状态
    /// （docs/23 §6.4、docs/24 §3.3）。
    pub async fn approve_application(
        &self,
        id: i64,
        streamer_id: i64,
        message: Option<&str>,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<ApplicationView> {
        ensure_admin(actor)?;
        if streamer_id <= 0 {
            return Err(AppError::validation("上架的主播 ID 不合法"));
        }

        let mut tx = begin_immediate(self.pool()).await?;

        // a. 读申请并校验状态。
        let record = fetch_application_record(&mut tx, id)
            .await?
            .ok_or_else(|| application_not_found(id))?;
        if !is_open_status(&record.status) {
            return Err(invalid_state_error(&record.status));
        }
        let applicant_user_id = record.applicant_user_id;
        let now = now_rfc3339();
        let review_message = message
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);

        // b. 上架主播目录。
        crate::store::web_catalog::upsert_catalog_row(
            &mut tx,
            streamer_id,
            CATALOG_LISTED,
            actor.user_id,
        )
        .await?;

        // c. 授予申请人该主播的维护权限（来源 application_approval，回填申请 ID）。
        crate::store::web_catalog::grant_manager_row(
            &mut tx,
            applicant_user_id,
            streamer_id,
            MANAGER_SOURCE_APPLICATION,
            Some(id),
            actor.user_id,
        )
        .await?;

        // d. 写入默认订阅。
        crate::store::web_catalog::insert_subscription_row(&mut tx, applicant_user_id, streamer_id)
            .await?;

        // e. 申请落章。
        let updated = sqlx::query(
            "UPDATE streamer_applications SET status = ?1, canonical_streamer_id = ?2, \
             reviewed_by = ?3, reviewed_at = ?4, review_message = ?5, updated_at = ?6 WHERE id = ?7",
        )
        .bind(APPLICATION_APPROVED)
        .bind(streamer_id)
        .bind(actor.user_id)
        .bind(&now)
        .bind(&review_message)
        .bind(&now)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(application_not_found(id));
        }

        // f. 通知申请人：已上架并授予维护权限。
        let notification = NewNotification {
            user_id: applicant_user_id,
            kind: NOTIFICATION_APPLICATION_UPDATE.to_owned(),
            title: "主播上架申请已通过".to_owned(),
            body: format!(
                "你提交的主播「{}」已上架，并已授予你该主播的维护权限，可以去维护它的日程了。",
                record.requested_name
            ),
            related_type: Some(ENTITY_APPLICATION.to_owned()),
            related_id: Some(id),
            dedupe_key: format!("app:{}:{}", id, APPLICATION_APPROVED),
            created_at: now.clone(),
            expires_at: None,
        };
        append_notification(&mut tx, &notification).await?;

        let view = fetch_application_view(&mut tx, id)
            .await?
            .ok_or_else(|| application_not_found(id))?;
        let payload = application_payload(&view)?;

        // g. 三条变更日志：目录 / 订阅 / 申请。
        let catalog_change = NewChangeEntry::upsert(
            CHANGE_CATALOG,
            ENTITY_STREAMER,
            streamer_id.to_string(),
            serde_json::json!({
                "streamerId": streamer_id,
                "catalogStatus": CATALOG_LISTED,
                "applicationId": id,
            }),
        )
        .for_streamer(streamer_id)
        .requires_subscription(false);
        append_web_change(&mut tx, &catalog_change).await?;

        let subscription_change = NewChangeEntry::upsert(
            CHANGE_SUBSCRIPTION,
            ENTITY_SUBSCRIPTION,
            streamer_id.to_string(),
            serde_json::json!({
                "streamerId": streamer_id,
                "userId": applicant_user_id,
                "applicationId": id,
            }),
        )
        .for_streamer(streamer_id)
        .for_user(applicant_user_id)
        .requires_subscription(false);
        append_web_change(&mut tx, &subscription_change).await?;

        let application_change = NewChangeEntry::upsert(
            CHANGE_APPLICATION,
            ENTITY_APPLICATION,
            id.to_string(),
            payload.clone(),
        )
        .for_user(applicant_user_id);
        append_web_change(&mut tx, &application_change).await?;

        // h. 提权版本：让在线会话重新拉权限快照。
        bump_permission_version(&mut tx).await?;

        // i. 审计：申请 / 主播 / 申请人三者都要能在一条事件里追溯。
        let mut audit_input = actor.audit_input(
            ACTION_APPLICATION_APPROVE,
            ENTITY_APPLICATION,
            Some(id.to_string()),
        );
        audit_input.application_id = Some(id);
        audit_input.streamer_id = Some(streamer_id);
        audit_input.before_json = Some(serde_json::json!({ "status": record.status }).to_string());
        audit_input.after_json = Some(
            serde_json::json!({
                "streamerId": streamer_id,
                "userId": applicant_user_id,
                "applicationId": id,
            })
            .to_string(),
        );
        append_audit(&mut tx, audit, &audit_input).await?;

        tx.commit().await?;
        Ok(view)
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::{ROLE_ADMIN, ROLE_USER};

    /// 内存库：显式跑一次 Web schema 初始化，避免依赖 `store::initialize` 的调用顺序。
    async fn test_store() -> SqliteStore {
        let store = SqliteStore::in_memory().await.expect("初始化内存库");
        {
            let mut conn = store.pool().acquire().await.expect("取连接");
            crate::web::schema::initialize_web(&mut conn)
                .await
                .expect("初始化 Web schema");
        }
        store
    }

    fn test_audit_key() -> AuditKey {
        AuditKey::new("test-audit-key", b"test-audit-secret".to_vec())
    }

    /// 维护授权行的断言视图（避免测试里依赖元组 `FromRow`）。
    #[derive(Debug, sqlx::FromRow)]
    struct ManagerRow {
        active: i64,
        source: String,
        application_id: Option<i64>,
    }

    /// 审计行的断言视图。
    #[derive(Debug, sqlx::FromRow)]
    struct ApprovalAuditRow {
        action: String,
        streamer_id: Option<i64>,
    }

    async fn seed_user(store: &SqliteStore, id: i64, email: &str, role: &str) {
        let now = now_rfc3339();
        let display_name = format!("用户{id}");
        sqlx::query(
            "INSERT INTO web_users (id, email, email_normalized, display_name, password_hash, \
             role, status, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'active', ?7, ?8)",
        )
        .bind(id)
        .bind(email)
        .bind(email)
        .bind(&display_name)
        .bind("test-password-hash")
        .bind(role)
        .bind(&now)
        .bind(&now)
        .execute(store.pool())
        .await
        .expect("插入 web_users");
    }

    async fn seed_streamer(store: &SqliteStore, id: i64, mid: &str, name: &str) {
        let now = now_rfc3339();
        sqlx::query(
            "INSERT INTO streamers (id, mid, name, avatar_url, created_at, updated_at) \
             VALUES (?1, ?2, ?3, '', ?4, ?5)",
        )
        .bind(id)
        .bind(mid)
        .bind(name)
        .bind(&now)
        .bind(&now)
        .execute(store.pool())
        .await
        .expect("插入 streamers");
    }

    fn new_application(applicant_user_id: i64, mid: &str, name: &str) -> NewApplication {
        let now = now_rfc3339();
        NewApplication {
            applicant_user_id,
            requested_mid: mid.to_owned(),
            requested_name: name.to_owned(),
            requested_avatar_url: None,
            source_url: Some(format!("https://space.bilibili.com/{mid}")),
            reason: "这位主播的日程信息我想参与维护，愿意长期跟进直播与活动安排。".to_owned(),
            created_at: now.clone(),
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn create_application_rejects_duplicate_open_mid() {
        let store = test_store().await;
        let audit = test_audit_key();
        seed_user(&store, 1, "applicant@example.com", ROLE_USER).await;
        let actor = WebActor::new(1, ROLE_USER);
        let input = new_application(1, "672342685", "嘉然今天吃什么");

        let created = store
            .create_application(&input, &actor, &audit)
            .await
            .expect("首次提交应当成功");
        assert_eq!(created.status, APPLICATION_PENDING);
        assert_eq!(created.applicant_user_id, 1);
        // LEFT JOIN web_users 填充申请人信息。
        assert_eq!(
            created.applicant_email.as_deref(),
            Some("applicant@example.com")
        );

        let error = store
            .create_application(&input, &actor, &audit)
            .await
            .expect_err("重复提交必须失败");
        match error {
            AppError::External { code, .. } => {
                assert_eq!(code, ERR_APPLICATION_DUPLICATE);
            }
            other => panic!("错误类型不符合预期: {other:?}"),
        }

        let (rows, total) = store
            .list_applications(&ApplicationFilter::default(), 20, 0)
            .await
            .expect("申请列表");
        assert_eq!(total, 1);
        assert_eq!(rows.len(), 1);
    }

    #[tokio::test]
    async fn list_applications_scopes_to_applicant() {
        let store = test_store().await;
        let audit = test_audit_key();
        seed_user(&store, 1, "a@example.com", ROLE_USER).await;
        seed_user(&store, 2, "b@example.com", ROLE_USER).await;

        let actor_a = WebActor::new(1, ROLE_USER);
        let actor_b = WebActor::new(2, ROLE_USER);
        store
            .create_application(&new_application(1, "111", "主播甲"), &actor_a, &audit)
            .await
            .expect("A 提交");
        store
            .create_application(&new_application(2, "222", "主播乙"), &actor_b, &audit)
            .await
            .expect("B 提交");

        let scoped = ApplicationFilter {
            applicant_user_id: Some(1),
            ..Default::default()
        };
        let (rows, total) = store.list_applications(&scoped, 20, 0).await.expect("列表");
        assert_eq!(total, 1);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].requested_mid, "111");
    }

    #[tokio::test]
    async fn approve_application_writes_catalog_manager_subscription_and_notification() {
        let store = test_store().await;
        let audit = test_audit_key();
        seed_user(&store, 1, "applicant@example.com", ROLE_USER).await;
        seed_user(&store, 2, "admin@example.com", ROLE_ADMIN).await;
        seed_streamer(&store, 100, "672342685", "嘉然今天吃什么").await;

        let applicant_actor = WebActor::new(1, ROLE_USER);
        let admin_actor = WebActor::new(2, ROLE_ADMIN);
        let created = store
            .create_application(
                &new_application(1, "672342685", "嘉然今天吃什么"),
                &applicant_actor,
                &audit,
            )
            .await
            .expect("提交申请");

        let approved = store
            .approve_application(created.id, 100, Some("欢迎加入"), &admin_actor, &audit)
            .await
            .expect("审核通过");
        assert_eq!(approved.status, APPLICATION_APPROVED);
        assert_eq!(approved.canonical_streamer_id, Some(100));
        assert_eq!(approved.reviewed_by, Some(2));
        assert_eq!(approved.review_message.as_deref(), Some("欢迎加入"));

        // 目录：listed 行。
        let catalog_status: Option<String> = sqlx::query_scalar(
            "SELECT catalog_status FROM streamer_catalog WHERE streamer_id = ?1",
        )
        .bind(100_i64)
        .fetch_optional(store.pool())
        .await
        .expect("查询目录");
        assert_eq!(catalog_status.as_deref(), Some(CATALOG_LISTED));

        // 维护授权：active 行，来源 application_approval，回填申请 ID。
        let manager: Option<ManagerRow> = sqlx::query_as(
            "SELECT active, source, application_id FROM streamer_managers \
             WHERE user_id = ?1 AND streamer_id = ?2",
        )
        .bind(1_i64)
        .bind(100_i64)
        .fetch_optional(store.pool())
        .await
        .expect("查询维护授权");
        let manager = manager.expect("必须写入维护授权");
        assert_eq!(manager.active, 1);
        assert_eq!(manager.source, MANAGER_SOURCE_APPLICATION);
        assert_eq!(manager.application_id, Some(created.id));

        // 默认订阅。
        let subscriptions: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM user_streamers WHERE user_id = ?1 AND streamer_id = ?2",
        )
        .bind(1_i64)
        .bind(100_i64)
        .fetch_one(store.pool())
        .await
        .expect("查询订阅");
        assert_eq!(subscriptions, 1);

        // 站内通知：同一审批只写一条。
        let notifications: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM user_notifications WHERE user_id = ?1 AND kind = ?2",
        )
        .bind(1_i64)
        .bind(NOTIFICATION_APPLICATION_UPDATE)
        .fetch_one(store.pool())
        .await
        .expect("查询通知");
        assert_eq!(notifications, 1);

        // 审计：审批事件落库且指向申请与主播。
        let audit_row: Option<ApprovalAuditRow> =
            sqlx::query_as("SELECT action, streamer_id FROM audit_events WHERE action = ?1")
                .bind(ACTION_APPLICATION_APPROVE)
                .fetch_optional(store.pool())
                .await
                .expect("查询审计");
        let audit_row = audit_row.expect("必须写入审批审计");
        assert_eq!(audit_row.action, ACTION_APPLICATION_APPROVE);
        assert_eq!(audit_row.streamer_id, Some(100));

        // 状态机：已通过的申请不能再通过一次。
        let error = store
            .approve_application(created.id, 100, None, &admin_actor, &audit)
            .await
            .expect_err("重复审批必须失败");
        match error {
            AppError::External { code, .. } => assert_eq!(code, ERR_APPLICATION_INVALID_STATE),
            other => panic!("错误类型不符合预期: {other:?}"),
        }
    }

    #[tokio::test]
    async fn non_admin_cannot_review_application() {
        let store = test_store().await;
        let audit = test_audit_key();
        seed_user(&store, 1, "applicant@example.com", ROLE_USER).await;
        let actor = WebActor::new(1, ROLE_USER);
        let created = store
            .create_application(&new_application(1, "333", "主播丙"), &actor, &audit)
            .await
            .expect("提交申请");

        let error = store
            .reject_application(created.id, "资料不足", &actor, &audit)
            .await
            .expect_err("普通用户不能审核");
        match error {
            AppError::External { code, .. } => assert_eq!(code, ERR_PERMISSION_DENIED),
            other => panic!("错误类型不符合预期: {other:?}"),
        }
    }

    #[tokio::test]
    async fn supplement_requires_need_info_state() {
        let store = test_store().await;
        let audit = test_audit_key();
        seed_user(&store, 1, "applicant@example.com", ROLE_USER).await;
        seed_user(&store, 2, "admin@example.com", ROLE_ADMIN).await;
        let applicant_actor = WebActor::new(1, ROLE_USER);
        let admin_actor = WebActor::new(2, ROLE_ADMIN);

        let created = store
            .create_application(
                &new_application(1, "444", "主播丁"),
                &applicant_actor,
                &audit,
            )
            .await
            .expect("提交申请");

        // pending 状态下不能补充资料。
        let error = store
            .supplement_application(created.id, 1, "补充说明", None, &applicant_actor, &audit)
            .await
            .expect_err("pending 状态不能补充");
        match error {
            AppError::External { code, .. } => assert_eq!(code, ERR_APPLICATION_INVALID_STATE),
            other => panic!("错误类型不符合预期: {other:?}"),
        }

        // 管理员要求补充后回到 need_info，此时可以补充且状态回到 pending。
        store
            .request_application_info(created.id, "请补充官方账号链接", &admin_actor, &audit)
            .await
            .expect("要求补充资料");
        let supplemented = store
            .supplement_application(
                created.id,
                1,
                "已补充官方账号链接与直播时间",
                Some("https://space.bilibili.com/444"),
                &applicant_actor,
                &audit,
            )
            .await
            .expect("补充资料");
        assert_eq!(supplemented.status, APPLICATION_PENDING);
        assert_eq!(
            supplemented.reason,
            "已补充官方账号链接与直播时间".to_owned()
        );
    }
}
