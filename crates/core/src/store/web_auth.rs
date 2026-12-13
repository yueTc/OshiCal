//! Core 多用户 Web 存储层（A1）：用户、会话、验证码、设备、幂等回执与 web_settings。
//!
//! 职责：
//! - `web_users`：创建（邮箱唯一冲突转 `EMAIL_TAKEN`）、按 id/规范化邮箱查询、口令/展示名/
//!   角色/状态变更、登录成功与失败计数、注销后的匿名化；
//! - `user_sessions`：签发、按 `token_hash` JOIN 反查会话与用户、节流触摸、单条/批量撤销、清理；
//! - `auth_codes`：写入、同邮箱/同 IP 计数（供 60 秒冷却与每日额度使用）、尝试计数、消费、
//!   失效与清理；
//! - `web_devices`：按 `(user_id, device_id)` upsert、ACK 序列单调推进、撤销与列表；
//! - `web_mutation_receipts`：按 `(user_id, mutation_id)` 读取回执、写入回执（`DO NOTHING`）与清理；
//! - `web_settings`：通用键值读写，以及 `permission_version` / `setup_closed` 的语义封装。
//!
//! 事务边界：本模块不自行开启事务，全部方法都是"单条写入 + 紧邻的读取"。注册（建用户 + 建会话）、
//! 登录（写会话 + `last_login_at`）、改口令（改 `password_hash` + 撤销其它会话）、停用/删除
//! （改 `web_users` + 撤销会话）等跨表原子性由 server 侧 `begin_immediate` 事务负责；审计与通知
//! 同样由 server 侧在同一事务内追加。
//!
//! 依赖：`crate::web`（共享行结构、输入结构、DTO、常量与 `now_rfc3339`）与 `crate::web::schema`
//! （`SETTING_*` 常量；建表与默认值由 `SqliteStore::initialize` 调 `initialize_web` 落库）。
//!
//! 时间统一为 RFC3339 UTC 字符串，写入时一律使用 `crate::web::now_rfc3339()`；可直接按字符串
//! 比较先后（同一 offset 下字典序即时间序）。

use chrono::{Duration, Utc};
use sqlx::{QueryBuilder, Sqlite};

use crate::error::{AppError, AppResult};
use crate::web::schema::{SETTING_PERMISSION_VERSION, SETTING_SETUP_CLOSED};
use crate::web::{
    is_valid_role, is_valid_user_status, now_rfc3339, AuthCodeRecord, MutationReceiptRecord,
    NewAuthCode, NewWebDevice, NewWebSession, NewWebUser, WebDeviceRecord, WebSessionRecord,
    WebUserFilter, WebUserRecord, WebUserView, ERR_DISPLAY_NAME_INVALID, ERR_EMAIL_TAKEN,
    ERR_INVALID_STATE, ERR_USER_NOT_FOUND, ROLE_ADMIN, USER_STATUS_ACTIVE, USER_STATUS_DELETED,
    USER_STATUS_DISABLED,
};

use super::SqliteStore;

// ---------------------------------------------------------------------------
// SQL 片段（列名与 `web/schema.rs` 建表语句逐字对应）
// ---------------------------------------------------------------------------

const SELECT_WEB_USER: &str = r#"SELECT id, email, email_normalized, display_name, password_hash, role,
       status, email_verified_at, last_login_at, failed_login_count, locked_until, disabled_at,
       deleted_at, anonymized_at, created_at, updated_at
FROM web_users"#;

const SELECT_WEB_SESSION: &str = r#"SELECT id, user_id, token_hash, csrf_hash, created_at,
       last_seen_at, expires_at, revoked_at, ip_hash, user_agent_hash
FROM user_sessions"#;

const SELECT_AUTH_CODE: &str = r#"SELECT id, email, purpose, code_hash, expires_at, attempt_count,
       consumed_at, request_ip_hash, created_at
FROM auth_codes"#;

const SELECT_WEB_DEVICE: &str = r#"SELECT id, user_id, device_id, name, platform, app_version,
       last_seen_at, last_ack_seq, created_at, revoked_at
FROM web_devices"#;

const SELECT_MUTATION_RECEIPT: &str = r#"SELECT id, user_id, device_id, mutation_id, entity_type,
       operation, request_hash, result_json, applied_at, created_at
FROM web_mutation_receipts"#;

/// 会话 + 用户的一次 JOIN；列名缀区分两侧，供 [`SessionUserRow`] 反序列化。
const SELECT_SESSION_WITH_USER: &str = r#"SELECT
    s.id                 AS session_id,
    s.user_id            AS session_user_id,
    s.token_hash         AS session_token_hash,
    s.csrf_hash          AS session_csrf_hash,
    s.created_at         AS session_created_at,
    s.last_seen_at       AS session_last_seen_at,
    s.expires_at         AS session_expires_at,
    s.revoked_at         AS session_revoked_at,
    s.ip_hash            AS session_ip_hash,
    s.user_agent_hash    AS session_user_agent_hash,
    u.id                 AS user_id,
    u.email              AS user_email,
    u.email_normalized   AS user_email_normalized,
    u.display_name       AS user_display_name,
    u.password_hash      AS user_password_hash,
    u.role               AS user_role,
    u.status             AS user_status,
    u.email_verified_at  AS user_email_verified_at,
    u.last_login_at      AS user_last_login_at,
    u.failed_login_count AS user_failed_login_count,
    u.locked_until       AS user_locked_until,
    u.disabled_at        AS user_disabled_at,
    u.deleted_at         AS user_deleted_at,
    u.anonymized_at      AS user_anonymized_at,
    u.created_at         AS user_created_at,
    u.updated_at         AS user_updated_at
FROM user_sessions s
JOIN web_users u ON u.id = s.user_id"#;

/// 用户列表基数查询，三个统计列由相关子查询提供。
const USER_LIST_SQL: &str = r#"SELECT
    u.id,
    u.email,
    u.display_name,
    u.role,
    u.status,
    u.email_verified_at,
    u.last_login_at,
    u.disabled_at,
    u.created_at,
    u.updated_at,
    (SELECT COUNT(*) FROM user_streamers s
      WHERE s.user_id = u.id)                               AS subscription_count,
    (SELECT COUNT(*) FROM streamer_managers m
      WHERE m.user_id = u.id AND m.active = 1)              AS managed_streamer_count,
    (SELECT COUNT(*) FROM streamer_applications a
      WHERE a.applicant_user_id = u.id
        AND a.status IN ('pending', 'need_info'))           AS open_application_count
FROM web_users u"#;

/// 验证码限流计数：一次查询同时给出「同邮箱」与「同 IP」两个计数。
const COUNT_AUTH_CODES_SQL: &str = r#"SELECT
    (SELECT COUNT(*) FROM auth_codes
      WHERE purpose = ? AND email = ? AND created_at >= ?) AS email_count,
    (SELECT COUNT(*) FROM auth_codes
      WHERE purpose = ? AND request_ip_hash = ? AND created_at >= ?) AS ip_count"#;

/// 已撤销/已过期记录保留 7 天，便于事后排查。
const PRUNE_RETENTION_DAYS: i64 = 7;

/// 展示名长度上限（按字符计）。
const MAX_DISPLAY_NAME_CHARS: usize = 64;

/// 列表查询的 limit 硬上限，避免单次拉全表。
const MAX_LIST_LIMIT: i64 = 500;

// ---------------------------------------------------------------------------
// 返回结构
// ---------------------------------------------------------------------------

