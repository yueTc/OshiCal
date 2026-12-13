//! 多用户网页端：主播目录、维护员授权、用户订阅、变更流与权限快照。
//!
//! 本模块是 Core 存储侧的「可见性中枢」，回答四个问题：
//!
//! 1. 哪些主播在目录里、处于什么状态（`streamer_catalog`）；
//! 2. 谁能维护哪个主播（`streamer_managers` 的**单主播授权**，不是账号角色）；
//! 3. 用户订阅了谁、各自的展示/通知偏好是什么（`user_streamers`）；
//! 4. 给增量同步用的变更流（`web_changes`）与权限版本号（`web_settings.permission_version`）。
//!
//! # 事务边界
//!
//! 任何「改业务表 + 写变更日志 + 写通知 + 写审计 + 提升 permission_version」的组合，
//! 都必须在**同一个** `BEGIN IMMEDIATE` 事务里完成（口径见 `docs/24-web-implementation-contract.md` §6）。
//! 因此本模块的写方法统一先用 [`crate::store::web_tx::begin_immediate`] 开事务，
//! 再把 `&mut *tx` 交给共享写函数；错误直接向上传播，由 `Transaction` 的 Drop 回滚。
//!
//! 供 A3 审核事务（`store/web_applications.rs`）复用的三个自由函数
//! [`upsert_catalog_row`] / [`grant_manager_row`] / [`insert_subscription_row`]
//! **不开事务、不写审计**，只操作调用方传入的连接 —— 审核通过时目录、授权、默认订阅、
//! 变更日志与审计仍然属于同一个事务。
//!
//! # 依赖
//!
//! - 共享类型与常量：`crate::web`（`web/mod.rs` 已冻结，本模块只读）；
//! - 事务内共享写：`crate::store::web_tx`；
//! - 既有业务表：`streamers`（`mid/name/avatar_url/room_id/live_url/sort_order/revision`）。
//!
//! # 两条不可动摇的产品规则
//!
//! - `unlisted`（下架）对普通用户**仍然可见**，只是禁止新订阅，已有订阅保留只读；
//! - `archived`（归档）对普通用户**隐藏**，只有 `include_hidden = true` 的管理端能看到。
//!
//! 也就是说「归档隐藏、下架仍可见」，见 `docs/23-multiuser-web-platform-plan.md` §4.11。

use serde_json::json;
use sqlx::{SqliteConnection, SqlitePool};

use super::web_tx;
use super::SqliteStore;
use crate::error::{AppError, AppResult};
use crate::web::{
    is_valid_catalog_status, now_rfc3339, AuditKey, CatalogEntryView, CatalogRecord,
    ManagedStreamerView, ManagerRecord, ManagerView, MutationKey, NewChangeEntry, NewNotification,
    PermissionSnapshot, SubscriptionPatch, SubscriptionView, WebActor, WebChangeEntry,
    WebChangeRecord, WebChangesPage, CATALOG_DRAFT, CATALOG_LISTED, CATALOG_UNLISTED,
    CHANGE_CATALOG, CHANGE_MANAGER, CHANGE_SUBSCRIPTION, ERR_REVISION_CONFLICT,
    ERR_STREAMER_NOT_AVAILABLE, ERR_USER_NOT_FOUND, MANAGER_SOURCE_APPLICATION,
    MANAGER_SOURCE_MANUAL, NOTIFICATION_MANAGER_ASSIGNMENT, OPERATION_DELETE, OPERATION_UPSERT,
    ROLE_ADMIN, USER_STATUS_ACTIVE,
};

/// 变更流单页上限：server 侧 WS 轮询按 200 条拉取，与这里保持一致。
const WEB_CHANGES_PAGE_MAX: i64 = 200;

/// 目录视图的跨表行（`streamer_catalog` JOIN `streamers`）。
///
/// 单表查询直接复用 `crate::web` 里已经 `#[derive(sqlx::FromRow)]` 的记录类型；
/// 只有「跨表拼视图」才需要本模块自己的私有行结构 —— 字段名与 `CatalogEntryView` 对齐，
/// 保证 `sqlx` 按列名取值时不需要 `index` 位置依赖。
#[derive(Debug, sqlx::FromRow)]
struct CatalogViewRow {
    streamer_id: i64,
    mid: String,
    name: String,
    avatar_url: String,
    room_id: Option<String>,
    live_url: Option<String>,
    catalog_status: String,
    sort_order: i64,
    created_at: String,
    updated_at: String,
}

