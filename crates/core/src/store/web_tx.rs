//! 事务级共享写操作。
//!
//! 这些函数都接收 `&mut SqliteConnection`（即已经 `BEGIN IMMEDIATE` 的连接），
//! 供跨模块的复合事务复用：审核通过、订阅写入、权限撤销等场景需要
//! 「写业务表 + 记变更日志 + 记审计 + 发通知 + 提升 permission_version」在
//! **同一个事务**里完成，因此不能让每个模块各自开事务。
//!
//! 约定：
//! - 所有函数都是 `pub(crate)`，只给 `crate::store::web_*` 内部调用；
//! - 调用方负责提交事务与错误传播；
//! - 函数内部不读外部状态（不访问 `self.pool`），只操作传入连接。

use sqlx::{SqliteConnection, SqlitePool};

use crate::error::{AppError, AppResult};
use crate::web::{
    audit_canonical, now_rfc3339, AuditEventInput, AuditEventRecord, AuditKey, NewChangeEntry,
    NewNotification, AUDIT_GENESIS_HASH,
};

/// 提升权限版本号；返回新版本。
///
/// 任何影响「谁能看什么」的变更都必须调用：订阅增删、授权授予/撤销、
/// 目录上架/下架/归档、账号禁用。WebSocket 侧据此判断是否需要重新下发快照。
pub(crate) async fn bump_permission_version(conn: &mut SqliteConnection) -> AppResult<i64> {
    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO web_settings (key, value, updated_at) VALUES ('permission_version', '1', ?1) \
         ON CONFLICT(key) DO UPDATE SET \
             value = CAST(CAST(web_settings.value AS INTEGER) + 1 AS TEXT), \
             updated_at = excluded.updated_at",
    )
    .bind(&now)
    .execute(&mut *conn)
    .await?;

    let current: Option<String> =
        sqlx::query_scalar("SELECT value FROM web_settings WHERE key = 'permission_version'")
            .fetch_optional(&mut *conn)
            .await?;
    current
        .and_then(|value| value.parse::<i64>().ok())
        .ok_or_else(|| AppError::validation("permission_version 读取失败"))
}

pub(crate) async fn permission_version(conn: &mut SqliteConnection) -> AppResult<i64> {
    let current: Option<String> =
        sqlx::query_scalar("SELECT value FROM web_settings WHERE key = 'permission_version'")
            .fetch_optional(&mut *conn)
            .await?;
    Ok(current
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(1))
}

/// 追加一条变更日志，返回 `seq`。
pub(crate) async fn append_web_change(
    conn: &mut SqliteConnection,
    entry: &NewChangeEntry,
) -> AppResult<i64> {
    let created_at = now_rfc3339();
    let result = sqlx::query(
        "INSERT INTO web_changes \
             (kind, entity_type, entity_id, operation, streamer_id, user_id, \
              requires_subscription, payload_json, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )
    .bind(&entry.kind)
    .bind(&entry.entity_type)
    .bind(&entry.entity_id)
    .bind(&entry.operation)
    .bind(entry.streamer_id)
    .bind(entry.user_id)
    .bind(if entry.requires_subscription {
        1_i64
    } else {
        0
    })
    .bind(entry.payload_json.as_deref())
    .bind(&created_at)
    .execute(&mut *conn)
    .await?;
    Ok(result.last_insert_rowid())
}

/// 追加一条站内通知；`dedupe_key` 命中时静默跳过，返回 `false`。
pub(crate) async fn append_notification(
    conn: &mut SqliteConnection,
    notification: &NewNotification,
) -> AppResult<bool> {
    let result = sqlx::query(
        "INSERT INTO user_notifications \
             (user_id, kind, title, body, related_type, related_id, dedupe_key, \
              created_at, expires_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
         ON CONFLICT(user_id, dedupe_key) DO NOTHING",
    )
    .bind(notification.user_id)
    .bind(&notification.kind)
    .bind(&notification.title)
    .bind(&notification.body)
    .bind(notification.related_type.as_deref())
    .bind(notification.related_id)
    .bind(&notification.dedupe_key)
    .bind(&notification.created_at)
    .bind(notification.expires_at.as_deref())
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub(crate) async fn audit_head(conn: &mut SqliteConnection) -> AppResult<(i64, String)> {
    let row: Option<(i64, String)> = sqlx::query_as(
        "SELECT chain_seq, event_hash FROM audit_events ORDER BY chain_seq DESC LIMIT 1",
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.unwrap_or((0, AUDIT_GENESIS_HASH.to_owned())))
}

/// 追加审计事件，自动计算哈希链。
pub(crate) async fn append_audit(
    conn: &mut SqliteConnection,
    key: &AuditKey,
    input: &AuditEventInput,
) -> AppResult<AuditEventRecord> {
    if !crate::web::is_known_audit_action(&input.action) {
        return Err(AppError::validation(format!(
            "未登记的审计动作: {}",
            input.action
        )));
    }

    let (last_seq, prev_hash) = audit_head(&mut *conn).await?;
    let chain_seq = last_seq + 1;
    let canonical = audit_canonical(chain_seq, input);
    let event_hash = key.hash(&prev_hash, &canonical);

    sqlx::query(
        "INSERT INTO audit_events \
             (chain_seq, prev_hash, event_hash, audit_key_id, actor_user_id, actor_device_id, \
              actor_role, action, entity_type, entity_id, streamer_id, schedule_id, \
              application_id, before_json, after_json, request_id, ip_hash, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
    )
    .bind(chain_seq)
    .bind(&prev_hash)
    .bind(&event_hash)
    .bind(&key.key_id)
    .bind(input.actor_user_id)
    .bind(input.actor_device_id.as_deref())
    .bind(&input.actor_role)
    .bind(&input.action)
    .bind(&input.entity_type)
    .bind(input.entity_id.as_deref())
    .bind(input.streamer_id)
    .bind(input.schedule_id)
    .bind(input.application_id)
    .bind(input.before_json.as_deref())
    .bind(input.after_json.as_deref())
    .bind(input.request_id.as_deref())
    .bind(input.ip_hash.as_deref())
    .bind(&input.created_at)
    .execute(&mut *conn)
    .await?;

    Ok(AuditEventRecord {
        id: 0,
        chain_seq,
        prev_hash,
        event_hash,
        audit_key_id: key.key_id.clone(),
        actor_user_id: input.actor_user_id,
        actor_device_id: input.actor_device_id.clone(),
        actor_role: input.actor_role.clone(),
        action: input.action.clone(),
        entity_type: input.entity_type.clone(),
        entity_id: input.entity_id.clone(),
        streamer_id: input.streamer_id,
        schedule_id: input.schedule_id,
        application_id: input.application_id,
        before_json: input.before_json.clone(),
        after_json: input.after_json.clone(),
        request_id: input.request_id.clone(),
        ip_hash: input.ip_hash.clone(),
        created_at: input.created_at.clone(),
    })
}

/// 在池上开一个 `BEGIN IMMEDIATE` 事务。
///
/// `BEGIN IMMEDIATE` 让写事务在开始时即持有 RESERVED 锁，避免
/// 「先读后写」在并发下出现 `SQLITE_BUSY` 之外的中间态，也保证审计链
/// `chain_seq` 严格递增。
pub(crate) async fn begin_immediate(
    pool: &SqlitePool,
) -> AppResult<sqlx::Transaction<'_, sqlx::Sqlite>> {
    Ok(pool.begin_with("BEGIN IMMEDIATE").await?)
}