/// 一次登录失败后的计数与锁定状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebLoginFailure {
    /// 本次失败后的累计次数；触发锁定时返回触发那次的值（随后库内已归零）。
    pub failed_count: i64,
    /// 触发锁定时的解锁时间（RFC3339 UTC），未锁定为 `None`。
    pub locked_until: Option<String>,
}

/// 验证码按邮箱与按 IP 的用量计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthCodeUsage {
    /// 同一 purpose + 同一邮箱、`created_at >= since` 的条数。
    pub email_count: i64,
    /// 同一 purpose + 同一请求 IP 哈希、`created_at >= since` 的条数。
    pub ip_count: i64,
}

// ---------------------------------------------------------------------------
// 私有行结构
// ---------------------------------------------------------------------------

/// 用户列表行：`WebUserRecord` 去掉 `password_hash`，再追加三个统计列。
#[derive(Debug, sqlx::FromRow)]
struct UserListRow {
    id: i64,
    email: String,
    display_name: String,
    role: String,
    status: String,
    email_verified_at: Option<String>,
    last_login_at: Option<String>,
    disabled_at: Option<String>,
    created_at: String,
    updated_at: String,
    subscription_count: i64,
    managed_streamer_count: i64,
    open_application_count: i64,
}

impl UserListRow {
    fn into_view(self) -> WebUserView {
        WebUserView {
            id: self.id,
            email: self.email,
            display_name: self.display_name,
            role: self.role,
            status: self.status,
            email_verified_at: self.email_verified_at,
            last_login_at: self.last_login_at,
            disabled_at: self.disabled_at,
            created_at: self.created_at,
            updated_at: self.updated_at,
            subscription_count: self.subscription_count,
            managed_streamer_count: self.managed_streamer_count,
            open_application_count: self.open_application_count,
        }
    }
}

/// 会话 + 用户 JOIN 行；两个共享行结构都从这里手工映射。
#[derive(Debug, sqlx::FromRow)]
struct SessionUserRow {
    session_id: i64,
    session_user_id: i64,
    session_token_hash: String,
    session_csrf_hash: String,
    session_created_at: String,
    session_last_seen_at: Option<String>,
    session_expires_at: String,
    session_revoked_at: Option<String>,
    session_ip_hash: Option<String>,
    session_user_agent_hash: Option<String>,
    user_id: i64,
    user_email: String,
    user_email_normalized: String,
    user_display_name: String,
    user_password_hash: String,
    user_role: String,
    user_status: String,
    user_email_verified_at: Option<String>,
    user_last_login_at: Option<String>,
    user_failed_login_count: i64,
    user_locked_until: Option<String>,
    user_disabled_at: Option<String>,
    user_deleted_at: Option<String>,
    user_anonymized_at: Option<String>,
    user_created_at: String,
    user_updated_at: String,
}

impl SessionUserRow {
    fn into_pair(self) -> (WebSessionRecord, WebUserRecord) {
        let session = WebSessionRecord {
            id: self.session_id,
            user_id: self.session_user_id,
            token_hash: self.session_token_hash,
            csrf_hash: self.session_csrf_hash,
            created_at: self.session_created_at,
            last_seen_at: self.session_last_seen_at,
            expires_at: self.session_expires_at,
            revoked_at: self.session_revoked_at,
            ip_hash: self.session_ip_hash,
            user_agent_hash: self.session_user_agent_hash,
        };
        let user = WebUserRecord {
            id: self.user_id,
            email: self.user_email,
            email_normalized: self.user_email_normalized,
            display_name: self.user_display_name,
            password_hash: self.user_password_hash,
            role: self.user_role,
            status: self.user_status,
            email_verified_at: self.user_email_verified_at,
            last_login_at: self.user_last_login_at,
            failed_login_count: self.user_failed_login_count,
            locked_until: self.user_locked_until,
            disabled_at: self.user_disabled_at,
            deleted_at: self.user_deleted_at,
            anonymized_at: self.user_anonymized_at,
            created_at: self.user_created_at,
            updated_at: self.user_updated_at,
        };
        (session, user)
    }
}

// ---------------------------------------------------------------------------
// 私有工具
// ---------------------------------------------------------------------------

fn user_not_found(id: i64) -> AppError {
    AppError::External {
        code: ERR_USER_NOT_FOUND.to_owned(),
        message: format!("用户 {id} 不存在"),
    }
}

fn email_taken() -> AppError {
    AppError::External {
        code: ERR_EMAIL_TAKEN.to_owned(),
        message: "该邮箱已被注册".to_owned(),
    }
}

/// 唯一约束冲突里只有 `email_normalized` 需要语义化；其余冲突原样上抛。
fn map_email_unique(error: sqlx::Error) -> AppError {
    let is_unique = match &error {
        sqlx::Error::Database(database_error) => database_error.is_unique_violation(),
        _ => false,
    };
    if is_unique {
        return email_taken();
    }
    AppError::Database(error)
}

/// `token_hash` 也是唯一列，冲突意味着令牌重复（极端罕见），按状态错误返回。
fn map_session_unique(error: sqlx::Error) -> AppError {
    let is_unique = match &error {
        sqlx::Error::Database(database_error) => database_error.is_unique_violation(),
        _ => false,
    };
    if is_unique {
        return AppError::External {
            code: ERR_INVALID_STATE.to_owned(),
            message: "会话令牌重复，请重新登录".to_owned(),
        };
    }
    AppError::Database(error)
}

/// 转义 `LIKE` 操作数里的 `\`、`%`、`_`，配合 `ESCAPE '\'` 使用。
fn escape_like_operand(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len() + 2);
    for character in text.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// 把用户输入的搜索词变成 `%关键词%`；空白输入视为不过滤。
fn user_list_pattern(query: Option<&str>) -> Option<String> {
    let trimmed = query.map(str::trim).filter(|value| !value.is_empty())?;
    Some(format!("%{}%", escape_like_operand(trimmed)))
}