impl CatalogViewRow {
    fn into_view(self) -> CatalogEntryView {
        CatalogEntryView {
            streamer_id: self.streamer_id,
            mid: self.mid,
            name: self.name,
            avatar_url: self.avatar_url,
            room_id: self.room_id,
            live_url: self.live_url,
            catalog_status: self.catalog_status,
            sort_order: self.sort_order,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

/// 订阅视图的跨表行（`user_streamers` + `streamers` + `streamer_catalog`）。
///
/// `catalog_status` 取 `Option`：订阅可以早于目录条目存在（历史数据、审核流程中间态），
/// 因此用 LEFT JOIN，取不到时回退成 `draft`（对普通用户等价于不可见）。
#[derive(Debug, sqlx::FromRow)]
struct SubscriptionViewRow {
    streamer_id: i64,
    mid: String,
    name: String,
    avatar_url: String,
    room_id: Option<String>,
    live_url: Option<String>,
    catalog_status: Option<String>,
    schedule_enabled: i64,
    live_notify_enabled: i64,
    live_stats_enabled: i64,
    sort_order: i64,
    revision: i64,
    created_at: String,
    updated_at: String,
}

impl SubscriptionViewRow {
    fn into_view(self) -> SubscriptionView {
        SubscriptionView {
            streamer_id: self.streamer_id,
            mid: self.mid,
            name: self.name,
            avatar_url: self.avatar_url,
            room_id: self.room_id,
            live_url: self.live_url,
            catalog_status: self
                .catalog_status
                .unwrap_or_else(|| CATALOG_DRAFT.to_owned()),
            schedule_enabled: self.schedule_enabled != 0,
            live_notify_enabled: self.live_notify_enabled != 0,
            live_stats_enabled: self.live_stats_enabled != 0,
            sort_order: self.sort_order,
            revision: self.revision,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

/// 「我维护的主播」列表行。
#[derive(Debug, sqlx::FromRow)]
struct ManagedStreamerViewRow {
    streamer_id: i64,
    mid: String,
    name: String,
    avatar_url: String,
    active: i64,
    source: String,
    granted_at: String,
    revoked_at: Option<String>,
}

impl ManagedStreamerViewRow {
    fn into_view(self) -> ManagedStreamerView {
        ManagedStreamerView {
            streamer_id: self.streamer_id,
            mid: self.mid,
            name: self.name,
            avatar_url: self.avatar_url,
            active: self.active != 0,
            source: self.source,
            granted_at: self.granted_at,
            revoked_at: self.revoked_at,
        }
    }
}

/// 「某主播的维护员」列表行。
#[derive(Debug, sqlx::FromRow)]
struct ManagerViewRow {
    user_id: i64,
    email: String,
    display_name: String,
    active: i64,
    source: String,
    granted_at: String,
    revoked_at: Option<String>,
}

impl ManagerViewRow {
    fn into_view(self) -> ManagerView {
        ManagerView {
            user_id: self.user_id,
            email: self.email,
            display_name: self.display_name,
            active: self.active != 0,
            source: self.source,
            granted_at: self.granted_at,
            revoked_at: self.revoked_at,
        }
    }
}

// ---------------------------------------------------------------------------
// 小工具
// ---------------------------------------------------------------------------

/// 领域错误统一走 `AppError::External`，`code` 用 `crate::web::ERR_*`。
fn domain_error(code: &str, message: impl Into<String>) -> AppError {
    AppError::External {
        code: code.to_owned(),
        message: message.into(),
    }
}

/// 授权实体的稳定标识：`{user_id}:{streamer_id}`。
///
/// `streamer_managers` / `user_streamers` 的业务主键都是二元组，变更流与审计需要一个
/// 字符串 `entity_id`，这里固定成同一种拼接方式，便于按实体检索与去重。
fn grant_entity_id(user_id: i64, streamer_id: i64) -> String {
    format!("{user_id}:{streamer_id}")
}

fn bool_to_i64(value: bool) -> i64 {
    if value {
        1
    } else {
        0
    }
}

/// 审计用：目录记录的「变更前」快照（`CatalogRecord` 没有 `Serialize`，手工转 JSON）。
fn catalog_record_json(record: &CatalogRecord) -> serde_json::Value {
    json!({
        "streamerId": record.streamer_id,
        "catalogStatus": record.catalog_status,
        "sortOrder": record.sort_order,
        "createdBy": record.created_by,
        "archivedBy": record.archived_by,
        "archivedAt": record.archived_at,
        "createdAt": record.created_at,
        "updatedAt": record.updated_at,
    })
}

/// 审计用：维护员记录的「变更前」快照。
fn manager_record_json(record: &ManagerRecord) -> serde_json::Value {
    json!({
        "userId": record.user_id,
        "streamerId": record.streamer_id,
        "active": record.active != 0,
        "source": record.source,
        "applicationId": record.application_id,
        "grantedBy": record.granted_by,
        "grantedAt": record.granted_at,
        "revokedBy": record.revoked_by,
        "revokedAt": record.revoked_at,
    })
}

// ---------------------------------------------------------------------------
// 连接级读函数（事务内外通用）
// ---------------------------------------------------------------------------

/// 目录视图的 SELECT 前缀，单点维护列清单。
const CATALOG_VIEW_SELECT: &str = "SELECT c.streamer_id AS streamer_id, st.mid AS mid, \
     st.name AS name, st.avatar_url AS avatar_url, st.room_id AS room_id, st.live_url AS live_url, \
     c.catalog_status AS catalog_status, c.sort_order AS sort_order, c.created_at AS created_at, \
     c.updated_at AS updated_at \
     FROM streamer_catalog c JOIN streamers st ON st.id = c.streamer_id";

/// 订阅视图的 SELECT 前缀。
///
/// `sort_order` 与 `revision` 来自 `streamers`，不是 `user_streamers` —— 见
/// [`SqliteStore::update_subscription`] 的设计说明。
const SUBSCRIPTION_VIEW_SELECT: &str = "SELECT s.streamer_id AS streamer_id, st.mid AS mid, \
     st.name AS name, st.avatar_url AS avatar_url, st.room_id AS room_id, st.live_url AS live_url, \
     c.catalog_status AS catalog_status, s.schedule_enabled AS schedule_enabled, \
     s.live_notify_enabled AS live_notify_enabled, s.live_stats_enabled AS live_stats_enabled, \
     st.sort_order AS sort_order, st.revision AS revision, s.created_at AS created_at, \
     s.updated_at AS updated_at \
     FROM user_streamers s \
     JOIN streamers st ON st.id = s.streamer_id \
     LEFT JOIN streamer_catalog c ON c.streamer_id = s.streamer_id";

async fn catalog_record_on(
    conn: &mut SqliteConnection,
    streamer_id: i64,
) -> AppResult<Option<CatalogRecord>> {
    let record = sqlx::query_as::<_, CatalogRecord>(
        "SELECT id, streamer_id, catalog_status, sort_order, created_by, archived_by, \
                archived_at, created_at, updated_at \
         FROM streamer_catalog WHERE streamer_id = ?",
    )
    .bind(streamer_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(record)
}

async fn catalog_view_on(
    conn: &mut SqliteConnection,
    streamer_id: i64,
) -> AppResult<Option<CatalogEntryView>> {
    let sql = format!("{CATALOG_VIEW_SELECT} WHERE c.streamer_id = ?");
    let row = sqlx::query_as::<_, CatalogViewRow>(&sql)
        .bind(streamer_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(row.map(CatalogViewRow::into_view))
}

async fn list_catalog_on(
    conn: &mut SqliteConnection,
    include_hidden: bool,
) -> AppResult<Vec<CatalogEntryView>> {
    // 归档对普通用户隐藏、下架（unlisted）仍然可见：普通用户只拿 listed + unlisted。
    let rows = if include_hidden {
        let sql = format!("{CATALOG_VIEW_SELECT} ORDER BY c.sort_order ASC, c.streamer_id ASC");
        sqlx::query_as::<_, CatalogViewRow>(&sql)
            .fetch_all(&mut *conn)
            .await?
    } else {
        let sql = format!(
            "{CATALOG_VIEW_SELECT} WHERE c.catalog_status IN (?, ?) \
             ORDER BY c.sort_order ASC, c.streamer_id ASC"
        );
        sqlx::query_as::<_, CatalogViewRow>(&sql)
            .bind(CATALOG_LISTED)
            .bind(CATALOG_UNLISTED)
            .fetch_all(&mut *conn)
            .await?
    };
    Ok(rows.into_iter().map(CatalogViewRow::into_view).collect())
}

/// 写入/更新目录行（不写变更、不写审计、不提权）。
///
/// `sort_order` 为 `None` 时：新行取 0，已有行保持原值 —— 这样「只改状态」的下架/归档
/// 不会把管理端手工排好的顺序抹掉。
///
/// 归档/取消归档时同步维护 `archived_by` / `archived_at`：进入 `archived` 记录归档人，
/// 离开 `archived` 清空，保证审计可以回答「谁在什么时候归档的」。
async fn upsert_catalog_core(
    conn: &mut SqliteConnection,
    streamer_id: i64,
    status: &str,
    sort_order: Option<i64>,
    actor_id: i64,
) -> AppResult<()> {
    if !is_valid_catalog_status(status) {
        return Err(AppError::validation(format!("非法的目录状态: {status}")));
    }
    // `streamer_catalog.streamer_id` 没有外键，先确认主播本体存在，避免留下孤儿目录行
    // （审核流程里也是先有 streamers 行，再写目录行）。
    let exists: Option<i64> = sqlx::query_scalar("SELECT id FROM streamers WHERE id = ?")
        .bind(streamer_id)
        .fetch_optional(&mut *conn)
        .await?;
    if exists.is_none() {
        return Err(domain_error(
            ERR_STREAMER_NOT_AVAILABLE,
            format!("主播 {streamer_id} 不存在，无法写入目录"),
        ));
    }

    let now = now_rfc3339();
    sqlx::query(
        "INSERT INTO streamer_catalog \
             (streamer_id, catalog_status, sort_order, created_by, archived_by, archived_at, \
              created_at, updated_at) \
         VALUES (?1, ?2, COALESCE(?3, 0), ?4, \
                 CASE WHEN ?2 = 'archived' THEN ?4 END, \
                 CASE WHEN ?2 = 'archived' THEN ?5 END, ?5, ?5) \
         ON CONFLICT(streamer_id) DO UPDATE SET \
             catalog_status = excluded.catalog_status, \
             sort_order = COALESCE(?3, streamer_catalog.sort_order), \
             archived_by = CASE WHEN excluded.catalog_status = 'archived' \
                                THEN COALESCE(streamer_catalog.archived_by, excluded.archived_by) \
                                ELSE NULL END, \
             archived_at = CASE WHEN excluded.catalog_status = 'archived' \
                                THEN COALESCE(streamer_catalog.archived_at, excluded.archived_at) \
                                ELSE NULL END, \
             updated_at = excluded.updated_at",
    )
    .bind(streamer_id)
    .bind(status)
    .bind(sort_order)
    .bind(actor_id)
    .bind(&now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn subscription_view_on(
    conn: &mut SqliteConnection,
    user_id: i64,
    streamer_id: i64,
) -> AppResult<Option<SubscriptionView>> {
    let sql = format!("{SUBSCRIPTION_VIEW_SELECT} WHERE s.user_id = ? AND s.streamer_id = ?");
    let row = sqlx::query_as::<_, SubscriptionViewRow>(&sql)
        .bind(user_id)
        .bind(streamer_id)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(row.map(SubscriptionViewRow::into_view))
}

async fn list_subscriptions_on(
    conn: &mut SqliteConnection,
    user_id: i64,
) -> AppResult<Vec<SubscriptionView>> {
    let sql = format!(
        "{SUBSCRIPTION_VIEW_SELECT} WHERE s.user_id = ? \
         ORDER BY st.sort_order ASC, s.streamer_id ASC"
    );
    let rows = sqlx::query_as::<_, SubscriptionViewRow>(&sql)
        .bind(user_id)
        .fetch_all(&mut *conn)
        .await?;
    Ok(rows
        .into_iter()
        .map(SubscriptionViewRow::into_view)
        .collect())
}

/// 插入订阅行，返回「本次是否真的新增」。
///
/// 三个偏好开关不写死值：交给 `schema.rs` 的列默认值（全部为 1，即默认开启日程展示与通知），
/// 让建表脚本成为默认值的唯一出处。
async fn insert_subscription_core(
    conn: &mut SqliteConnection,
    user_id: i64,
    streamer_id: i64,
) -> AppResult<bool> {
    let now = now_rfc3339();
    let result = sqlx::query(
        "INSERT INTO user_streamers (user_id, streamer_id, created_at, updated_at) \
         VALUES (?, ?, ?, ?) \
         ON CONFLICT(user_id, streamer_id) DO NOTHING",
    )
    .bind(user_id)
    .bind(streamer_id)
    .bind(&now)
    .bind(&now)
    .execute(&mut *conn)
    .await?;
    Ok(result.rows_affected() > 0)
}

async fn subscribed_streamer_ids_on(
    conn: &mut SqliteConnection,
    user_id: i64,
) -> AppResult<Vec<i64>> {
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT streamer_id FROM user_streamers WHERE user_id = ? ORDER BY streamer_id ASC",
    )
    .bind(user_id)
    .fetch_all(&mut *conn)
    .await?;
    Ok(ids)
}

async fn managed_streamer_ids_on(conn: &mut SqliteConnection, user_id: i64) -> AppResult<Vec<i64>> {
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT streamer_id FROM streamer_managers \
         WHERE user_id = ? AND active = 1 ORDER BY streamer_id ASC",
    )
    .bind(user_id)
    .fetch_all(&mut *conn)
    .await?;
    Ok(ids)
}

async fn active_manager_record_on(
    conn: &mut SqliteConnection,
    user_id: i64,
    streamer_id: i64,
) -> AppResult<Option<ManagerRecord>> {
    let record = sqlx::query_as::<_, ManagerRecord>(
        "SELECT id, user_id, streamer_id, active, source, application_id, granted_by, \
                granted_at, revoked_by, revoked_at, created_at, updated_at \
         FROM streamer_managers \
         WHERE user_id = ? AND streamer_id = ? AND active = 1 LIMIT 1",
    )
    .bind(user_id)
    .bind(streamer_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(record)
}

async fn latest_web_change_seq_on(conn: &mut SqliteConnection) -> AppResult<i64> {
    let seq: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(seq), 0) FROM web_changes")
        .fetch_one(&mut *conn)
        .await?;
    Ok(seq)
}

/// 目录写入的公共流程：单一事务内完成「读旧值 → 写目录 → 变更 → 提权 → 审计」。
///
/// 只有「跨过 listed 边界」才写变更日志（`listed` ↔ 非 `listed`）：这是普通用户可见集合
/// 真正发生变化的时刻（上架出现、下架/归档消失）。`sort_order`、`archived_by` 这类
/// 不改变可见集合的细节不产生变更行，客户端可通过 `permission_version` 提升后重新拉目录。
async fn apply_catalog_status(
    pool: &SqlitePool,
    streamer_id: i64,
    status: &str,
    sort_order: Option<i64>,
    actor: &WebActor,
    audit: &AuditKey,
) -> AppResult<CatalogEntryView> {
    if !is_valid_catalog_status(status) {
        return Err(AppError::validation(format!("非法的目录状态: {status}")));
    }

    let mut tx = web_tx::begin_immediate(pool).await?;
    let before = catalog_record_on(&mut tx, streamer_id).await?;
    upsert_catalog_core(&mut tx, streamer_id, status, sort_order, actor.user_id).await?;
    let view = catalog_view_on(&mut tx, streamer_id)
        .await?
        .ok_or_else(|| {
            domain_error(
                ERR_STREAMER_NOT_AVAILABLE,
                format!("主播 {streamer_id} 的目录视图读取失败"),
            )
        })?;

    let was_listed = before
        .as_ref()
        .map(|record| record.catalog_status == CATALOG_LISTED)
        .unwrap_or(false);
    let is_listed = status == CATALOG_LISTED;
    if was_listed != is_listed {
        let entry = NewChangeEntry {
            kind: CHANGE_CATALOG.to_owned(),
            entity_type: "streamer".to_owned(),
            entity_id: streamer_id.to_string(),
            operation: OPERATION_UPSERT.to_owned(),
            streamer_id: Some(streamer_id),
            user_id: None,
            requires_subscription: false,
            payload_json: Some(serde_json::to_string(&view)?),
        };
        web_tx::append_web_change(&mut tx, &entry).await?;
    }

    // 目录状态直接影响「谁能看到谁」，一律提升权限版本，让在线客户端重新取快照。
    web_tx::bump_permission_version(&mut tx).await?;

    let action = if before.is_some() {
        "streamer_catalog.update"
    } else {
        "streamer_catalog.create"
    };
    let mut input = actor.audit_input(action, "streamer", Some(streamer_id.to_string()));
    input.streamer_id = Some(streamer_id);
    input.before_json = before
        .as_ref()
        .map(|record| serde_json::to_string(&catalog_record_json(record)))
        .transpose()?;
    input.after_json = Some(serde_json::to_string(&view)?);
    web_tx::append_audit(&mut tx, audit, &input).await?;

    tx.commit().await?;
    Ok(view)
}

impl SqliteStore {
    // -----------------------------------------------------------------------
    // 主播目录
    // -----------------------------------------------------------------------

    /// 目录列表。
    ///
    /// `include_hidden = false`（普通用户）只返回 `listed` + `unlisted`：
    /// 下架（`unlisted`）仍然可见但不可新订阅，归档（`archived`）与草稿（`draft`）不可见。
    /// `include_hidden = true` 是管理端视角，返回全部状态。
    pub async fn list_catalog(&self, include_hidden: bool) -> AppResult<Vec<CatalogEntryView>> {
        list_catalog_on(&mut *self.pool.acquire().await?, include_hidden).await
    }

    /// 读取目录原始行（含 `created_by` / 归档信息），不存在时返回 `None`。
    pub async fn catalog_record(&self, streamer_id: i64) -> AppResult<Option<CatalogRecord>> {
        catalog_record_on(&mut *self.pool.acquire().await?, streamer_id).await
    }

    /// 读取目录视图（JOIN `streamers` 后的对外形态）。
    pub async fn catalog_view(&self, streamer_id: i64) -> AppResult<Option<CatalogEntryView>> {
        catalog_view_on(&mut *self.pool.acquire().await?, streamer_id).await
    }

    /// 写入目录条目（管理端「上架/调序」入口）。
    ///
    /// 校验状态合法 → 写 `streamer_catalog` →（跨 listed 边界时）写 `catalog` 变更 →
    /// 提升 `permission_version` → 审计 `streamer_catalog.create` / `streamer_catalog.update`，
    /// 全部在同一个 `BEGIN IMMEDIATE` 事务内。
    pub async fn upsert_catalog_entry(
        &self,
        streamer_id: i64,
        status: &str,
        sort_order: i64,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<CatalogEntryView> {
        apply_catalog_status(
            &self.pool,
            streamer_id,
            status,
            Some(sort_order),
            actor,
            audit,
        )
        .await
    }

    /// 只改目录状态（上架/下架/归档/草稿），保留既有 `sort_order`。
    ///
    /// 目录条目不存在时按「插入」处理（审计动作记为 `streamer_catalog.create`），
    /// 这样管理端重复点击上架是幂等的。
    pub async fn set_catalog_status(
        &self,
        streamer_id: i64,
        status: &str,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<CatalogEntryView> {
        apply_catalog_status(&self.pool, streamer_id, status, None, actor, audit).await
    }

    // -----------------------------------------------------------------------
    // 维护员授权（单主播授权，不是角色）
    // -----------------------------------------------------------------------

    /// 某用户维护的主播列表；`include_revoked = true` 时把已撤销的历史授权也带上。
    pub async fn list_managed_streamers(
        &self,
        user_id: i64,
        include_revoked: bool,
    ) -> AppResult<Vec<ManagedStreamerView>> {
        let sql = if include_revoked {
            "SELECT m.streamer_id AS streamer_id, st.mid AS mid, st.name AS name, \
                    st.avatar_url AS avatar_url, m.active AS active, m.source AS source, \
                    m.granted_at AS granted_at, m.revoked_at AS revoked_at \
             FROM streamer_managers m JOIN streamers st ON st.id = m.streamer_id \
             WHERE m.user_id = ? \
             ORDER BY m.active DESC, m.granted_at DESC, m.streamer_id ASC"
        } else {
            "SELECT m.streamer_id AS streamer_id, st.mid AS mid, st.name AS name, \
                    st.avatar_url AS avatar_url, m.active AS active, m.source AS source, \
                    m.granted_at AS granted_at, m.revoked_at AS revoked_at \
             FROM streamer_managers m JOIN streamers st ON st.id = m.streamer_id \
             WHERE m.user_id = ? AND m.active = 1 \
             ORDER BY m.granted_at DESC, m.streamer_id ASC"
        };
        let rows = sqlx::query_as::<_, ManagedStreamerViewRow>(sql)
            .bind(user_id)
            .fetch_all(&mut *self.pool.acquire().await?)
            .await?;
        Ok(rows
            .into_iter()
            .map(ManagedStreamerViewRow::into_view)
            .collect())
    }

    /// 某主播的全部维护员（含历史撤销记录）。邮箱等个人信息只应给管理员看。
    pub async fn list_streamer_managers(&self, streamer_id: i64) -> AppResult<Vec<ManagerView>> {
        let rows = sqlx::query_as::<_, ManagerViewRow>(
            "SELECT m.user_id AS user_id, u.email AS email, u.display_name AS display_name, \
                    m.active AS active, m.source AS source, m.granted_at AS granted_at, \
                    m.revoked_at AS revoked_at \
             FROM streamer_managers m JOIN web_users u ON u.id = m.user_id \
             WHERE m.streamer_id = ? \
             ORDER BY m.active DESC, m.granted_at DESC, m.user_id ASC",
        )
        .bind(streamer_id)
        .fetch_all(&mut *self.pool.acquire().await?)
        .await?;
        Ok(rows.into_iter().map(ManagerViewRow::into_view).collect())
    }

    /// 授予单主播维护权。
    ///
    /// 事务内：校验目标用户存在且 `status='active'`（否则 `ERR_USER_NOT_FOUND`）→ 写
    /// `streamer_managers`（部分唯一索引 `(user_id, streamer_id) WHERE active = 1` 保证
    /// 不会出现重复有效授权）→ `manager` 变更 → `manager_assignment` 通知 →
    /// 提权 → 审计 `streamer_manager.grant`。
    ///
    /// 幂等：已经存在「同来源、同申请」的有效授权时直接返回，不产生重复变更/通知/审计
    /// （`docs/23-multiuser-web-platform-plan.md` §4.10）。
    pub async fn grant_streamer_manager(
        &self,
        user_id: i64,
        streamer_id: i64,
        source: &str,
        application_id: Option<i64>,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<()> {
        if source != MANAGER_SOURCE_MANUAL && source != MANAGER_SOURCE_APPLICATION {
            return Err(AppError::validation(format!(
                "非法的维护员授权来源: {source}"
            )));
        }

        let mut tx = web_tx::begin_immediate(&self.pool).await?;

        let status: Option<String> =
            sqlx::query_scalar("SELECT status FROM web_users WHERE id = ?")
                .bind(user_id)
                .fetch_optional(&mut *tx)
                .await?;
        if status.as_deref() != Some(USER_STATUS_ACTIVE) {
            return Err(domain_error(
                ERR_USER_NOT_FOUND,
                format!("目标用户 {user_id} 不存在或未处于启用状态，无法授权"),
            ));
        }

        let before = active_manager_record_on(&mut tx, user_id, streamer_id).await?;
        if let Some(record) = &before {
            if record.source == source && record.application_id == application_id {
                // 重复授权：状态已经是目标状态，不写任何副作用。
                tx.commit().await?;
                return Ok(());
            }
        }

        grant_manager_row(
            &mut tx,
            user_id,
            streamer_id,
            source,
            application_id,
            actor.user_id,
        )
        .await?;

        let entity_id = grant_entity_id(user_id, streamer_id);
        let payload = json!({
            "userId": user_id,
            "streamerId": streamer_id,
            "active": true,
            "source": source,
            "applicationId": application_id,
        });
        let entry = NewChangeEntry {
            kind: CHANGE_MANAGER.to_owned(),
            entity_type: "manager".to_owned(),
            entity_id: entity_id.clone(),
            operation: OPERATION_UPSERT.to_owned(),
            streamer_id: Some(streamer_id),
            user_id: Some(user_id),
            requires_subscription: false,
            payload_json: Some(payload.to_string()),
        };
        web_tx::append_web_change(&mut tx, &entry).await?;

        let now = now_rfc3339();
        // 去重键按「主播 + 用户 + 日期」：同一天重复授权只留一条站内通知。
        let dedupe_date = now.get(..10).unwrap_or(now.as_str()).to_owned();
        let streamer_name: Option<String> =
            sqlx::query_scalar("SELECT name FROM streamers WHERE id = ?")
                .bind(streamer_id)
                .fetch_optional(&mut *tx)
                .await?;
        let notification = NewNotification {
            user_id,
            kind: NOTIFICATION_MANAGER_ASSIGNMENT.to_owned(),
            title: "你已成为主播维护员".to_owned(),
            body: match &streamer_name {
                Some(name) => format!("你已获得主播「{name}」的日程维护权限"),
                None => format!("你已获得主播 {streamer_id} 的日程维护权限"),
            },
            related_type: Some("streamer".to_owned()),
            related_id: Some(streamer_id),
            dedupe_key: format!("mgr:{streamer_id}:{user_id}:{dedupe_date}"),
            created_at: now.clone(),
            expires_at: None,
        };
        web_tx::append_notification(&mut tx, &notification).await?;

        web_tx::bump_permission_version(&mut tx).await?;

        let mut input = actor.audit_input(
            "streamer_manager.grant",
            "streamer_manager",
            Some(entity_id),
        );
        input.streamer_id = Some(streamer_id);
        input.application_id = application_id;
        input.before_json = before
            .as_ref()
            .map(|record| serde_json::to_string(&manager_record_json(record)))
            .transpose()?;
        input.after_json = Some(payload.to_string());
        web_tx::append_audit(&mut tx, audit, &input).await?;

        tx.commit().await?;
        Ok(())
    }

    /// 撤销单主播维护权：把 `active=1` 的行置 0 并写 `revoked_at/revoked_by`，历史行保留。
    ///
    /// 没有有效授权时返回 `Ok(false)`（幂等）；有变化时同样写 `manager` 变更、
    /// `manager_assignment` 通知、提权与 `streamer_manager.revoke` 审计。
    pub async fn revoke_streamer_manager(
        &self,
        user_id: i64,
        streamer_id: i64,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<bool> {
        let mut tx = web_tx::begin_immediate(&self.pool).await?;

        let before = active_manager_record_on(&mut tx, user_id, streamer_id).await?;
        let now = now_rfc3339();
        let affected = sqlx::query(
            "UPDATE streamer_managers \
             SET active = 0, revoked_by = ?, revoked_at = ?, updated_at = ? \
             WHERE user_id = ? AND streamer_id = ? AND active = 1",
        )
        .bind(actor.user_id)
        .bind(&now)
        .bind(&now)
        .bind(user_id)
        .bind(streamer_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if affected == 0 {
            tx.commit().await?;
            return Ok(false);
        }

        let entity_id = grant_entity_id(user_id, streamer_id);
        let entry = NewChangeEntry {
            kind: CHANGE_MANAGER.to_owned(),
            entity_type: "manager".to_owned(),
            entity_id: entity_id.clone(),
            operation: OPERATION_DELETE.to_owned(),
            streamer_id: Some(streamer_id),
            user_id: Some(user_id),
            requires_subscription: false,
            payload_json: None,
        };
        web_tx::append_web_change(&mut tx, &entry).await?;

        let dedupe_date = now.get(..10).unwrap_or(now.as_str()).to_owned();
        let streamer_name: Option<String> =
            sqlx::query_scalar("SELECT name FROM streamers WHERE id = ?")
                .bind(streamer_id)
                .fetch_optional(&mut *tx)
                .await?;
        let notification = NewNotification {
            user_id,
            kind: NOTIFICATION_MANAGER_ASSIGNMENT.to_owned(),
            title: "主播维护权限已收回".to_owned(),
            body: match &streamer_name {
                Some(name) => format!("你对主播「{name}」的日程维护权限已被收回"),
                None => format!("你对主播 {streamer_id} 的日程维护权限已被收回"),
            },
            related_type: Some("streamer".to_owned()),
            related_id: Some(streamer_id),
            dedupe_key: format!("mgr-revoke:{streamer_id}:{user_id}:{dedupe_date}"),
            created_at: now.clone(),
            expires_at: None,
        };
        web_tx::append_notification(&mut tx, &notification).await?;

        web_tx::bump_permission_version(&mut tx).await?;

        let mut input = actor.audit_input(
            "streamer_manager.revoke",
            "streamer_manager",
            Some(entity_id),
        );
        input.streamer_id = Some(streamer_id);
        input.application_id = before.as_ref().and_then(|record| record.application_id);
        input.before_json = before
            .as_ref()
            .map(|record| serde_json::to_string(&manager_record_json(record)))
            .transpose()?;
        input.after_json = Some(
            json!({
                "userId": user_id,
                "streamerId": streamer_id,
                "active": false,
                "revokedBy": actor.user_id,
                "revokedAt": now,
            })
            .to_string(),
        );
        web_tx::append_audit(&mut tx, audit, &input).await?;

        tx.commit().await?;
        Ok(true)
    }

    /// 是否可维护某主播：管理员恒为 `true`，其余看 `streamer_managers` 的有效授权。
    ///
    /// 注意这是「读现状」，写入前仍必须在事务内重新判断（授权可能刚被撤销）。
    pub async fn can_manage_streamer(&self, user_id: i64, streamer_id: i64) -> AppResult<bool> {
        let mut conn = self.pool.acquire().await?;
        let role: Option<String> = sqlx::query_scalar("SELECT role FROM web_users WHERE id = ?")
            .bind(user_id)
            .fetch_optional(&mut *conn)
            .await?;
        if role.as_deref() == Some(ROLE_ADMIN) {
            return Ok(true);
        }
        let granted: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM streamer_managers \
             WHERE user_id = ? AND streamer_id = ? AND active = 1 LIMIT 1",
        )
        .bind(user_id)
        .bind(streamer_id)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(granted.is_some())
    }

    /// 该用户当前有效维护的主播 id（升序）。
    pub async fn managed_streamer_ids(&self, user_id: i64) -> AppResult<Vec<i64>> {
        managed_streamer_ids_on(&mut *self.pool.acquire().await?, user_id).await
    }

    // -----------------------------------------------------------------------
    // 用户订阅
    // -----------------------------------------------------------------------

    /// 某用户的全部订阅（含目录状态与偏好），按主播排序值升序。
    pub async fn list_subscriptions(&self, user_id: i64) -> AppResult<Vec<SubscriptionView>> {
        list_subscriptions_on(&mut *self.pool.acquire().await?, user_id).await
    }

    /// 单条订阅视图；未订阅返回 `None`。
    pub async fn subscription_view(
        &self,
        user_id: i64,
        streamer_id: i64,
    ) -> AppResult<Option<SubscriptionView>> {
        subscription_view_on(&mut *self.pool.acquire().await?, user_id, streamer_id).await
    }

    /// 新增订阅，返回 `(视图, 是否真的新增)`。
    ///
    /// 前置条件：目录存在且 `catalog_status = 'listed'`，否则 `ERR_STREAMER_NOT_AVAILABLE`
    /// （`unlisted` 下架、`archived` 归档、`draft` 草稿都不接受新订阅）。
    /// 已订阅时保持幂等，返回 `(view, false)` 且不写任何副作用。
    ///
    /// 同一事务内还会写离线幂等回执 `web_mutation_receipts`（`mutation` 给出时），
    /// 保证客户端重放同一次 `mutationId` 拿到同一份结果。
    pub async fn add_user_subscription(
        &self,
        user_id: i64,
        streamer_id: i64,
        actor: &WebActor,
        audit: &AuditKey,
        mutation: Option<&MutationKey>,
    ) -> AppResult<(SubscriptionView, bool)> {
        let mut tx = web_tx::begin_immediate(&self.pool).await?;

        let status: Option<String> =
            sqlx::query_scalar("SELECT catalog_status FROM streamer_catalog WHERE streamer_id = ?")
                .bind(streamer_id)
                .fetch_optional(&mut *tx)
                .await?;
        if status.as_deref() != Some(CATALOG_LISTED) {
            return Err(domain_error(
                ERR_STREAMER_NOT_AVAILABLE,
                format!("主播 {streamer_id} 当前不可订阅（未上架或已归档）"),
            ));
        }

        let changed = insert_subscription_core(&mut tx, user_id, streamer_id).await?;
        let view = subscription_view_on(&mut tx, user_id, streamer_id)
            .await?
            .ok_or_else(|| {
                domain_error(
                    ERR_STREAMER_NOT_AVAILABLE,
                    format!("主播 {streamer_id} 的订阅视图读取失败（主播记录不存在）"),
                )
            })?;

        if changed {
            let entry = NewChangeEntry {
                kind: CHANGE_SUBSCRIPTION.to_owned(),
                entity_type: "subscription".to_owned(),
                entity_id: grant_entity_id(user_id, streamer_id),
                operation: OPERATION_UPSERT.to_owned(),
                streamer_id: Some(streamer_id),
                user_id: Some(user_id),
                requires_subscription: false,
                payload_json: Some(serde_json::to_string(&view)?),
            };
            web_tx::append_web_change(&mut tx, &entry).await?;

            web_tx::bump_permission_version(&mut tx).await?;

            let mut input = actor.audit_input(
                "subscription.create",
                "subscription",
                Some(grant_entity_id(user_id, streamer_id)),
            );
            input.streamer_id = Some(streamer_id);
            input.after_json = Some(serde_json::to_string(&view)?);
            web_tx::append_audit(&mut tx, audit, &input).await?;
        }

        if let Some(key) = mutation {
            let now = now_rfc3339();
            sqlx::query(
                "INSERT INTO web_mutation_receipts \
                     (user_id, device_id, mutation_id, entity_type, operation, request_hash, \
                      result_json, applied_at, created_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT(user_id, mutation_id) DO NOTHING",
            )
            .bind(user_id)
            .bind(&key.device_id)
            .bind(&key.mutation_id)
            .bind("subscription")
            .bind(OPERATION_UPSERT)
            .bind(&key.request_hash)
            .bind(serde_json::to_string(&view)?)
            .bind(&now)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok((view, changed))
    }

    /// 更新订阅偏好（日程展示 / 直播通知 / 直播数据三个开关）。
    ///
    /// 乐观锁与排序值的来源说明：`user_streamers` 表**没有** `sort_order` 与 `revision`
    /// 列（见 `crates/core/src/web/schema.rs`），`SubscriptionView` 里的这两个字段来自
    /// JOIN 的 `streamers` 表。因此这里：
    ///
    /// - 只写三个开关 + `updated_at`，不改 `streamers`（主播的排序与 `revision` 属于
    ///   全局业务数据，被所有用户共享，不能被单个用户的偏好覆盖）；
    /// - `patch.revision` 只用于冲突判定：与 `streamers.revision` 不一致即
    ///   `ERR_REVISION_CONFLICT`，让客户端重新拉一次；
    /// - `patch.sort_order` 当前不作写入口（用户级自定义排序需要独立列，见交付说明），
    ///   仅作为读值由 JOIN 提供。
    ///
    /// 偏好与库中取值完全一致时不写变更、不提权、不写审计，直接返回当前视图（幂等）。
    pub async fn update_user_subscription(
        &self,
        user_id: i64,
        streamer_id: i64,
        patch: &SubscriptionPatch,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<SubscriptionView> {
        let mut tx = web_tx::begin_immediate(&self.pool).await?;

        let current = subscription_view_on(&mut tx, user_id, streamer_id)
            .await?
            .ok_or_else(|| {
                domain_error(
                    ERR_STREAMER_NOT_AVAILABLE,
                    format!("未订阅主播 {streamer_id}，无法更新订阅偏好"),
                )
            })?;

        if let Some(revision) = patch.revision {
            if revision != current.revision {
                return Err(domain_error(
                    ERR_REVISION_CONFLICT,
                    format!(
                        "订阅版本已变化（客户端 {revision}，服务端 {}），请刷新后重试",
                        current.revision
                    ),
                ));
            }
        }

        let schedule_enabled = patch.schedule_enabled.unwrap_or(current.schedule_enabled);
        let live_notify_enabled = patch
            .live_notify_enabled
            .unwrap_or(current.live_notify_enabled);
        let live_stats_enabled = patch
            .live_stats_enabled
            .unwrap_or(current.live_stats_enabled);

        if schedule_enabled == current.schedule_enabled
            && live_notify_enabled == current.live_notify_enabled
            && live_stats_enabled == current.live_stats_enabled
        {
            tx.commit().await?;
            return Ok(current);
        }

        let now = now_rfc3339();
        sqlx::query(
            "UPDATE user_streamers \
             SET schedule_enabled = ?, live_notify_enabled = ?, live_stats_enabled = ?, updated_at = ? \
             WHERE user_id = ? AND streamer_id = ?",
        )
        .bind(bool_to_i64(schedule_enabled))
        .bind(bool_to_i64(live_notify_enabled))
        .bind(bool_to_i64(live_stats_enabled))
        .bind(&now)
        .bind(user_id)
        .bind(streamer_id)
        .execute(&mut *tx)
        .await?;

        let updated = subscription_view_on(&mut tx, user_id, streamer_id)
            .await?
            .ok_or_else(|| {
                domain_error(
                    ERR_STREAMER_NOT_AVAILABLE,
                    format!("主播 {streamer_id} 的订阅视图读取失败"),
                )
            })?;

        let entry = NewChangeEntry {
            kind: CHANGE_SUBSCRIPTION.to_owned(),
            entity_type: "subscription".to_owned(),
            entity_id: grant_entity_id(user_id, streamer_id),
            operation: OPERATION_UPSERT.to_owned(),
            streamer_id: Some(streamer_id),
            user_id: Some(user_id),
            requires_subscription: false,
            payload_json: Some(serde_json::to_string(&updated)?),
        };
        web_tx::append_web_change(&mut tx, &entry).await?;

        // 开关会影响日程可见性（`schedule_enabled`），属于「可见集合」变化。
        web_tx::bump_permission_version(&mut tx).await?;

        let mut input = actor.audit_input(
            "subscription.update",
            "subscription",
            Some(grant_entity_id(user_id, streamer_id)),
        );
        input.streamer_id = Some(streamer_id);
        input.before_json = Some(serde_json::to_string(&current)?);
        input.after_json = Some(serde_json::to_string(&updated)?);
        web_tx::append_audit(&mut tx, audit, &input).await?;

        tx.commit().await?;
        Ok(updated)
    }

    /// 取消订阅，返回是否真的删掉了。
    ///
    /// 取消订阅不影响维护权（`streamer_managers` 是独立授权）。
    pub async fn remove_subscription(
        &self,
        user_id: i64,
        streamer_id: i64,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<bool> {
        let mut tx = web_tx::begin_immediate(&self.pool).await?;

        let before = subscription_view_on(&mut tx, user_id, streamer_id).await?;
        let affected =
            sqlx::query("DELETE FROM user_streamers WHERE user_id = ? AND streamer_id = ?")
                .bind(user_id)
                .bind(streamer_id)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        if affected == 0 {
            tx.commit().await?;
            return Ok(false);
        }

        let entry = NewChangeEntry {
            kind: CHANGE_SUBSCRIPTION.to_owned(),
            entity_type: "subscription".to_owned(),
            entity_id: grant_entity_id(user_id, streamer_id),
            operation: OPERATION_DELETE.to_owned(),
            streamer_id: Some(streamer_id),
            user_id: Some(user_id),
            requires_subscription: false,
            payload_json: None,
        };
        web_tx::append_web_change(&mut tx, &entry).await?;

        web_tx::bump_permission_version(&mut tx).await?;

        let mut input = actor.audit_input(
            "subscription.delete",
            "subscription",
            Some(grant_entity_id(user_id, streamer_id)),
        );
        input.streamer_id = Some(streamer_id);
        input.before_json = before.as_ref().map(serde_json::to_string).transpose()?;
        web_tx::append_audit(&mut tx, audit, &input).await?;

        tx.commit().await?;
        Ok(true)
    }

    /// 该用户有效订阅的主播 id（升序）。
    pub async fn subscribed_streamer_ids(&self, user_id: i64) -> AppResult<Vec<i64>> {
        subscribed_streamer_ids_on(&mut *self.pool.acquire().await?, user_id).await
    }

    /// 权限快照：`permission_version` + 维护中的主播 + 订阅的主播。
    ///
    /// 三项在同一个只读事务里读取，避免客户端拿到「版本号与集合不匹配」的中间态。
    pub async fn permission_snapshot(&self, user_id: i64) -> AppResult<PermissionSnapshot> {
        let mut tx = self.pool.begin().await?;
        let permission_version = web_tx::permission_version(&mut tx).await?;
        let managed_streamer_ids = managed_streamer_ids_on(&mut tx, user_id).await?;
        let subscribed_streamer_ids = subscribed_streamer_ids_on(&mut tx, user_id).await?;
        tx.commit().await?;
        Ok(PermissionSnapshot {
            permission_version,
            managed_streamer_ids,
            subscribed_streamer_ids,
        })
    }

    // -----------------------------------------------------------------------
    // 变更流
    // -----------------------------------------------------------------------

    /// 变更流的最新 `seq`（无任何变更时为 0）。
    pub async fn latest_web_change_seq(&self) -> AppResult<i64> {
        latest_web_change_seq_on(&mut *self.pool.acquire().await?).await
    }

    /// 拉取某用户可见的变更分页。
    ///
    /// 可见性规则（`docs/24-web-implementation-contract.md` §3.2）：
    ///
    /// - `user_id` 等于本人的行：本人专属变更（订阅、通知、申请等）；
    /// - `user_id IS NULL` 的行是广播变更，其中 `requires_subscription = 1` 的只发给
    ///   「当前订阅了该主播」的用户；
    /// - 其它用户的行一律不可见。
    ///
    /// `has_more` 通过多取一条判断；`cursor` 返回本页最后一条 `seq`，无变更时原样返回入参。
    /// `reset_required` 固定为 `false`：v1 的 `web_changes` 不做保留期裁剪后的断档提示，
    /// 若将来引入 `prune_web_changes` 定期清理，需要在这里比较「最小保留 seq」再置位。
    pub async fn web_changes_after(
        &self,
        user_id: i64,
        cursor: i64,
        limit: i64,
    ) -> AppResult<WebChangesPage> {
        if cursor < 0 {
            return Err(AppError::validation("变更游标不能为负数"));
        }
        let limit = limit.clamp(1, WEB_CHANGES_PAGE_MAX);

        let mut tx = self.pool.begin().await?;
        let latest_seq = latest_web_change_seq_on(&mut tx).await?;
        let rows = sqlx::query_as::<_, WebChangeRecord>(
            "SELECT seq, kind, entity_type, entity_id, operation, streamer_id, user_id, \
                    requires_subscription, payload_json, created_at \
             FROM web_changes \
             WHERE seq > ? \
               AND ( \
                     user_id = ? \
                     OR ( \
                          user_id IS NULL \
                          AND ( \
                                requires_subscription = 0 \
                                OR streamer_id IN ( \
                                     SELECT s.streamer_id FROM user_streamers s WHERE s.user_id = ? \
                                   ) \
                              ) \
                        ) \
                   ) \
             ORDER BY seq ASC LIMIT ?",
        )
        .bind(cursor)
        .bind(user_id)
        .bind(user_id)
        .bind(limit + 1)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        let has_more = rows.len() as i64 > limit;
        let changes: Vec<WebChangeEntry> = rows
            .iter()
            .take(limit as usize)
            .map(WebChangeEntry::from_record)
            .collect();
        let next_cursor = changes.last().map(|entry| entry.seq).unwrap_or(cursor);
        Ok(WebChangesPage {
            cursor: next_cursor,
            latest_seq,
            has_more,
            reset_required: false,
            changes,
        })
    }

    /// 清理 `created_at` 早于 `older_than`（RFC3339）的变更行，返回删除行数。
    ///
    /// 用 `julianday` 比较真实时间，避免调用方传入带不同时区偏移的时间串时按字符串比较出错；
    /// 时间串非法时 `julianday` 返回 `NULL`，不会误删。
    pub async fn prune_web_changes(&self, older_than: &str) -> AppResult<u64> {
        let deleted =
            sqlx::query("DELETE FROM web_changes WHERE julianday(created_at) < julianday(?)")
                .bind(older_than)
                .execute(&mut *self.pool.acquire().await?)
                .await?
                .rows_affected();
        Ok(deleted)
    }
}

// ---------------------------------------------------------------------------
// 供审核事务（A3 `store/web_applications.rs`）复用的连接级写函数
//
// 三个函数都**不开事务、不写审计、不发通知**，只做行级写入，交给调用方在
// `BEGIN IMMEDIATE` 事务里组织「目录 + 授权 + 默认订阅 + 变更 + 审计」。
// ---------------------------------------------------------------------------

/// 写入/更新目录行：审核通过时把主播放进目录（不写变更、不写审计、不提权）。
///
/// `sort_order` 保持既有值（新行为 0），归档元数据由内部按状态维护。
pub(crate) async fn upsert_catalog_row(
    conn: &mut SqliteConnection,
    streamer_id: i64,
    status: &str,
    actor_id: i64,
) -> AppResult<()> {
    upsert_catalog_core(conn, streamer_id, status, None, actor_id).await
}

/// 授予单主播维护权（行级写入）。
///
/// 已有有效授权时更新 `source/application_id/granted_by/updated_at`，
/// 否则插入新行；撤销后的历史行保持原样，重新授权会新增一行，审计链上两次授权都可追溯。
pub(crate) async fn grant_manager_row(
    conn: &mut SqliteConnection,
    user_id: i64,
    streamer_id: i64,
    source: &str,
    application_id: Option<i64>,
    granted_by: i64,
) -> AppResult<()> {
    let now = now_rfc3339();
    let existing: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM streamer_managers \
         WHERE user_id = ? AND streamer_id = ? AND active = 1",
    )
    .bind(user_id)
    .bind(streamer_id)
    .fetch_optional(&mut *conn)
    .await?;

    match existing {
        Some(id) => {
            sqlx::query(
                "UPDATE streamer_managers \
                 SET source = ?, application_id = ?, granted_by = ?, updated_at = ? \
                 WHERE id = ?",
            )
            .bind(source)
            .bind(application_id)
            .bind(granted_by)
            .bind(&now)
            .bind(id)
            .execute(&mut *conn)
            .await?;
        }
        None => {
            sqlx::query(
                "INSERT INTO streamer_managers \
                     (user_id, streamer_id, active, source, application_id, granted_by, \
                      granted_at, revoked_by, revoked_at, created_at, updated_at) \
                 VALUES (?, ?, 1, ?, ?, ?, ?, NULL, NULL, ?, ?)",
            )
            .bind(user_id)
            .bind(streamer_id)
            .bind(source)
            .bind(application_id)
            .bind(granted_by)
            .bind(&now)
            .bind(&now)
            .bind(&now)
            .execute(&mut *conn)
            .await?;
        }
    }
    Ok(())
}

/// 插入订阅行（行级写入，`ON CONFLICT(user_id, streamer_id) DO NOTHING`）。
///
/// 已有订阅时不覆盖用户的偏好，符合「审核通过默认订阅不覆盖已有设置」的口径。
pub(crate) async fn insert_subscription_row(
    conn: &mut SqliteConnection,
    user_id: i64,
    streamer_id: i64,
) -> AppResult<()> {
    insert_subscription_core(conn, user_id, streamer_id)
        .await
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::CATALOG_ARCHIVED;

    fn test_audit_key() -> AuditKey {
        AuditKey::new("test-audit-key", b"oshi-cal-web-catalog-test".to_vec())
    }

    async fn insert_web_user(store: &SqliteStore, email: &str, role: &str) -> i64 {
        let now = now_rfc3339();
        let mut conn = store.pool.acquire().await.expect("取连接失败");
        sqlx::query(
            "INSERT INTO web_users \
                 (email, email_normalized, display_name, password_hash, role, status, \
                  created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(email)
        .bind(email)
        .bind(email.split('@').next().unwrap_or(email))
        .bind("test-password-hash")
        .bind(role)
        .bind(USER_STATUS_ACTIVE)
        .bind(&now)
        .bind(&now)
        .execute(&mut *conn)
        .await
        .expect("插入测试用户失败");
        sqlx::query_scalar::<_, i64>("SELECT id FROM web_users WHERE email_normalized = ?")
            .bind(email)
            .fetch_one(&mut *conn)
            .await
            .expect("读取测试用户 id 失败")
    }

    async fn insert_streamer(store: &SqliteStore, mid: &str, name: &str) -> i64 {
        let now = now_rfc3339();
        let mut conn = store.pool.acquire().await.expect("取连接失败");
        sqlx::query(
            "INSERT INTO streamers (mid, name, avatar_url, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(mid)
        .bind(name)
        .bind("")
        .bind(&now)
        .bind(&now)
        .execute(&mut *conn)
        .await
        .expect("插入测试主播失败");
        sqlx::query_scalar::<_, i64>("SELECT id FROM streamers WHERE mid = ?")
            .bind(mid)
            .fetch_one(&mut *conn)
            .await
            .expect("读取测试主播 id 失败")
    }

    /// 目录写入后普通用户可见；下架仍可见，归档隐藏（`include_hidden` 才看得到）。
    #[tokio::test]
    async fn catalog_status_controls_visibility() {
        let store = SqliteStore::in_memory().await.expect("内存库应初始化成功");
        let admin_id = insert_web_user(&store, "admin@example.com", ROLE_ADMIN).await;
        let streamer_id = insert_streamer(&store, "1001", "测试主播").await;
        let actor = WebActor::new(admin_id, ROLE_ADMIN);
        let key = test_audit_key();

        let view = store
            .upsert_catalog_entry(streamer_id, CATALOG_LISTED, 5, &actor, &key)
            .await
            .expect("上架应成功");
        assert_eq!(view.catalog_status, CATALOG_LISTED);
        assert_eq!(view.sort_order, 5);

        let listed = store.list_catalog(false).await.expect("目录应可读");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].streamer_id, streamer_id);
        assert_eq!(listed[0].mid, "1001");
        assert_eq!(listed[0].name, "测试主播");

        // 下架：普通用户仍然可见（只是不能新订阅）。
        store
            .set_catalog_status(streamer_id, CATALOG_UNLISTED, &actor, &key)
            .await
            .expect("下架应成功");
        let unlisted = store.list_catalog(false).await.expect("目录应可读");
        assert_eq!(unlisted.len(), 1);
        assert_eq!(unlisted[0].catalog_status, CATALOG_UNLISTED);

        // 归档：普通用户隐藏，管理端 include_hidden 仍可见。
        store
            .set_catalog_status(streamer_id, CATALOG_ARCHIVED, &actor, &key)
            .await
            .expect("归档应成功");
        assert!(store
            .list_catalog(false)
            .await
            .expect("目录应可读")
            .is_empty());
        assert_eq!(
            store
                .list_catalog(true)
                .await
                .expect("管理端目录应可读")
                .len(),
            1
        );

        // set_catalog_status 不覆盖已有 sort_order。
        let record = store
            .catalog_record(streamer_id)
            .await
            .expect("目录行应可读")
            .expect("目录行应存在");
        assert_eq!(record.sort_order, 5);
        assert_eq!(record.archived_by, Some(admin_id));
        assert!(record.archived_at.is_some());
    }

    /// 订阅前置校验：`draft` 不可订阅；`listed` 成功，重复调用幂等。
    #[tokio::test]
    async fn add_subscription_requires_listed_catalog() {
        let store = SqliteStore::in_memory().await.expect("内存库应初始化成功");
        let admin_id = insert_web_user(&store, "admin@example.com", ROLE_ADMIN).await;
        let user_id = insert_web_user(&store, "user@example.com", "user").await;
        let streamer_id = insert_streamer(&store, "2002", "草稿主播").await;
        let admin_actor = WebActor::new(admin_id, ROLE_ADMIN);
        let user_actor = WebActor::new(user_id, "user");
        let key = test_audit_key();

        store
            .upsert_catalog_entry(streamer_id, CATALOG_DRAFT, 0, &admin_actor, &key)
            .await
            .expect("写入草稿应成功");
        let err = store
            .add_user_subscription(user_id, streamer_id, &user_actor, &key, None)
            .await
            .expect_err("草稿状态下不应允许订阅");
        match err {
            AppError::External { code, .. } => assert_eq!(code, ERR_STREAMER_NOT_AVAILABLE),
            other => panic!("期望 STREAMER_NOT_AVAILABLE，实际 {other:?}"),
        }
        assert!(store
            .subscription_view(user_id, streamer_id)
            .await
            .expect("订阅视图应可读")
            .is_none());

        store
            .set_catalog_status(streamer_id, CATALOG_LISTED, &admin_actor, &key)
            .await
            .expect("上架应成功");
        let (view, changed) = store
            .add_user_subscription(user_id, streamer_id, &user_actor, &key, None)
            .await
            .expect("上架后订阅应成功");
        assert!(changed);
        assert_eq!(view.streamer_id, streamer_id);
        assert!(view.schedule_enabled);
        assert_eq!(view.catalog_status, CATALOG_LISTED);

        let (_, changed_again) = store
            .add_user_subscription(user_id, streamer_id, &user_actor, &key, None)
            .await
            .expect("重复订阅应幂等");
        assert!(!changed_again);
        assert_eq!(
            store
                .list_subscriptions(user_id)
                .await
                .expect("订阅列表应可读")
                .len(),
            1
        );
    }

    /// 授权后 `can_manage_streamer` 为 true，撤销后为 false，管理员恒为 true。
    #[tokio::test]
    async fn manager_grant_and_revoke_toggle_permission() {
        let store = SqliteStore::in_memory().await.expect("内存库应初始化成功");
        let admin_id = insert_web_user(&store, "admin@example.com", ROLE_ADMIN).await;
        let user_id = insert_web_user(&store, "manager@example.com", "user").await;
        let streamer_id = insert_streamer(&store, "3003", "被维护主播").await;
        let actor = WebActor::new(admin_id, ROLE_ADMIN);
        let key = test_audit_key();

        store
            .grant_streamer_manager(
                user_id,
                streamer_id,
                MANAGER_SOURCE_MANUAL,
                None,
                &actor,
                &key,
            )
            .await
            .expect("授权应成功");
        assert!(store
            .can_manage_streamer(user_id, streamer_id)
            .await
            .expect("权限查询应成功"));
        // 管理员不依赖授权表。
        assert!(store
            .can_manage_streamer(admin_id, streamer_id)
            .await
            .expect("权限查询应成功"));
        assert_eq!(
            store
                .managed_streamer_ids(user_id)
                .await
                .expect("维护列表应可读"),
            vec![streamer_id]
        );
        assert_eq!(
            store
                .list_managed_streamers(user_id, false)
                .await
                .expect("维护列表应可读")
                .len(),
            1
        );

        // 重复授权幂等：不新增有效授权。
        store
            .grant_streamer_manager(
                user_id,
                streamer_id,
                MANAGER_SOURCE_MANUAL,
                None,
                &actor,
                &key,
            )
            .await
            .expect("重复授权应成功");
        assert_eq!(
            store
                .list_streamer_managers(streamer_id)
                .await
                .expect("维护员列表应可读")
                .len(),
            1
        );

        assert!(store
            .revoke_streamer_manager(user_id, streamer_id, &actor, &key)
            .await
            .expect("撤销应成功"));
        assert!(!store
            .can_manage_streamer(user_id, streamer_id)
            .await
            .expect("权限查询应成功"));
        assert!(store
            .managed_streamer_ids(user_id)
            .await
            .expect("维护列表应可读")
            .is_empty());

        // 撤销后历史行保留，可查；再次撤销幂等返回 false。
        let history = store
            .list_managed_streamers(user_id, true)
            .await
            .expect("历史维护列表应可读");
        assert_eq!(history.len(), 1);
        assert!(!history[0].active);
        assert!(history[0].revoked_at.is_some());
        assert!(!store
            .revoke_streamer_manager(user_id, streamer_id, &actor, &key)
            .await
            .expect("重复撤销应成功"));
    }

    /// 变更流只返回本人可见的行。
    #[tokio::test]
    async fn web_changes_only_include_visible_rows() {
        let store = SqliteStore::in_memory().await.expect("内存库应初始化成功");
        let admin_id = insert_web_user(&store, "admin@example.com", ROLE_ADMIN).await;
        let user_a = insert_web_user(&store, "a@example.com", "user").await;
        let user_b = insert_web_user(&store, "b@example.com", "user").await;
        let streamer_a = insert_streamer(&store, "4004", "主播A").await;
        let streamer_b = insert_streamer(&store, "5005", "主播B").await;
        let admin_actor = WebActor::new(admin_id, ROLE_ADMIN);
        let actor_a = WebActor::new(user_a, "user");
        let actor_b = WebActor::new(user_b, "user");
        let key = test_audit_key();

        for streamer_id in [streamer_a, streamer_b] {
            store
                .upsert_catalog_entry(streamer_id, CATALOG_LISTED, 0, &admin_actor, &key)
                .await
                .expect("上架应成功");
        }
        // A 订阅主播A，B 订阅主播B：两人各自产生一条 user_id 专属的订阅变更。
        store
            .add_user_subscription(user_a, streamer_a, &actor_a, &key, None)
            .await
            .expect("A 订阅应成功");
        store
            .add_user_subscription(user_b, streamer_b, &actor_b, &key, None)
            .await
            .expect("B 订阅应成功");

        // 追加三条人工变更：广播、需订阅才可见、他人专属。
        let mut tx = web_tx::begin_immediate(&store.pool)
            .await
            .expect("开事务失败");
        let global_seq = web_tx::append_web_change(
            &mut tx,
            &NewChangeEntry::upsert(
                CHANGE_CATALOG,
                "streamer",
                streamer_a.to_string(),
                serde_json::json!({ "catalogStatus": CATALOG_LISTED }),
            )
            .for_streamer(streamer_a),
        )
        .await
        .expect("写入广播变更失败");
        let gated_seq = web_tx::append_web_change(
            &mut tx,
            &NewChangeEntry::upsert(
                CHANGE_CATALOG,
                "streamer",
                streamer_b.to_string(),
                serde_json::json!({ "catalogStatus": CATALOG_LISTED }),
            )
            .for_streamer(streamer_b)
            .requires_subscription(true),
        )
        .await
        .expect("写入订阅门槛变更失败");
        let private_seq = web_tx::append_web_change(
            &mut tx,
            &NewChangeEntry::upsert(
                CHANGE_SUBSCRIPTION,
                "subscription",
                grant_entity_id(user_b, streamer_b),
                serde_json::json!({ "note": "B 的专属变更" }),
            )
            .for_user(user_b)
            .for_streamer(streamer_b),
        )
        .await
        .expect("写入他人专属变更失败");
        tx.commit().await.expect("提交失败");

        let page_a = store
            .web_changes_after(user_a, 0, 100)
            .await
            .expect("A 的变更流应可读");
        let seqs_a: Vec<i64> = page_a.changes.iter().map(|entry| entry.seq).collect();
        assert!(seqs_a.contains(&global_seq), "广播变更对 A 可见");
        assert!(
            !seqs_a.contains(&gated_seq),
            "主播B 的订阅门槛变更对未订阅的 A 不可见"
        );
        assert!(!seqs_a.contains(&private_seq), "B 的专属变更对 A 不可见");

        let page_b = store
            .web_changes_after(user_b, 0, 100)
            .await
            .expect("B 的变更流应可读");
        let seqs_b: Vec<i64> = page_b.changes.iter().map(|entry| entry.seq).collect();
        assert!(seqs_b.contains(&global_seq), "广播变更对 B 可见");
        assert!(seqs_b.contains(&gated_seq), "B 订阅了主播B，应可见");
        assert!(seqs_b.contains(&private_seq), "B 的专属变更对 B 可见");

        // 分页：limit=1 时 has_more 为真，cursor 前进到最后一条 seq。
        let first = store
            .web_changes_after(user_b, 0, 1)
            .await
            .expect("分页读取应成功");
        assert_eq!(first.changes.len(), 1);
        assert!(first.has_more);
        assert_eq!(first.cursor, first.changes[0].seq);
        assert_eq!(
            first.latest_seq,
            store
                .latest_web_change_seq()
                .await
                .expect("最新 seq 应可读")
        );

        // 超过最新 seq 时返回空页且 cursor 原样返回。
        let tail = store
            .web_changes_after(user_a, first.latest_seq, 10)
            .await
            .expect("尾页读取应成功");
        assert!(tail.changes.is_empty());
        assert!(!tail.has_more);
        assert_eq!(tail.cursor, first.latest_seq);
    }

    /// 订阅偏好更新：`revision` 冲突报错；三个开关可写；取消订阅返回是否删除。
    #[tokio::test]
    async fn update_and_remove_subscription() {
        let store = SqliteStore::in_memory().await.expect("内存库应初始化成功");
        let admin_id = insert_web_user(&store, "admin@example.com", ROLE_ADMIN).await;
        let user_id = insert_web_user(&store, "user@example.com", "user").await;
        let streamer_id = insert_streamer(&store, "6006", "主播C").await;
        let admin_actor = WebActor::new(admin_id, ROLE_ADMIN);
        let user_actor = WebActor::new(user_id, "user");
        let key = test_audit_key();

        store
            .upsert_catalog_entry(streamer_id, CATALOG_LISTED, 0, &admin_actor, &key)
            .await
            .expect("上架应成功");
        let (view, _) = store
            .add_user_subscription(user_id, streamer_id, &user_actor, &key, None)
            .await
            .expect("订阅应成功");

        // revision 不一致必须报冲突。
        let conflict = store
            .update_user_subscription(
                user_id,
                streamer_id,
                &SubscriptionPatch {
                    revision: Some(view.revision + 1),
                    live_notify_enabled: Some(false),
                    ..SubscriptionPatch::default()
                },
                &user_actor,
                &key,
            )
            .await
            .expect_err("revision 过期应报冲突");
        match conflict {
            AppError::External { code, .. } => assert_eq!(code, ERR_REVISION_CONFLICT),
            other => panic!("期望 REVISION_CONFLICT，实际 {other:?}"),
        }

        let updated = store
            .update_user_subscription(
                user_id,
                streamer_id,
                &SubscriptionPatch {
                    revision: Some(view.revision),
                    live_notify_enabled: Some(false),
                    schedule_enabled: Some(false),
                    ..SubscriptionPatch::default()
                },
                &user_actor,
                &key,
            )
            .await
            .expect("偏好更新应成功");
        assert!(!updated.live_notify_enabled);
        assert!(!updated.schedule_enabled);
        assert!(updated.live_stats_enabled, "未提供的开关保持原值");

        assert!(store
            .remove_subscription(user_id, streamer_id, &user_actor, &key)
            .await
            .expect("取消订阅应成功"));
        assert!(!store
            .remove_subscription(user_id, streamer_id, &user_actor, &key)
            .await
            .expect("重复取消订阅应幂等"));

        let snapshot = store
            .permission_snapshot(user_id)
            .await
            .expect("权限快照应可读");
        assert!(snapshot.subscribed_streamer_ids.is_empty());
        assert!(snapshot.managed_streamer_ids.is_empty());
        assert!(snapshot.permission_version >= 1);
    }
}