/// 过滤器里的 role/status：去空白后为空则视为不过滤。
fn normalized_filter_value(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// 给用户列表的 COUNT 与 SELECT 追加同一组 WHERE 条件（两侧 `QueryBuilder` 必须完全一致）。
fn push_user_filters(
    builder: &mut QueryBuilder<'_, Sqlite>,
    filter: &WebUserFilter,
    pattern: Option<String>,
) {
    builder.push(" WHERE 1 = 1");
    if let Some(pattern) = pattern {
        builder
            .push(" AND (u.email LIKE ")
            .push_bind(pattern.clone())
            .push(" ESCAPE '\\' OR u.display_name LIKE ")
            .push_bind(pattern)
            .push(" ESCAPE '\\')");
    }
    if let Some(role) = normalized_filter_value(filter.role.as_deref()) {
        builder.push(" AND u.role = ").push_bind(role.to_owned());
    }
    if let Some(status) = normalized_filter_value(filter.status.as_deref()) {
        builder
            .push(" AND u.status = ")
            .push_bind(status.to_owned());
    }
}

// ---------------------------------------------------------------------------
// web_settings
// ---------------------------------------------------------------------------

impl SqliteStore {
    pub async fn web_setting(&self, key: &str) -> AppResult<Option<String>> {
        let value = sqlx::query_scalar::<_, String>("SELECT value FROM web_settings WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        Ok(value)
    }

    pub async fn set_web_setting(&self, key: &str, value: &str) -> AppResult<()> {
        let now = now_rfc3339();
        sqlx::query(
            "INSERT INTO web_settings (key, value, updated_at) VALUES (?, ?, ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(key)
        .bind(value)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 权限版本号；缺失或损坏时按 1 处理（建库默认值即 1）。
    pub async fn web_permission_version(&self) -> AppResult<i64> {
        let raw = self.web_setting(SETTING_PERMISSION_VERSION).await?;
        let parsed = raw.and_then(|value| value.trim().parse::<i64>().ok());
        Ok(parsed.unwrap_or(1).max(1))
    }

    pub async fn admin_user_count(&self) -> AppResult<i64> {
        let sql = format!(
            "SELECT COUNT(*) FROM web_users WHERE role = '{ROLE_ADMIN}' AND status = '{USER_STATUS_ACTIVE}'"
        );
        let count = sqlx::query_scalar::<_, i64>(sql.as_str())
            .fetch_one(&self.pool)
            .await?;
        Ok(count)
    }

    /// setup 是否已永久关闭；只有值为精确的 `"1"` 才算关闭。
    pub async fn setup_closed(&self) -> AppResult<bool> {
        let value = self.web_setting(SETTING_SETUP_CLOSED).await?;
        Ok(value.as_deref().map(str::trim) == Some("1"))
    }

    pub async fn close_setup(&self) -> AppResult<()> {
        self.set_web_setting(SETTING_SETUP_CLOSED, "1").await
    }

    // -----------------------------------------------------------------------
    // 用户
    // -----------------------------------------------------------------------

    /// 创建用户。插入前先按 `email_normalized` 查重，插入时再兜住唯一约束冲突
    /// （并发注册仍然会被数据库判掉），统一返回 `EMAIL_TAKEN`。
    pub async fn create_web_user(&self, input: &NewWebUser) -> AppResult<WebUserRecord> {
        if self
            .web_user_by_email(&input.email_normalized)
            .await?
            .is_some()
        {
            return Err(email_taken());
        }
        let inserted = sqlx::query(
            "INSERT INTO web_users (email, email_normalized, display_name, password_hash, role,
                 status, email_verified_at, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&input.email)
        .bind(&input.email_normalized)
        .bind(&input.display_name)
        .bind(&input.password_hash)
        .bind(&input.role)
        .bind(&input.status)
        .bind(input.email_verified_at.as_deref())
        .bind(&input.created_at)
        .bind(&input.updated_at)
        .execute(&self.pool)
        .await
        .map_err(map_email_unique)?;
        let id = inserted.last_insert_rowid();
        self.web_user_by_id(id)
            .await?
            .ok_or_else(|| user_not_found(id))
    }

    pub async fn web_user_by_id(&self, id: i64) -> AppResult<Option<WebUserRecord>> {
        let sql = format!("{SELECT_WEB_USER} WHERE id = ?");
        let record = sqlx::query_as::<_, WebUserRecord>(sql.as_str())
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(record)
    }

    pub async fn web_user_by_email(
        &self,
        email_normalized: &str,
    ) -> AppResult<Option<WebUserRecord>> {
        let sql = format!("{SELECT_WEB_USER} WHERE email_normalized = ?");
        let record = sqlx::query_as::<_, WebUserRecord>(sql.as_str())
            .bind(email_normalized)
            .fetch_optional(&self.pool)
            .await?;
        Ok(record)
    }

    pub async fn set_web_user_password(&self, id: i64, password_hash: &str) -> AppResult<()> {
        let now = now_rfc3339();
        let updated =
            sqlx::query("UPDATE web_users SET password_hash = ?, updated_at = ? WHERE id = ?")
                .bind(password_hash)
                .bind(&now)
                .bind(id)
                .execute(&self.pool)
                .await?;
        if updated.rows_affected() == 0 {
            return Err(user_not_found(id));
        }
        Ok(())
    }

    pub async fn update_web_user_display_name(
        &self,
        id: i64,
        display_name: &str,
    ) -> AppResult<WebUserRecord> {
        let trimmed = display_name.trim();
        let too_long = trimmed.chars().count() > MAX_DISPLAY_NAME_CHARS;
        if trimmed.is_empty() || too_long {
            return Err(AppError::External {
                code: ERR_DISPLAY_NAME_INVALID.to_owned(),
                message: format!("展示名需为 1-{MAX_DISPLAY_NAME_CHARS} 个字符"),
            });
        }
        let now = now_rfc3339();
        let updated =
            sqlx::query("UPDATE web_users SET display_name = ?, updated_at = ? WHERE id = ?")
                .bind(trimmed)
                .bind(&now)
                .bind(id)
                .execute(&self.pool)
                .await?;
        if updated.rows_affected() == 0 {
            return Err(user_not_found(id));
        }
        self.web_user_by_id(id)
            .await?
            .ok_or_else(|| user_not_found(id))
    }

    pub async fn update_web_user_role(&self, id: i64, role: &str) -> AppResult<WebUserRecord> {
        if !is_valid_role(role) {
            return Err(AppError::External {
                code: ERR_INVALID_STATE.to_owned(),
                message: format!("角色取值非法：{role}"),
            });
        }
        let now = now_rfc3339();
        let updated = sqlx::query("UPDATE web_users SET role = ?, updated_at = ? WHERE id = ?")
            .bind(role)
            .bind(&now)
            .bind(id)
            .execute(&self.pool)
            .await?;
        if updated.rows_affected() == 0 {
            return Err(user_not_found(id));
        }
        self.web_user_by_id(id)
            .await?
            .ok_or_else(|| user_not_found(id))
    }

    /// 登录成功：刷新 `last_login_at`、清零失败计数、解除锁定。
    ///
    /// `ip_hash` 仅用于 server 侧审计留痕，本方法不落库（会话表已有可选的 `ip_hash`）。
    pub async fn record_web_login_success(&self, id: i64, ip_hash: Option<&str>) -> AppResult<()> {
        let _ = ip_hash;
        let now = now_rfc3339();
        let updated = sqlx::query(
            "UPDATE web_users
             SET last_login_at = ?, failed_login_count = 0, locked_until = NULL, updated_at = ?
             WHERE id = ?",
        )
        .bind(&now)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(user_not_found(id));
        }
        Ok(())
    }

    /// 记一次登录失败。累计到 `max_attempts` 时写 `locked_until = now + lock_seconds`
    /// 并把计数归零，避免锁定期间计数继续膨胀。
    pub async fn record_web_login_failure(
        &self,
        id: i64,
        max_attempts: i64,
        lock_seconds: i64,
    ) -> AppResult<WebLoginFailure> {
        let now = now_rfc3339();
        let updated = sqlx::query(
            "UPDATE web_users SET failed_login_count = failed_login_count + 1, updated_at = ?
             WHERE id = ?",
        )
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(user_not_found(id));
        }
        let failed_count =
            sqlx::query_scalar::<_, i64>("SELECT failed_login_count FROM web_users WHERE id = ?")
                .bind(id)
                .fetch_one(&self.pool)
                .await?;

        if max_attempts > 0 && failed_count >= max_attempts {
            let lock_seconds = lock_seconds.max(1);
            let locked_until = (Utc::now() + Duration::seconds(lock_seconds)).to_rfc3339();
            sqlx::query(
                "UPDATE web_users SET failed_login_count = 0, locked_until = ?, updated_at = ?
                 WHERE id = ?",
            )
            .bind(&locked_until)
            .bind(&now)
            .bind(id)
            .execute(&self.pool)
            .await?;
            return Ok(WebLoginFailure {
                failed_count,
                locked_until: Some(locked_until),
            });
        }
        Ok(WebLoginFailure {
            failed_count,
            locked_until: None,
        })
    }

    pub async fn reset_web_login_failures(&self, id: i64) -> AppResult<()> {
        let now = now_rfc3339();
        let updated = sqlx::query(
            "UPDATE web_users
             SET failed_login_count = 0, locked_until = NULL, updated_at = ?
             WHERE id = ?",
        )
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(user_not_found(id));
        }
        Ok(())
    }

    /// 变更账号状态。`disabled_at` 在首次停用时写入、离开停用态时清空；
    /// `deleted_at` 一旦写入就保留（tombstone，供审计与订阅清理追溯）。
    pub async fn set_web_user_status(&self, id: i64, status: &str) -> AppResult<WebUserRecord> {
        if !is_valid_user_status(status) {
            return Err(AppError::External {
                code: ERR_INVALID_STATE.to_owned(),
                message: format!("用户状态取值非法：{status}"),
            });
        }
        let current = self
            .web_user_by_id(id)
            .await?
            .ok_or_else(|| user_not_found(id))?;
        let now = now_rfc3339();
        let disabled_at = if status == USER_STATUS_DISABLED {
            current.disabled_at.clone().or_else(|| Some(now.clone()))
        } else {
            None
        };
        let deleted_at = if status == USER_STATUS_DELETED {
            current.deleted_at.clone().or_else(|| Some(now.clone()))
        } else {
            current.deleted_at.clone()
        };
        sqlx::query(
            "UPDATE web_users SET status = ?, disabled_at = ?, deleted_at = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(status)
        .bind(disabled_at)
        .bind(deleted_at)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        self.web_user_by_id(id)
            .await?
            .ok_or_else(|| user_not_found(id))
    }

    /// 注销后的个人资料匿名化：邮箱与展示名替换为占位值，口令哈希置为不可解析的哨兵，
    /// 账号状态落到 `deleted`，`anonymized_at` 只写一次；用户 id 保留为 tombstone。
    pub async fn anonymize_web_user(&self, id: i64) -> AppResult<()> {
        if self.web_user_by_id(id).await?.is_none() {
            return Err(user_not_found(id));
        }
        let now = now_rfc3339();
        let anonymized_email = format!("deleted-user-{id}@anonymized.oshical.invalid");
        let display_name = "已注销用户";
        // 哨兵值不是合法 Argon2 PHC 串，`verify_password` 必然失败。
        let password_hash = "!anonymized";
        sqlx::query(
            "UPDATE web_users
             SET email = ?, email_normalized = ?, display_name = ?, password_hash = ?,
                 status = ?, anonymized_at = COALESCE(anonymized_at, ?), updated_at = ?
             WHERE id = ?",
        )
        .bind(&anonymized_email)
        .bind(&anonymized_email)
        .bind(display_name)
        .bind(password_hash)
        .bind(USER_STATUS_DELETED)
        .bind(&now)
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 后台用户列表：带三个统计列，返回 `(当前页, 不带 limit 的总数)`。
    ///
    /// `filter.query` 同时匹配 `email` 与 `display_name`（`LIKE` 通配已转义）；
    /// `limit` 收敛到 `1..=MAX_LIST_LIMIT`，`offset` 不小于 0。
    pub async fn list_web_users(
        &self,
        filter: &WebUserFilter,
        limit: i64,
        offset: i64,
    ) -> AppResult<(Vec<WebUserView>, i64)> {
        let limit = limit.clamp(1, MAX_LIST_LIMIT);
        let offset = offset.max(0);
        let pattern = user_list_pattern(filter.query.as_deref());

        let mut count_builder = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM web_users u");
        push_user_filters(&mut count_builder, filter, pattern.clone());
        let total = count_builder
            .build_query_scalar::<i64>()
            .fetch_one(&self.pool)
            .await?;

        let mut list_builder = QueryBuilder::<Sqlite>::new(USER_LIST_SQL);
        push_user_filters(&mut list_builder, filter, pattern);
        list_builder.push(" ORDER BY u.id");
        list_builder.push(" LIMIT ").push_bind(limit);
        list_builder.push(" OFFSET ").push_bind(offset);
        let rows = list_builder
            .build_query_as::<UserListRow>()
            .fetch_all(&self.pool)
            .await?;

        let mut users = Vec::with_capacity(rows.len());
        for row in rows {
            users.push(row.into_view());
        }
        Ok((users, total))
    }

    /// 除 `exclude` 之外仍在职的管理员 id，用于「最后一个管理员」保护。
    pub async fn other_active_admin_ids(&self, exclude: i64) -> AppResult<Vec<i64>> {
        let sql = format!(
            "SELECT id FROM web_users
             WHERE role = '{ROLE_ADMIN}' AND status = '{USER_STATUS_ACTIVE}' AND id <> ?
             ORDER BY id"
        );
        let ids = sqlx::query_scalar::<_, i64>(sql.as_str())
            .bind(exclude)
            .fetch_all(&self.pool)
            .await?;
        Ok(ids)
    }

    // -----------------------------------------------------------------------
    // 会话
    // -----------------------------------------------------------------------

    pub async fn create_web_session(&self, input: &NewWebSession) -> AppResult<i64> {
        let inserted = sqlx::query(
            "INSERT INTO user_sessions (user_id, token_hash, csrf_hash, created_at, last_seen_at,
                 expires_at, revoked_at, ip_hash, user_agent_hash)
             VALUES (?, ?, ?, ?, NULL, ?, NULL, ?, ?)",
        )
        .bind(input.user_id)
        .bind(&input.token_hash)
        .bind(&input.csrf_hash)
        .bind(&input.created_at)
        .bind(&input.expires_at)
        .bind(input.ip_hash.as_deref())
        .bind(input.user_agent_hash.as_deref())
        .execute(&self.pool)
        .await
        .map_err(map_session_unique)?;
        Ok(inserted.last_insert_rowid())
    }

    /// 按 token 哈希取回会话与用户。这里**故意不过滤** `revoked_at` / `expires_at`：
    /// 中间件需要区分「不存在」「已撤销」「已过期」，才能给出准确的状态码。
    pub async fn web_session_by_token(
        &self,
        token_hash: &str,
    ) -> AppResult<Option<(WebSessionRecord, WebUserRecord)>> {
        let sql = format!("{SELECT_SESSION_WITH_USER} WHERE s.token_hash = ?");
        let row = sqlx::query(sql.as_str())
            .bind(token_hash)
            .fetch_optional(&self.pool)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let parsed: SessionUserRow = sqlx::FromRow::from_row(&row)?;
        Ok(Some(parsed.into_pair()))
    }

    pub async fn web_session_by_id(&self, id: i64) -> AppResult<Option<WebSessionRecord>> {
        let sql = format!("{SELECT_WEB_SESSION} WHERE id = ?");
        let record = sqlx::query_as::<_, WebSessionRecord>(sql.as_str())
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(record)
    }

    /// 轮换会话 CSRF 令牌（`/me` 刷新 CSRF 用）；已撤销的会话不再接受轮换。
    pub async fn update_web_session_csrf(&self, session_id: i64, csrf_hash: &str) -> AppResult<()> {
        sqlx::query("UPDATE user_sessions SET csrf_hash = ? WHERE id = ? AND revoked_at IS NULL")
            .bind(csrf_hash)
            .bind(session_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// 节流触摸：只有从未记录或已超过 `min_interval_secs` 才写库，避免每请求一次 UPDATE。
    pub async fn touch_web_session_if_stale(
        &self,
        id: i64,
        min_interval_secs: i64,
    ) -> AppResult<()> {
        let now = now_rfc3339();
        let window = Duration::seconds(min_interval_secs.clamp(0, 86_400));
        let threshold = (Utc::now() - window).to_rfc3339();
        sqlx::query(
            "UPDATE user_sessions SET last_seen_at = ?
             WHERE id = ? AND (last_seen_at IS NULL OR last_seen_at < ?)",
        )
        .bind(&now)
        .bind(id)
        .bind(&threshold)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 撤销单条会话；返回是否真的发生了撤销（重复撤销为 `false`）。
    pub async fn revoke_web_session(&self, id: i64) -> AppResult<bool> {
        let now = now_rfc3339();
        let updated = sqlx::query(
            "UPDATE user_sessions SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
        )
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(updated.rows_affected() == 1)
    }

    /// 批量撤销某用户所有未撤销会话；`except_session_id` 用于改口令时保留当前会话。
    pub async fn revoke_web_user_sessions(
        &self,
        user_id: i64,
        except_session_id: Option<i64>,
    ) -> AppResult<u64> {
        let now = now_rfc3339();
        let updated = sqlx::query(
            "UPDATE user_sessions SET revoked_at = ?
             WHERE user_id = ? AND revoked_at IS NULL AND (? IS NULL OR id <> ?)",
        )
        .bind(&now)
        .bind(user_id)
        .bind(except_session_id)
        .bind(except_session_id)
        .execute(&self.pool)
        .await?;
        Ok(updated.rows_affected())
    }

    /// 列出某用户当前仍然可用的会话（未撤销且未过期），按创建时间倒序。
    pub async fn list_web_sessions(&self, user_id: i64) -> AppResult<Vec<WebSessionRecord>> {
        let now = now_rfc3339();
        let sql = format!(
            "{SELECT_WEB_SESSION} WHERE user_id = ? AND revoked_at IS NULL AND expires_at > ?
             ORDER BY created_at DESC, id DESC"
        );
        let records = sqlx::query_as::<_, WebSessionRecord>(sql.as_str())
            .bind(user_id)
            .bind(&now)
            .fetch_all(&self.pool)
            .await?;
        Ok(records)
    }

    /// 清理过期会话，以及撤销超过保留期的会话；返回删除行数。
    pub async fn prune_web_sessions(&self) -> AppResult<u64> {
        let now = now_rfc3339();
        let revoke_cutoff = (Utc::now() - Duration::days(PRUNE_RETENTION_DAYS)).to_rfc3339();
        let deleted = sqlx::query(
            "DELETE FROM user_sessions
             WHERE expires_at < ? OR (revoked_at IS NOT NULL AND revoked_at < ?)",
        )
        .bind(&now)
        .bind(&revoke_cutoff)
        .execute(&self.pool)
        .await?;
        Ok(deleted.rows_affected())
    }

    // -----------------------------------------------------------------------
    // 验证码与限流
    // -----------------------------------------------------------------------

    /// 写一条验证码并返回落库后的完整记录。
    ///
    /// `code_hash` 取 `input.code_hash`（调用方已对明文验证码做过带 pepper 的哈希）；
    /// 返回记录供调用方读取 `id` / `expires_at`，避免再查一次。
    pub async fn create_auth_code(&self, input: &NewAuthCode) -> AppResult<AuthCodeRecord> {
        let inserted = sqlx::query(
            "INSERT INTO auth_codes (email, purpose, code_hash, expires_at, attempt_count,
                 consumed_at, request_ip_hash, created_at)
             VALUES (?, ?, ?, ?, 0, NULL, ?, ?)",
        )
        .bind(&input.email)
        .bind(&input.purpose)
        .bind(&input.code_hash)
        .bind(&input.expires_at)
        .bind(input.request_ip_hash.as_deref())
        .bind(&input.created_at)
        .execute(&self.pool)
        .await?;
        let id = inserted.last_insert_rowid();
        self.auth_code_by_id(id).await
    }

    /// 私有：按主键回读验证码记录（写后回读用）。
    async fn auth_code_by_id(&self, id: i64) -> AppResult<AuthCodeRecord> {
        let sql = format!("{SELECT_AUTH_CODE} WHERE id = ?");
        let record = sqlx::query_as::<_, AuthCodeRecord>(sql.as_str())
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        record.ok_or_else(|| AppError::not_found(format!("验证码记录不存在：id={id}")))
    }

    pub async fn latest_auth_code(
        &self,
        email: &str,
        purpose: &str,
    ) -> AppResult<Option<AuthCodeRecord>> {
        let sql = format!(
            "{SELECT_AUTH_CODE} WHERE email = ? AND purpose = ?
             ORDER BY created_at DESC, id DESC LIMIT 1"
        );
        let record = sqlx::query_as::<_, AuthCodeRecord>(sql.as_str())
            .bind(email)
            .bind(purpose)
            .fetch_optional(&self.pool)
            .await?;
        Ok(record)
    }

    /// 一次查询统计「同邮箱」与「同 IP」两条限额线的用量；`ip_hash` 为空时 IP 计数为 0。
    pub async fn count_auth_codes(
        &self,
        purpose: &str,
        email: &str,
        ip_hash: Option<&str>,
        since: &str,
    ) -> AppResult<AuthCodeUsage> {
        let (email_count, ip_count): (i64, Option<i64>) =
            sqlx::query_as::<_, (i64, Option<i64>)>(COUNT_AUTH_CODES_SQL)
                .bind(purpose)
                .bind(email)
                .bind(since)
                .bind(purpose)
                .bind(ip_hash)
                .bind(since)
                .fetch_one(&self.pool)
                .await?;
        Ok(AuthCodeUsage {
            email_count,
            ip_count: ip_count.unwrap_or(0),
        })
    }

    /// 尝试次数 +1 并返回新值。
    ///
    /// `UPDATE` 与随后的 `SELECT` 不在同一事务里：并发下可能读到更晚的计数，对限流语义来说
    /// 只会更严格，且调用方（校验验证码）本身是单请求串行流程。
    pub async fn increment_auth_code_attempt(&self, id: i64) -> AppResult<i64> {
        sqlx::query("UPDATE auth_codes SET attempt_count = attempt_count + 1 WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        let attempt_count =
            sqlx::query_scalar::<_, i64>("SELECT attempt_count FROM auth_codes WHERE id = ?")
                .bind(id)
                .fetch_one(&self.pool)
                .await?;
        Ok(attempt_count)
    }

    /// 消费验证码：仅当尚未消费时置 `consumed_at`，返回是否消费成功（幂等，防重放）。
    pub async fn consume_auth_code(&self, id: i64) -> AppResult<bool> {
        let now = now_rfc3339();
        let updated = sqlx::query(
            "UPDATE auth_codes SET consumed_at = ? WHERE id = ? AND consumed_at IS NULL",
        )
        .bind(&now)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(updated.rows_affected() == 1)
    }

    /// 让某邮箱某用途下所有未消费验证码失效（重发新码时调用）。
    pub async fn invalidate_auth_codes(&self, email: &str, purpose: &str) -> AppResult<u64> {
        let now = now_rfc3339();
        let updated = sqlx::query(
            "UPDATE auth_codes SET consumed_at = ?
             WHERE email = ? AND purpose = ? AND consumed_at IS NULL",
        )
        .bind(&now)
        .bind(email)
        .bind(purpose)
        .execute(&self.pool)
        .await?;
        Ok(updated.rows_affected())
    }

    /// 清理过期验证码，以及消费超过保留期的验证码；返回删除行数。
    pub async fn prune_auth_codes(&self) -> AppResult<u64> {
        let now = now_rfc3339();
        let consume_cutoff = (Utc::now() - Duration::days(PRUNE_RETENTION_DAYS)).to_rfc3339();
        let deleted = sqlx::query(
            "DELETE FROM auth_codes
             WHERE expires_at < ? OR (consumed_at IS NOT NULL AND consumed_at < ?)",
        )
        .bind(&now)
        .bind(&consume_cutoff)
        .execute(&self.pool)
        .await?;
        Ok(deleted.rows_affected())
    }

    // -----------------------------------------------------------------------
    // 设备
    // -----------------------------------------------------------------------

    /// 按 `(user_id, device_id)` upsert：命中已有记录时只刷新描述字段与 `last_seen_at`，
    /// 不动 `last_ack_seq` / `created_at` / `revoked_at`。
    pub async fn upsert_web_device(&self, input: &NewWebDevice) -> AppResult<()> {
        sqlx::query(
            "INSERT INTO web_devices (user_id, device_id, name, platform, app_version,
                 last_seen_at, last_ack_seq, created_at, revoked_at)
             VALUES (?, ?, ?, ?, ?, ?, 0, ?, NULL)
             ON CONFLICT(user_id, device_id) DO UPDATE SET
                 name = excluded.name,
                 platform = excluded.platform,
                 app_version = excluded.app_version,
                 last_seen_at = excluded.last_seen_at",
        )
        .bind(input.user_id)
        .bind(&input.device_id)
        .bind(&input.name)
        .bind(&input.platform)
        .bind(&input.app_version)
        .bind(&input.last_seen_at)
        .bind(&input.created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 查询必须带 `user_id`，避免跨用户读到别人的设备。
    pub async fn web_device(
        &self,
        user_id: i64,
        device_id: &str,
    ) -> AppResult<Option<WebDeviceRecord>> {
        let sql = format!("{SELECT_WEB_DEVICE} WHERE user_id = ? AND device_id = ?");
        let record = sqlx::query_as::<_, WebDeviceRecord>(sql.as_str())
            .bind(user_id)
            .bind(device_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(record)
    }

    pub async fn list_web_devices(&self, user_id: i64) -> AppResult<Vec<WebDeviceRecord>> {
        let sql = format!(
            "{SELECT_WEB_DEVICE} WHERE user_id = ? AND revoked_at IS NULL
             ORDER BY last_seen_at DESC, id DESC"
        );
        let records = sqlx::query_as::<_, WebDeviceRecord>(sql.as_str())
            .bind(user_id)
            .fetch_all(&self.pool)
            .await?;
        Ok(records)
    }

    /// 推进 ACK 序列：只允许单调变大，回退的 ACK 不覆盖历史进度；顺带刷新 `last_seen_at`。
    ///
    /// 设备行还不存在时不静默失败：补建一行占位记录（`name` / `app_version` 留空、`platform`
    /// 记 `web`），随后由会话中间件的 `upsert_web_device` 用真实信息覆盖。已撤销的设备依然
    /// 推进不了 ACK（冲突分支带 `revoked_at IS NULL` 守卫，不会复活）。
    pub async fn ack_web_device(&self, user_id: i64, device_id: &str, seq: i64) -> AppResult<()> {
        let now = now_rfc3339();
        let updated = sqlx::query(
            "UPDATE web_devices
             SET last_ack_seq = CASE WHEN last_ack_seq < ? THEN ? ELSE last_ack_seq END,
                 last_seen_at = ?
             WHERE user_id = ? AND device_id = ? AND revoked_at IS NULL",
        )
        .bind(seq)
        .bind(seq)
        .bind(&now)
        .bind(user_id)
        .bind(device_id)
        .execute(&self.pool)
        .await?;
        if updated.rows_affected() > 0 {
            return Ok(());
        }
        sqlx::query(
            "INSERT INTO web_devices (user_id, device_id, name, platform, app_version,
                 last_seen_at, last_ack_seq, created_at, revoked_at)
             VALUES (?, ?, '', 'web', '', ?, ?, ?, NULL)
             ON CONFLICT(user_id, device_id) DO UPDATE SET
                 last_ack_seq = CASE
                     WHEN revoked_at IS NULL AND last_ack_seq < excluded.last_ack_seq
                     THEN excluded.last_ack_seq
                     ELSE last_ack_seq
                 END,
                 last_seen_at = CASE
                     WHEN revoked_at IS NULL THEN excluded.last_seen_at
                     ELSE last_seen_at
                 END",
        )
        .bind(user_id)
        .bind(device_id)
        .bind(&now)
        .bind(seq)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn revoke_web_device(&self, user_id: i64, device_id: &str) -> AppResult<bool> {
        let now = now_rfc3339();
        let updated = sqlx::query(
            "UPDATE web_devices SET revoked_at = ?
             WHERE user_id = ? AND device_id = ? AND revoked_at IS NULL",
        )
        .bind(&now)
        .bind(user_id)
        .bind(device_id)
        .execute(&self.pool)
        .await?;
        Ok(updated.rows_affected() == 1)
    }

    // -----------------------------------------------------------------------
    // 幂等回执
    // -----------------------------------------------------------------------

    pub async fn mutation_receipt(
        &self,
        user_id: i64,
        mutation_id: &str,
    ) -> AppResult<Option<MutationReceiptRecord>> {
        let sql =
            format!("{SELECT_MUTATION_RECEIPT} WHERE user_id = ? AND mutation_id = ? LIMIT 1");
        let record = sqlx::query_as::<_, MutationReceiptRecord>(sql.as_str())
            .bind(user_id)
            .bind(mutation_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(record)
    }

    /// 写回执。同一 `(user_id, mutation_id)` 已存在时保持首次结果不变（`DO NOTHING`），
    /// 由调用方比对 `request_hash` / `device_id` 决定重放是复用还是报冲突。
    #[allow(clippy::too_many_arguments)]
    pub async fn save_mutation_receipt(
        &self,
        user_id: i64,
        device_id: &str,
        mutation_id: &str,
        entity_type: &str,
        operation: &str,
        request_hash: &str,
        result_json: &str,
    ) -> AppResult<()> {
        let now = now_rfc3339();
        sqlx::query(
            "INSERT INTO web_mutation_receipts (user_id, device_id, mutation_id, entity_type,
                 operation, request_hash, result_json, applied_at, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(user_id, mutation_id) DO NOTHING",
        )
        .bind(user_id)
        .bind(device_id)
        .bind(mutation_id)
        .bind(entity_type)
        .bind(operation)
        .bind(request_hash)
        .bind(result_json)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 删除 `created_at < older_than` 的回执；返回删除行数。
    pub async fn prune_mutation_receipts(&self, older_than: &str) -> AppResult<u64> {
        let deleted = sqlx::query("DELETE FROM web_mutation_receipts WHERE created_at < ?")
            .bind(older_than)
            .execute(&self.pool)
            .await?;
        Ok(deleted.rows_affected())
    }
}

// ---------------------------------------------------------------------------
// 单元测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    use crate::web::schema::initialize_web;
    use crate::web::{CODE_PURPOSE_REGISTER, ROLE_USER};

    /// 内存库 + web 表。`in_memory()` 的连接池只有 1 条连接，必须先把这条连接还回池子
    /// 才能继续查询，否则后续查询会等不到连接。
    async fn test_store() -> SqliteStore {
        let store = SqliteStore::in_memory().await.expect("创建内存库");
        {
            let mut conn = store.pool.acquire().await.expect("获取连接");
            initialize_web(&mut conn).await.expect("初始化 web 表");
        }
        store
    }

    fn new_user(email: &str, role: &str) -> NewWebUser {
        let now = now_rfc3339();
        NewWebUser {
            email: email.to_owned(),
            email_normalized: email.to_ascii_lowercase(),
            display_name: "测试用户".to_owned(),
            password_hash: "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2E$ZmFrZWhhc2g"
                .to_owned(),
            role: role.to_owned(),
            status: USER_STATUS_ACTIVE.to_owned(),
            email_verified_at: Some(now.clone()),
            created_at: now.clone(),
            updated_at: now,
        }
    }

    fn new_session(user_id: i64, token_hash: &str) -> NewWebSession {
        let now = now_rfc3339();
        NewWebSession {
            user_id,
            token_hash: token_hash.to_owned(),
            csrf_hash: format!("csrf-{token_hash}"),
            created_at: now,
            expires_at: (Utc::now() + Duration::days(30)).to_rfc3339(),
            ip_hash: Some("ip-hash-a".to_owned()),
            user_agent_hash: None,
        }
    }

    fn new_code(email: &str, ip_hash: Option<&str>, created_at: &str) -> NewAuthCode {
        NewAuthCode {
            email: email.to_owned(),
            purpose: CODE_PURPOSE_REGISTER.to_owned(),
            code_hash: format!("code-hash-{email}-{created_at}"),
            expires_at: (Utc::now() + Duration::minutes(10)).to_rfc3339(),
            request_ip_hash: ip_hash.map(str::to_owned),
            created_at: created_at.to_owned(),
        }
    }

    /// 写一条验证码，返回落库后的记录。
    async fn save_code(
        store: &SqliteStore,
        email: &str,
        ip_hash: Option<&str>,
        created_at: &str,
    ) -> AuthCodeRecord {
        let input = new_code(email, ip_hash, created_at);
        store.create_auth_code(&input).await.expect("写验证码")
    }

    #[tokio::test]
    async fn create_web_user_rejects_duplicate_email() {
        let store = test_store().await;
        let user = store
            .create_web_user(&new_user("alice@example.com", ROLE_USER))
            .await
            .expect("建用户");
        assert_eq!(user.id, 1);
        assert_eq!(user.email, "alice@example.com");
        assert_eq!(user.failed_login_count, 0);
        assert!(user.locked_until.is_none());

        let found = store
            .web_user_by_email("alice@example.com")
            .await
            .expect("按邮箱查")
            .expect("应存在");
        assert_eq!(found.id, user.id);

        let error = store
            .create_web_user(&new_user("Alice@Example.com", ROLE_USER))
            .await
            .expect_err("重复邮箱应失败");
        match error {
            AppError::External { code, .. } => assert_eq!(code, ERR_EMAIL_TAKEN),
            other => panic!("重复邮箱错误类型不符：{other:?}"),
        }
        assert!(store
            .create_web_user(&new_user("bob@example.com", ROLE_USER))
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn login_failure_locks_then_success_resets() {
        let store = test_store().await;
        let user = store
            .create_web_user(&new_user("carol@example.com", ROLE_USER))
            .await
            .expect("建用户");

        let first = store
            .record_web_login_failure(user.id, 3, 300)
            .await
            .expect("记失败");
        assert_eq!(first.failed_count, 1);
        assert!(first.locked_until.is_none());

        let second = store
            .record_web_login_failure(user.id, 3, 300)
            .await
            .expect("记失败");
        assert_eq!(second.failed_count, 2);
        assert!(second.locked_until.is_none());

        let third = store
            .record_web_login_failure(user.id, 3, 300)
            .await
            .expect("记失败");
        assert_eq!(third.failed_count, 3);
        let locked_until = third.locked_until.expect("第 3 次失败应触发锁定");
        let locked_at =
            chrono::DateTime::parse_from_rfc3339(&locked_until).expect("锁定时间应为 RFC3339");
        assert!(locked_at > Utc::now());

        let locked_row = store
            .web_user_by_id(user.id)
            .await
            .expect("查用户")
            .expect("应存在");
        assert_eq!(locked_row.failed_login_count, 0, "锁定后计数应归零");
        assert_eq!(
            locked_row.locked_until.as_deref(),
            Some(locked_until.as_str())
        );

        store
            .record_web_login_success(user.id, Some("ip-hash-a"))
            .await
            .expect("记成功");
        let reset = store
            .web_user_by_id(user.id)
            .await
            .expect("查用户")
            .expect("应存在");
        assert_eq!(reset.failed_login_count, 0);
        assert!(reset.locked_until.is_none(), "成功登录应解除锁定");
        assert!(reset.last_login_at.is_some());
    }

    #[tokio::test]
    async fn session_lookup_touch_and_revoke() {
        let store = test_store().await;
        let user = store
            .create_web_user(&new_user("dave@example.com", ROLE_USER))
            .await
            .expect("建用户");
        let session_id = store
            .create_web_session(&new_session(user.id, "token-hash-1"))
            .await
            .expect("建会话");

        let (session, joined_user) = store
            .web_session_by_token("token-hash-1")
            .await
            .expect("按 token 查")
            .expect("应存在");
        assert_eq!(session.id, session_id);
        assert_eq!(session.user_id, user.id);
        assert_eq!(session.token_hash, "token-hash-1");
        assert!(session.revoked_at.is_none());
        assert_eq!(joined_user.id, user.id);
        assert_eq!(joined_user.email, "dave@example.com");
        assert!(store
            .web_session_by_token("token-hash-missing")
            .await
            .expect("按 token 查")
            .is_none());

        store
            .touch_web_session_if_stale(session_id, 300)
            .await
            .expect("触摸会话");
        let touched = store
            .web_session_by_id(session_id)
            .await
            .expect("查会话")
            .expect("应存在");
        assert!(touched.last_seen_at.is_some());

        assert!(store
            .revoke_web_session(session_id)
            .await
            .expect("撤销会话"));
        let revoked = store
            .web_session_by_id(session_id)
            .await
            .expect("查会话")
            .expect("应存在");
        assert!(revoked.revoked_at.is_some(), "撤销后应有 revoked_at");
        assert!(!store
            .revoke_web_session(session_id)
            .await
            .expect("重复撤销"));

        let kept_id = store
            .create_web_session(&new_session(user.id, "token-hash-2"))
            .await
            .expect("建会话");
        let affected = store
            .revoke_web_user_sessions(user.id, Some(kept_id))
            .await
            .expect("批量撤销");
        assert_eq!(affected, 0, "已撤销的会话与被排除的会话都不计入");
        let kept = store
            .web_session_by_id(kept_id)
            .await
            .expect("查会话")
            .expect("应存在");
        assert!(kept.revoked_at.is_none());
        let live = store.list_web_sessions(user.id).await.expect("列会话");
        assert_eq!(live.len(), 1, "只应列出未撤销的会话");
        assert_eq!(live[0].id, kept_id);

        let affected = store
            .revoke_web_user_sessions(user.id, None)
            .await
            .expect("批量撤销");
        assert_eq!(affected, 1);
        assert!(
            store
                .list_web_sessions(user.id)
                .await
                .expect("列会话")
                .is_empty(),
            "全部撤销后不应再列出会话"
        );
    }

    #[tokio::test]
    async fn count_auth_codes_tracks_email_and_ip() {
        let store = test_store().await;
        let recent = now_rfc3339();
        let stale = (Utc::now() - Duration::days(2)).to_rfc3339();
        let since = (Utc::now() - Duration::hours(1)).to_rfc3339();

        // eve/ip-a ×2，frank/ip-a ×2，eve/ip-b ×1，外加一条超出 since 窗口 eve/ip-a。
        save_code(&store, "eve@example.com", Some("ip-a"), &recent).await;
        save_code(&store, "eve@example.com", Some("ip-a"), &recent).await;
        save_code(&store, "frank@example.com", Some("ip-a"), &recent).await;
        save_code(&store, "frank@example.com", Some("ip-a"), &recent).await;
        save_code(&store, "eve@example.com", Some("ip-b"), &recent).await;
        save_code(&store, "eve@example.com", Some("ip-a"), &stale).await;

        let usage = store
            .count_auth_codes(
                CODE_PURPOSE_REGISTER,
                "eve@example.com",
                Some("ip-a"),
                &since,
            )
            .await
            .expect("统计用量");
        assert_eq!(usage.email_count, 3, "eve 在窗口内 3 条（陈旧那条不计）");
        assert_eq!(usage.ip_count, 4, "ip-a 在窗口内 4 条（2 + 2）");

        let usage_without_ip = store
            .count_auth_codes(CODE_PURPOSE_REGISTER, "frank@example.com", None, &since)
            .await
            .expect("统计用量");
        assert_eq!(usage_without_ip.email_count, 2);
        assert_eq!(usage_without_ip.ip_count, 0);

        let latest = store
            .latest_auth_code("eve@example.com", CODE_PURPOSE_REGISTER)
            .await
            .expect("取最新")
            .expect("应存在");
        assert_eq!(latest.email, "eve@example.com");
        assert_eq!(
            store
                .increment_auth_code_attempt(latest.id)
                .await
                .expect("尝试计数"),
            1
        );
        assert!(store.consume_auth_code(latest.id).await.expect("消费"));
        assert!(!store.consume_auth_code(latest.id).await.expect("重复消费"));
    }

    #[tokio::test]
    async fn settings_devices_receipts_and_user_list() {
        let store = test_store().await;

        // web_settings
        assert_eq!(store.web_permission_version().await.expect("权限版本"), 1);
        assert!(!store.setup_closed().await.expect("setup 状态"));
        store.close_setup().await.expect("关闭 setup");
        assert!(store.setup_closed().await.expect("setup 状态"));
        store
            .set_web_setting("registration_enabled", "0")
            .await
            .expect("写设置");
        assert_eq!(
            store
                .web_setting("registration_enabled")
                .await
                .expect("读设置")
                .as_deref(),
            Some("0")
        );

        // 管理员统计
        let admin = store
            .create_web_user(&new_user("admin@example.com", ROLE_ADMIN))
            .await
            .expect("建管理员");
        assert_eq!(store.admin_user_count().await.expect("管理员数"), 1);
        assert!(store
            .other_active_admin_ids(admin.id)
            .await
            .expect("其它管理员")
            .is_empty());
        let second_admin = store
            .create_web_user(&new_user("root@example.com", ROLE_ADMIN))
            .await
            .expect("建管理员");
        assert_eq!(
            store
                .other_active_admin_ids(admin.id)
                .await
                .expect("其它管理员"),
            vec![second_admin.id]
        );

        // 设备 upsert / ACK / 撤销
        let now = now_rfc3339();
        let mut device = NewWebDevice {
            user_id: admin.id,
            device_id: "device-00000001".to_owned(),
            name: "浏览器".to_owned(),
            platform: "web".to_owned(),
            app_version: "1.0.0".to_owned(),
            last_seen_at: now.clone(),
            created_at: now.clone(),
        };
        store.upsert_web_device(&device).await.expect("写设备");
        device.name = "浏览器 2".to_owned();
        store.upsert_web_device(&device).await.expect("更新设备");
        let stored = store
            .web_device(admin.id, "device-00000001")
            .await
            .expect("查设备")
            .expect("应存在");
        assert_eq!(stored.name, "浏览器 2");
        assert_eq!(stored.last_ack_seq, 0);
        store
            .ack_web_device(admin.id, "device-00000001", 5)
            .await
            .expect("ACK");
        store
            .ack_web_device(admin.id, "device-00000001", 3)
            .await
            .expect("回退 ACK");
        let acked = store
            .web_device(admin.id, "device-00000001")
            .await
            .expect("查设备")
            .expect("应存在");
        assert_eq!(acked.last_ack_seq, 5, "ACK 序列只能前进");
        assert_eq!(
            store
                .list_web_devices(admin.id)
                .await
                .expect("列设备")
                .len(),
            1
        );
        assert!(store
            .revoke_web_device(admin.id, "device-00000001")
            .await
            .expect("撤销设备"));
        assert!(!store
            .revoke_web_device(admin.id, "device-00000001")
            .await
            .expect("重复撤销"));
        assert!(store
            .list_web_devices(admin.id)
            .await
            .expect("列设备")
            .is_empty());

        // 幂等回执
        store
            .save_mutation_receipt(
                admin.id,
                "device-00000002",
                "mut-1",
                "subscription",
                "upsert",
                "hash-1",
                "{\"ok\":true}",
            )
            .await
            .expect("写回执");
        store
            .save_mutation_receipt(
                admin.id,
                "device-00000002",
                "mut-1",
                "subscription",
                "upsert",
                "hash-2",
                "{\"ok\":false}",
            )
            .await
            .expect("重复写回执");
        let receipt = store
            .mutation_receipt(admin.id, "mut-1")
            .await
            .expect("查回执")
            .expect("应存在");
        assert_eq!(receipt.request_hash, "hash-1", "重复写入不得覆盖首次结果");
        assert_eq!(receipt.result_json, "{\"ok\":true}");
        assert!(store
            .mutation_receipt(admin.id, "mut-2")
            .await
            .expect("查回执")
            .is_none());
        let receipt_cutoff = (Utc::now() + Duration::days(1)).to_rfc3339();
        assert_eq!(
            store
                .prune_mutation_receipts(&receipt_cutoff)
                .await
                .expect("清理回执"),
            1
        );

        // 列表与统计子查询
        let (all_users, total) = store
            .list_web_users(&WebUserFilter::default(), 10, 0)
            .await
            .expect("列用户");
        assert_eq!(total, 2);
        assert_eq!(all_users.len(), 2);
        assert_eq!(all_users[0].subscription_count, 0);
        assert_eq!(all_users[0].managed_streamer_count, 0);
        assert_eq!(all_users[0].open_application_count, 0);

        let (matched, matched_total) = store
            .list_web_users(
                &WebUserFilter {
                    query: Some("admin".to_owned()),
                    role: None,
                    status: None,
                },
                10,
                0,
            )
            .await
            .expect("搜用户");
        assert_eq!(matched_total, 1);
        assert_eq!(matched[0].email, "admin@example.com");

        let (by_role, role_total) = store
            .list_web_users(
                &WebUserFilter {
                    query: None,
                    role: Some(ROLE_ADMIN.to_owned()),
                    status: None,
                },
                10,
                0,
            )
            .await
            .expect("按角色筛");
        assert_eq!(role_total, 2);
        assert_eq!(by_role.len(), 2);

        // 通配符必须被转义，不能当成 LIKE 元字符
        let (escaped, escaped_total) = store
            .list_web_users(
                &WebUserFilter {
                    query: Some("%".to_owned()),
                    role: None,
                    status: None,
                },
                10,
                0,
            )
            .await
            .expect("搜通配符");
        assert_eq!(escaped_total, 0);
        assert!(escaped.is_empty());
    }
}
