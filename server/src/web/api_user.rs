//! 用户端接口（`/api/web/v1/*` 里挂在登录用户身份下的部分）。
//!
//! 三条贯穿全文件的规则：
//!
//! 1. **共享与私有分层**：目录与日程是全站共享数据，只按「已订阅 + 有维护授权」过滤可见性；
//!    订阅偏好、主播申请、反馈、通知、会话这些才是用户私有数据。
//! 2. **写操作两道关**：先按 `mutationId` 查幂等回执（同指纹直接回放，异指纹 409），
//!    再按主播授权判定；无权与不存在统一 404，不泄漏资源是否存在（契约 §0.9）。
//! 3. **事务边界在 store 层**：本文件不开事务，只做参数校验、可见性过滤与响应整形
//!    （契约 §0.7：改业务表 + 审计/变更/通知 + 提权版本必须同事务，那些都在 store 内完成）。

use std::collections::BTreeSet;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::Extension;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, NaiveTime, Utc};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use oshical_core::store::SqliteStore;
use oshical_core::web::{
    is_valid_device_id, json_value, now_rfc3339, ApplicationFilter, FeedbackFilter, NewApplication,
    SubscriptionPatch, WebBootstrap, WebUserView, APPLICATION_NEED_INFO, APPLICATION_PENDING,
    ERR_DEVICE_NOT_FOUND, ERR_FEEDBACK_RATE_LIMITED, ERR_MUTATION_CONFLICT,
};
use oshical_core::{NewSchedule, Schedule, UpdateSchedule};

use crate::web::error::{page_params, web_ok, web_page, WebError, WebResult};
use crate::web::session::{hash_request, WebSessionContext};
use crate::AppState;

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

/// 幂等指纹里的路由：必须与前端实际请求路径一致，改名会让已发出的回执全部失配。
const ROUTE_SUBSCRIPTIONS: &str = "/api/web/v1/subscriptions";
const ROUTE_SCHEDULES: &str = "/api/web/v1/schedules";
const ROUTE_STREAMER_APPLICATIONS: &str = "/api/web/v1/streamer-applications";
const ROUTE_FEEDBACK: &str = "/api/web/v1/feedback";
const ROUTE_SYNC_MUTATIONS: &str = "/api/web/v1/sync/mutations";

/// 目录/日程默认窗口：本周一 00:00（+08:00）起 14 天。
const DEFAULT_WINDOW_DAYS: i64 = 14;
/// Bootstrap 的日程前瞻：8 周。
const BOOTSTRAP_SCHEDULE_DAYS: i64 = 56;
/// 中国标准时间相对 UTC 的偏移（无夏令时）。
const CST_OFFSET_SECS: i64 = 8 * 3600;
/// 反馈限流窗口与上限：24 小时 5 条。
const FEEDBACK_WINDOW_HOURS: i64 = 24;
const FEEDBACK_WINDOW_LIMIT: i64 = 5;
/// `mutationId` 上限，过长直接判参数错误（防回执表被脏键撑爆）。
const MUTATION_ID_MAX_LEN: usize = 128;
/// 单次同步变更条数上限。
const SYNC_MAX_MUTATIONS: usize = 100;
/// 我的动态条数。
const ACTIVITY_LIMIT: i64 = 50;
/// 变更流默认与最大批量。
const CHANGES_DEFAULT_LIMIT: i64 = 200;
const CHANGES_MAX_LIMIT: i64 = 500;

// ---------------------------------------------------------------------------
// 请求体与查询串
// ---------------------------------------------------------------------------

/// 通用分页查询串。
#[derive(Debug, Deserialize)]
pub struct PageQuery {
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    offset: Option<i64>,
}

/// 日程窗口查询串：`?from=&to=` 都是 RFC3339。
#[derive(Debug, Deserialize)]
pub struct ScheduleQuery {
    #[serde(default)]
    from: Option<String>,
    #[serde(default)]
    to: Option<String>,
}

/// 变更流查询串。
#[derive(Debug, Deserialize)]
pub struct ChangesQuery {
    #[serde(default)]
    cursor: i64,
    #[serde(default)]
    limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddSubscriptionBody {
    streamer_id: i64,
    #[serde(default)]
    mutation_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSubscriptionBody {
    #[serde(default)]
    schedule_enabled: Option<bool>,
    #[serde(default)]
    live_notify_enabled: Option<bool>,
    #[serde(default)]
    live_stats_enabled: Option<bool>,
    #[serde(default)]
    sort_order: Option<i64>,
    #[serde(default)]
    revision: Option<i64>,
    #[serde(default)]
    mutation_id: Option<String>,
}

/// `POST /schedules`：`NewSchedule` 同构 + `mutationId`。
///
/// 刻意手写字段而不是复用 `NewSchedule`：共享日程由用户手工创建时，
/// `sourceKind` 缺省为 `manual`、`confidence` 缺省为 1.0，避免前端必须背这两个字段。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateScheduleBody {
    streamer_id: i64,
    #[serde(default)]
    participants: Vec<String>,
    title: String,
    start_at: DateTime<Utc>,
    #[serde(default)]
    end_at: Option<DateTime<Utc>>,
    #[serde(default)]
    room_url: Option<String>,
    #[serde(default)]
    room_owner_mid: Option<String>,
    #[serde(default)]
    room_owner_name: Option<String>,
    #[serde(default = "default_source_kind")]
    source_kind: String,
    #[serde(default)]
    source_post_id: Option<String>,
    #[serde(default)]
    source_image_url: Option<String>,
    #[serde(default)]
    source_author_mid: Option<String>,
    #[serde(default)]
    source_fingerprint: Option<String>,
    #[serde(default)]
    source_identity: Option<String>,
    #[serde(default)]
    source_published_at: Option<DateTime<Utc>>,
    #[serde(default = "default_confidence")]
    confidence: f64,
    #[serde(default)]
    mutation_id: Option<String>,
}

fn default_source_kind() -> String {
    "manual".to_owned()
}

fn default_confidence() -> f64 {
    1.0
}

/// `PATCH /schedules/{id}`：`UpdateSchedule` 同构 + `mutationId`。
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateScheduleBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    start_at: Option<DateTime<Utc>>,
    #[serde(default)]
    end_at: Option<DateTime<Utc>>,
    #[serde(default)]
    room_url: Option<String>,
    #[serde(default)]
    mutation_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateApplicationBody {
    requested_mid: String,
    requested_name: String,
    #[serde(default)]
    requested_avatar_url: Option<String>,
    #[serde(default)]
    source_url: Option<String>,
    reason: String,
    #[serde(default)]
    mutation_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupplementApplicationBody {
    reason: String,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    mutation_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateFeedbackBody {
    category: String,
    subject: String,
    body: String,
    #[serde(default)]
    mutation_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyFeedbackBody {
    body: String,
    #[serde(default)]
    mutation_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncAckBody {
    #[serde(default)]
    device_id: Option<String>,
    seq: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncMutationsBody {
    #[serde(default)]
    device_id: Option<String>,
    #[serde(default)]
    mutations: Vec<SyncMutationInput>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncMutationInput {
    mutation_id: String,
    entity: String,
    operation: String,
    #[serde(default)]
    payload: Value,
    #[serde(default)]
    base_revision: Option<i64>,
}

/// 同步变更里「带 id 的日程删除/更新」载荷。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncScheduleTarget {
    id: i64,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    start_at: Option<DateTime<Utc>>,
    #[serde(default)]
    end_at: Option<DateTime<Utc>>,
    #[serde(default)]
    room_url: Option<String>,
}

// ---------------------------------------------------------------------------
// 幂等写
// ---------------------------------------------------------------------------

/// 一次写请求的幂等上下文。
pub struct Idempotency {
    mutation_id: Option<String>,
    device_id: String,
    request_hash: String,
}

impl Idempotency {
    /// 用「方法 + 路由 + 规范化后的请求体」算指纹；请求体做 `to_string()` 归一化，
    /// 让前端换行/空格不同但语义相同的重试仍命中同一条回执。
    fn build(
        ctx: &WebSessionContext,
        method: &str,
        route: &str,
        body: &Value,
        mutation_id: Option<String>,
    ) -> Self {
        let canonical = serde_json::to_string(body).unwrap_or_else(|_| String::from("null"));
        Self {
            mutation_id: mutation_id.filter(|value| !value.trim().is_empty()),
            device_id: ctx.device_id.clone().unwrap_or_default(),
            request_hash: hash_request(&[method, route, canonical.as_str()]),
        }
    }

    fn key(&self) -> Option<&str> {
        self.mutation_id.as_deref()
    }
}

/// 命中幂等回执：指纹一致直接回放上次结果；不一致说明客户端复用了 `mutationId`。
async fn replay(
    store: &SqliteStore,
    user_id: i64,
    idem: &Idempotency,
) -> Result<Option<Value>, WebError> {
    let Some(mutation_id) = idem.key() else {
        return Ok(None);
    };
    let Some(receipt) = store.mutation_receipt(user_id, mutation_id).await? else {
        return Ok(None);
    };
    if receipt.request_hash != idem.request_hash {
        return Err(WebError::conflict(
            ERR_MUTATION_CONFLICT,
            "该 mutationId 已用于不同的请求内容，请换新的 mutationId",
        ));
    }
    Ok(Some(json_value(Some(receipt.result_json.as_str()))))
}

/// 业务写成功后落幂等回执。
///
/// 回执写入失败只告警：业务写已提交，这里返回错误会把「成功」说成「失败」，
/// 客户端重试反而更危险。
async fn remember(
    store: &SqliteStore,
    user_id: i64,
    idem: &Idempotency,
    entity_type: &str,
    operation: &str,
    result: &Value,
) {
    let Some(mutation_id) = idem.key() else {
        return;
    };
    let result_json = serde_json::to_string(result).unwrap_or_else(|_| String::from("null"));
    if let Err(error) = store
        .save_mutation_receipt(
            user_id,
            &idem.device_id,
            mutation_id,
            entity_type,
            operation,
            &idem.request_hash,
            &result_json,
        )
        .await
    {
        tracing::warn!(%error, user_id, mutation_id, "幂等回执写入失败");
    }
}

// ---------------------------------------------------------------------------
// 参数解析与校验
// ---------------------------------------------------------------------------

/// 允许空请求体：空体解析成 `Value::Null`，让 DELETE / read-all 之类不带体的写操作照常走幂等。
fn body_json(body: &Bytes) -> Result<Value, WebError> {
    if body.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice::<Value>(body).map_err(|_| WebError::validation("请求体不是合法 JSON"))
}

/// 必须带体的写操作。
fn body_object(body: &Bytes) -> Result<Value, WebError> {
    let value = body_json(body)?;
    if value.is_null() {
        return Err(WebError::validation("请求体不能为空"));
    }
    Ok(value)
}

fn parse_payload<T: DeserializeOwned>(value: &Value, label: &str) -> Result<T, WebError> {
    serde_json::from_value(value.clone())
        .map_err(|error| WebError::validation(format!("{label}格式不正确：{error}")))
}

/// 从请求体里取可选的 `mutationId`（长度上限保护回执表）。
fn mutation_id_of(value: &Value) -> Result<Option<String>, WebError> {
    let Some(raw) = value.get("mutationId").and_then(Value::as_str) else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MUTATION_ID_MAX_LEN {
        return Err(WebError::validation("mutationId 过长"));
    }
    Ok(Some(trimmed.to_owned()))
}

/// 取设备标识：优先请求体，其次会话中间件记下的 `X-Device-Id`。
fn resolve_device(ctx: &WebSessionContext, body_device: Option<&str>) -> Result<String, WebError> {
    let candidate = body_device
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| ctx.device_id.clone());
    match candidate {
        Some(device) if is_valid_device_id(&device) => Ok(device),
        _ => Err(WebError::bad_request(
            ERR_DEVICE_NOT_FOUND,
            "缺少或非法的设备标识",
        )),
    }
}

fn require_text(raw: &str, field: &str, max_len: usize) -> Result<String, WebError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(WebError::validation(format!("{field}不能为空")));
    }
    if trimmed.chars().count() > max_len {
        return Err(WebError::validation(format!("{field}过长")));
    }
    Ok(trimmed.to_owned())
}

fn optional_text(
    raw: Option<String>,
    field: &str,
    max_len: usize,
) -> Result<Option<String>, WebError> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > max_len {
        return Err(WebError::validation(format!("{field}过长")));
    }
    Ok(Some(trimmed.to_owned()))
}

fn require_http_url(raw: &str, field: &str) -> Result<String, WebError> {
    if !(raw.starts_with("http://") || raw.starts_with("https://")) {
        return Err(WebError::validation(format!("{field}必须是 http(s) 链接")));
    }
    Ok(raw.to_owned())
}

/// 时间解析：仅接受 RFC3339，避免前端传本地时区裸串导致解释歧义。
fn parse_time(raw: &str, field: &str) -> Result<DateTime<Utc>, WebError> {
    DateTime::parse_from_rfc3339(raw)
        .map(|value| value.with_timezone(&Utc))
        .map_err(|_| WebError::validation(format!("{field} 必须是 RFC3339 时间")))
}

/// 默认窗口起点：按 +08:00 的「本周一 00:00」换算成 UTC。
///
/// 中国标准时间没有夏令时，直接做固定偏移算术，不需要 tzdata。
fn default_window_start() -> DateTime<Utc> {
    let now = Utc::now();
    let local = now.naive_utc() + ChronoDuration::seconds(CST_OFFSET_SECS);
    let days_from_monday = i64::from(local.weekday().num_days_from_monday());
    let monday_local = (local - ChronoDuration::days(days_from_monday)).date();
    let monday_utc =
        monday_local.and_time(NaiveTime::MIN) - ChronoDuration::seconds(CST_OFFSET_SECS);
    DateTime::<Utc>::from_naive_utc_and_offset(monday_utc, Utc)
}

/// 解析日程窗口；缺省为「本周一 00:00 起 14 天」。
fn schedule_window(
    from: Option<&str>,
    to: Option<&str>,
) -> Result<(DateTime<Utc>, DateTime<Utc>), WebError> {
    let start = match from {
        Some(raw) => parse_time(raw, "from")?,
        None => default_window_start(),
    };
    let end = match to {
        Some(raw) => parse_time(raw, "to")?,
        None => start + ChronoDuration::days(DEFAULT_WINDOW_DAYS),
    };
    if end <= start {
        return Err(WebError::validation("to 必须晚于 from"));
    }
    Ok((start, end))
}

// ---------------------------------------------------------------------------
// 可见性与授权
// ---------------------------------------------------------------------------

/// 当前用户能看日程/规则的主播集合：已订阅 ∪ 有维护授权。
async fn visible_streamer_ids(
    store: &SqliteStore,
    ctx: &WebSessionContext,
) -> Result<BTreeSet<i64>, WebError> {
    let mut ids = BTreeSet::new();
    ids.extend(store.subscribed_streamer_ids(ctx.user.id).await?);
    ids.extend(store.managed_streamer_ids(ctx.user.id).await?);
    Ok(ids)
}

/// 写共享日程必须对目标主播有维护授权；无权与不存在统一 404。
async fn require_manage_streamer(
    store: &SqliteStore,
    ctx: &WebSessionContext,
    streamer_id: i64,
) -> Result<(), WebError> {
    if ctx.is_admin() {
        return Ok(());
    }
    if store.can_manage_streamer(ctx.user.id, streamer_id).await? {
        return Ok(());
    }
    Err(WebError::not_found("主播不存在"))
}

/// 按日程 id 反查主播后校验维护授权；日程不存在同样是 404。
async fn require_manage_schedule(
    store: &SqliteStore,
    ctx: &WebSessionContext,
    schedule_id: i64,
) -> Result<(), WebError> {
    let streamer_id = store
        .schedule_streamer_id(schedule_id)
        .await?
        .ok_or_else(|| WebError::not_found("日程不存在"))?;
    require_manage_streamer(store, ctx, streamer_id).await
}

// ---------------------------------------------------------------------------
// 目录与订阅
// ---------------------------------------------------------------------------

/// `GET /catalog`：全站共享目录，普通用户只看 `listed`。
pub async fn list_catalog(State(state): State<AppState>) -> WebResult {
    let catalog = state.service.store().list_catalog(false).await?;
    web_ok(catalog)
}

/// `GET /subscriptions`：本人订阅（含主播展示字段）。
pub async fn list_subscriptions(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
) -> WebResult {
    let subscriptions = state
        .service
        .store()
        .list_subscriptions(ctx.user.id)
        .await?;
    web_ok(subscriptions)
}

/// `POST /subscriptions`：订阅主播；`mutationId` 用于幂等重试。
pub async fn add_subscription(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    body: Bytes,
) -> WebResult {
    let store = state.service.store();
    let value = body_object(&body)?;
    let input: AddSubscriptionBody = parse_payload(&value, "订阅请求")?;
    let idem = Idempotency::build(
        &ctx,
        "POST",
        ROUTE_SUBSCRIPTIONS,
        &value,
        input.mutation_id.clone(),
    );
    if let Some(replayed) = replay(store, ctx.user.id, &idem).await? {
        return web_ok(replayed);
    }
    // 回执由本文件统一写（与 store 的 `mutation` 参数二选一，避免双重写入撞唯一键）。
    let (view, _created) = store
        .add_user_subscription(
            ctx.user.id,
            input.streamer_id,
            &ctx.actor(),
            state.web.audit.as_ref(),
            None,
        )
        .await?;
    let result =
        serde_json::to_value(&view).map_err(|_| WebError::internal("订阅结果序列化失败"))?;
    remember(store, ctx.user.id, &idem, "subscription", "create", &result).await;
    web_ok(result)
}

/// `PATCH /subscriptions/{streamer_id}`：只改订阅偏好。
pub async fn update_subscription(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(streamer_id): Path<i64>,
    body: Bytes,
) -> WebResult {
    let store = state.service.store();
    let value = body_object(&body)?;
    let input: UpdateSubscriptionBody = parse_payload(&value, "订阅偏好")?;
    let idem = Idempotency::build(
        &ctx,
        "PATCH",
        ROUTE_SUBSCRIPTIONS,
        &value,
        input.mutation_id.clone(),
    );
    if let Some(replayed) = replay(store, ctx.user.id, &idem).await? {
        return web_ok(replayed);
    }
    let patch = SubscriptionPatch {
        schedule_enabled: input.schedule_enabled,
        live_notify_enabled: input.live_notify_enabled,
        live_stats_enabled: input.live_stats_enabled,
        sort_order: input.sort_order,
        revision: input.revision,
    };
    let view = store
        .update_user_subscription(
            ctx.user.id,
            streamer_id,
            &patch,
            &ctx.actor(),
            state.web.audit.as_ref(),
        )
        .await?;
    let result =
        serde_json::to_value(&view).map_err(|_| WebError::internal("订阅结果序列化失败"))?;
    remember(store, ctx.user.id, &idem, "subscription", "update", &result).await;
    web_ok(result)
}

/// `DELETE /subscriptions/{streamer_id}`：退订；重复退订返回 `removed: false`（不报错）。
pub async fn remove_subscription(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(streamer_id): Path<i64>,
    body: Bytes,
) -> WebResult {
    let store = state.service.store();
    let value = body_json(&body)?;
    let mutation_id = mutation_id_of(&value)?;
    let idem = Idempotency::build(&ctx, "DELETE", ROUTE_SUBSCRIPTIONS, &value, mutation_id);
    if let Some(replayed) = replay(store, ctx.user.id, &idem).await? {
        return web_ok(replayed);
    }
    let removed = store
        .remove_subscription(
            ctx.user.id,
            streamer_id,
            &ctx.actor(),
            state.web.audit.as_ref(),
        )
        .await?;
    let result = json!({ "removed": removed });
    remember(store, ctx.user.id, &idem, "subscription", "delete", &result).await;
    web_ok(result)
}

// ---------------------------------------------------------------------------
// 共享日程
// ---------------------------------------------------------------------------

/// `GET /schedules?from&to`：只返回可见主播的日程。
pub async fn list_schedules(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Query(query): Query<ScheduleQuery>,
) -> WebResult {
    let (from, to) = schedule_window(query.from.as_deref(), query.to.as_deref())?;
    let mut schedules = state.service.list_schedules(from, to).await?;
    if !ctx.is_admin() {
        let visible = visible_streamer_ids(state.service.store(), &ctx).await?;
        schedules.retain(|schedule| visible.contains(&schedule.streamer_id));
    }
    web_ok(schedules)
}

/// `POST /schedules`：需要对该主播的维护授权（管理员放行）。
pub async fn create_schedule(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    body: Bytes,
) -> WebResult {
    let store = state.service.store();
    let value = body_object(&body)?;
    let input: CreateScheduleBody = parse_payload(&value, "日程")?;
    let idem = Idempotency::build(
        &ctx,
        "POST",
        ROUTE_SCHEDULES,
        &value,
        input.mutation_id.clone(),
    );
    if let Some(replayed) = replay(store, ctx.user.id, &idem).await? {
        return web_ok(replayed);
    }

    let title = require_text(&input.title, "标题", 200)?;
    let source_kind = require_text(&input.source_kind, "来源类型", 32)?;
    let mut participants = Vec::with_capacity(input.participants.len());
    for raw in &input.participants {
        let name = raw.trim();
        if name.is_empty() {
            continue;
        }
        if name.chars().count() > 64 {
            return Err(WebError::validation("参与人名称过长"));
        }
        participants.push(name.to_owned());
    }
    if participants.len() > 32 {
        return Err(WebError::validation("参与人过多"));
    }
    if let Some(end_at) = input.end_at {
        if end_at <= input.start_at {
            return Err(WebError::validation("结束时间必须晚于开始时间"));
        }
    }

    require_manage_streamer(store, &ctx, input.streamer_id).await?;

    let new_schedule = NewSchedule {
        streamer_id: input.streamer_id,
        participants,
        title,
        start_at: input.start_at,
        end_at: input.end_at,
        room_url: optional_text(input.room_url, "房间链接", 512)?,
        room_owner_mid: optional_text(input.room_owner_mid, "房主 mid", 64)?,
        room_owner_name: optional_text(input.room_owner_name, "房主昵称", 64)?,
        source_kind,
        source_post_id: optional_text(input.source_post_id, "来源动态 id", 128)?,
        source_image_url: optional_text(input.source_image_url, "来源图片", 512)?,
        source_author_mid: optional_text(input.source_author_mid, "来源作者 mid", 64)?,
        source_fingerprint: optional_text(input.source_fingerprint, "来源指纹", 128)?,
        source_identity: optional_text(input.source_identity, "来源标识", 128)?,
        source_published_at: input.source_published_at,
        confidence: input.confidence.clamp(0.0, 1.0),
    };
    // 走 store 的网页端包装：业务写 + 变更日志 + 审计（schedule.create）同一写入路径。
    let actor = ctx.actor();
    let schedule: Schedule = store
        .create_web_schedule(&new_schedule, &actor, &state.web.audit)
        .await?;
    let result =
        serde_json::to_value(&schedule).map_err(|_| WebError::internal("日程序列化失败"))?;
    remember(store, ctx.user.id, &idem, "schedule", "create", &result).await;
    web_ok(result)
}

/// `PATCH /schedules/{schedule_id}`：先反查主播再判维护授权。
pub async fn update_schedule(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(schedule_id): Path<i64>,
    body: Bytes,
) -> WebResult {
    let store = state.service.store();
    let value = body_object(&body)?;
    let input: UpdateScheduleBody = parse_payload(&value, "日程")?;
    let idem = Idempotency::build(
        &ctx,
        "PATCH",
        ROUTE_SCHEDULES,
        &value,
        input.mutation_id.clone(),
    );
    if let Some(replayed) = replay(store, ctx.user.id, &idem).await? {
        return web_ok(replayed);
    }
    require_manage_schedule(store, &ctx, schedule_id).await?;

    let update = UpdateSchedule {
        title: match input.title {
            Some(raw) => Some(require_text(&raw, "标题", 200)?),
            None => None,
        },
        start_at: input.start_at,
        end_at: input.end_at,
        room_url: optional_text(input.room_url, "房间链接", 512)?,
    };
    let actor = ctx.actor();
    let schedule: Schedule = store
        .update_web_schedule(schedule_id, &update, &actor, &state.web.audit)
        .await?;
    let result =
        serde_json::to_value(&schedule).map_err(|_| WebError::internal("日程序列化失败"))?;
    remember(store, ctx.user.id, &idem, "schedule", "update", &result).await;
    web_ok(result)
}

/// `DELETE /schedules/{schedule_id}`：同样先反查主播。
pub async fn delete_schedule(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(schedule_id): Path<i64>,
    body: Bytes,
) -> WebResult {
    let store = state.service.store();
    let value = body_json(&body)?;
    let mutation_id = mutation_id_of(&value)?;
    let idem = Idempotency::build(&ctx, "DELETE", ROUTE_SCHEDULES, &value, mutation_id);
    if let Some(replayed) = replay(store, ctx.user.id, &idem).await? {
        return web_ok(replayed);
    }
    require_manage_schedule(store, &ctx, schedule_id).await?;
    let actor = ctx.actor();
    store
        .delete_web_schedule(schedule_id, &actor, &state.web.audit)
        .await?;
    let result = json!({ "deleted": true });
    remember(store, ctx.user.id, &idem, "schedule", "delete", &result).await;
    web_ok(result)
}

// ---------------------------------------------------------------------------
// 主播申请
// ---------------------------------------------------------------------------

/// `GET /streamer-applications`：只能看自己的申请。
pub async fn list_applications(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Query(query): Query<PageQuery>,
) -> WebResult {
    let (limit, offset) = page_params(query.limit, query.offset);
    let filter = ApplicationFilter {
        applicant_user_id: Some(ctx.user.id),
        ..ApplicationFilter::default()
    };
    let (items, _total) = state
        .service
        .store()
        .list_applications(&filter, limit, offset)
        .await?;
    web_ok(items)
}

/// `POST /streamer-applications`：提交新申请。
pub async fn create_application(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    body: Bytes,
) -> WebResult {
    let store = state.service.store();
    let value = body_object(&body)?;
    let input: CreateApplicationBody = parse_payload(&value, "申请")?;
    let idem = Idempotency::build(
        &ctx,
        "POST",
        ROUTE_STREAMER_APPLICATIONS,
        &value,
        input.mutation_id.clone(),
    );
    if let Some(replayed) = replay(store, ctx.user.id, &idem).await? {
        return web_ok(replayed);
    }

    let requested_mid = require_text(&input.requested_mid, "主播 mid", 32)?;
    if !requested_mid.chars().all(|ch| ch.is_ascii_digit()) {
        return Err(WebError::validation("主播 mid 必须是纯数字"));
    }
    let requested_name = require_text(&input.requested_name, "主播昵称", 64)?;
    let reason = require_text(&input.reason, "申请理由", 2000)?;
    let requested_avatar_url = match optional_text(input.requested_avatar_url, "头像链接", 512)?
    {
        Some(url) => Some(require_http_url(&url, "头像链接")?),
        None => None,
    };
    let source_url = match optional_text(input.source_url, "参考链接", 512)? {
        Some(url) => Some(require_http_url(&url, "参考链接")?),
        None => None,
    };
    let now = now_rfc3339();
    let new_application = NewApplication {
        applicant_user_id: ctx.user.id,
        requested_mid,
        requested_name,
        requested_avatar_url,
        source_url,
        reason,
        created_at: now.clone(),
        updated_at: now,
    };
    let application = store
        .create_application(&new_application, &ctx.actor(), state.web.audit.as_ref())
        .await?;
    let result =
        serde_json::to_value(&application).map_err(|_| WebError::internal("申请序列化失败"))?;
    remember(store, ctx.user.id, &idem, "application", "create", &result).await;
    web_ok(result)
}

/// `GET /streamer-applications/{application_id}`：别人的申请一律 404。
pub async fn get_application(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(application_id): Path<i64>,
) -> WebResult {
    let view = state
        .service
        .store()
        .application_view(application_id)
        .await?;
    match view {
        Some(view) if view.applicant_user_id == ctx.user.id => web_ok(view),
        _ => Err(WebError::not_found("申请不存在")),
    }
}

/// `POST /streamer-applications/{id}/supplement`：补材料（仅 `need_info` 状态可补）。
pub async fn supplement_application(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(application_id): Path<i64>,
    body: Bytes,
) -> WebResult {
    let store = state.service.store();
    let value = body_object(&body)?;
    let input: SupplementApplicationBody = parse_payload(&value, "补充材料")?;
    let idem = Idempotency::build(
        &ctx,
        "POST",
        ROUTE_STREAMER_APPLICATIONS,
        &value,
        input.mutation_id.clone(),
    );
    if let Some(replayed) = replay(store, ctx.user.id, &idem).await? {
        return web_ok(replayed);
    }
    ensure_own_application(store, ctx.user.id, application_id).await?;

    let reason = require_text(&input.reason, "补充理由", 2000)?;
    let source_url = match optional_text(input.source_url, "参考链接", 512)? {
        Some(url) => Some(require_http_url(&url, "参考链接")?),
        None => None,
    };
    let application = store
        .supplement_application(
            application_id,
            ctx.user.id,
            &reason,
            source_url.as_deref(),
            &ctx.actor(),
            state.web.audit.as_ref(),
        )
        .await?;
    let result =
        serde_json::to_value(&application).map_err(|_| WebError::internal("申请序列化失败"))?;
    remember(store, ctx.user.id, &idem, "application", "update", &result).await;
    web_ok(result)
}

/// `POST /streamer-applications/{id}/cancel`：撤回自己的待审申请。
pub async fn cancel_application(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(application_id): Path<i64>,
    body: Bytes,
) -> WebResult {
    let store = state.service.store();
    let value = body_json(&body)?;
    let mutation_id = mutation_id_of(&value)?;
    let idem = Idempotency::build(
        &ctx,
        "POST",
        ROUTE_STREAMER_APPLICATIONS,
        &value,
        mutation_id,
    );
    if let Some(replayed) = replay(store, ctx.user.id, &idem).await? {
        return web_ok(replayed);
    }
    ensure_own_application(store, ctx.user.id, application_id).await?;

    let application = store
        .cancel_application(
            application_id,
            ctx.user.id,
            &ctx.actor(),
            state.web.audit.as_ref(),
        )
        .await?;
    let result =
        serde_json::to_value(&application).map_err(|_| WebError::internal("申请序列化失败"))?;
    remember(store, ctx.user.id, &idem, "application", "update", &result).await;
    web_ok(result)
}

/// 申请归属校验：不属于本人或不存在都返回 404。
async fn ensure_own_application(
    store: &SqliteStore,
    user_id: i64,
    application_id: i64,
) -> Result<(), WebError> {
    match store.application_view(application_id).await? {
        Some(view) if view.applicant_user_id == user_id => Ok(()),
        _ => Err(WebError::not_found("申请不存在")),
    }
}

// ---------------------------------------------------------------------------
// 公告
// ---------------------------------------------------------------------------

/// `GET /announcements`：只读已发布公告，带上本人 `readAt`。
pub async fn list_announcements(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Query(query): Query<PageQuery>,
) -> WebResult {
    let (limit, offset) = page_params(query.limit, query.offset);
    let (items, total) = state
        .service
        .store()
        .list_announcements(Some(ctx.user.id), false, limit, offset)
        .await?;
    web_page(items, total, limit, offset)
}

/// `POST /announcements/{announcement_id}/read`：标记单条已读（幂等）。
pub async fn read_announcement(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(announcement_id): Path<i64>,
) -> WebResult {
    state
        .service
        .store()
        .mark_announcement_read(ctx.user.id, announcement_id)
        .await?;
    web_ok(json!({ "read": true }))
}

/// `POST /announcements/read-all`：全部标记已读，返回本次写入条数。
pub async fn read_all_announcements(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
) -> WebResult {
    let count = state
        .service
        .store()
        .mark_all_announcements_read(ctx.user.id)
        .await?;
    web_ok(json!({ "read": count }))
}

// ---------------------------------------------------------------------------
// 通知
// ---------------------------------------------------------------------------

/// `GET /me/notifications`：本人通知分页。
pub async fn list_notifications(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Query(query): Query<PageQuery>,
) -> WebResult {
    let (limit, offset) = page_params(query.limit, query.offset);
    let (items, total) = state
        .service
        .store()
        .list_notifications(ctx.user.id, limit, offset)
        .await?;
    web_page(items, total, limit, offset)
}

/// `POST /me/notifications/{notification_id}/read`：标记单条已读。
///
/// 不因为「本来就已读」返回 404：客户端批量重放已读请求时不应该报错。
pub async fn read_notification(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(notification_id): Path<i64>,
) -> WebResult {
    state
        .service
        .store()
        .mark_notification_read(ctx.user.id, notification_id)
        .await?;
    web_ok(json!({ "read": true }))
}

/// `POST /me/notifications/read-all`：全部已读。
pub async fn read_all_notifications(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
) -> WebResult {
    let count = state
        .service
        .store()
        .mark_all_notifications_read(ctx.user.id)
        .await?;
    web_ok(json!({ "read": count }))
}

// ---------------------------------------------------------------------------
// 反馈
// ---------------------------------------------------------------------------

/// `GET /feedback`：只看自己的工单。
pub async fn list_feedback(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Query(query): Query<PageQuery>,
) -> WebResult {
    let (limit, offset) = page_params(query.limit, query.offset);
    let filter = FeedbackFilter {
        status: None,
        user_id: Some(ctx.user.id),
    };
    let (items, total) = state
        .service
        .store()
        .list_feedback_tickets(&filter, limit, offset)
        .await?;
    web_page(items, total, limit, offset)
}

/// `POST /feedback`：建工单，24 小时窗口内最多 5 条。
pub async fn create_feedback(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    body: Bytes,
) -> WebResult {
    let store = state.service.store();
    let value = body_object(&body)?;
    let input: CreateFeedbackBody = parse_payload(&value, "反馈")?;
    let idem = Idempotency::build(
        &ctx,
        "POST",
        ROUTE_FEEDBACK,
        &value,
        input.mutation_id.clone(),
    );
    if let Some(replayed) = replay(store, ctx.user.id, &idem).await? {
        return web_ok(replayed);
    }

    // 限流在 store 之外：先数 24 小时内的条数，超限直接 429（契约 §4.4 反馈限流）。
    let since = (Utc::now() - ChronoDuration::hours(FEEDBACK_WINDOW_HOURS)).to_rfc3339();
    let recent = store.count_feedback_since(ctx.user.id, &since).await?;
    if recent >= FEEDBACK_WINDOW_LIMIT {
        return Err(WebError::too_many(
            ERR_FEEDBACK_RATE_LIMITED,
            "24 小时内提交的反馈过多，请稍后再试",
        ));
    }

    let category = require_text(&input.category, "分类", 32)?;
    let subject = require_text(&input.subject, "标题", 120)?;
    let text = require_text(&input.body, "内容", 4000)?;
    let ticket = store
        .create_feedback_ticket(
            ctx.user.id,
            &category,
            &subject,
            &text,
            &ctx.actor(),
            state.web.audit.as_ref(),
        )
        .await?;
    let result = serde_json::to_value(&ticket).map_err(|_| WebError::internal("工单序列化失败"))?;
    remember(store, ctx.user.id, &idem, "feedback", "create", &result).await;
    web_ok(result)
}

/// `GET /feedback/{ticket_id}`：非本人工单 404。
pub async fn get_feedback(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(ticket_id): Path<i64>,
) -> WebResult {
    match state
        .service
        .store()
        .feedback_ticket_view(ticket_id)
        .await?
    {
        Some(ticket) if ticket.user_id == ctx.user.id => web_ok(ticket),
        _ => Err(WebError::not_found("工单不存在")),
    }
}

/// `POST /feedback/{ticket_id}/replies`：本人追加一条回复。
pub async fn reply_feedback(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(ticket_id): Path<i64>,
    body: Bytes,
) -> WebResult {
    let store = state.service.store();
    let value = body_object(&body)?;
    let input: ReplyFeedbackBody = parse_payload(&value, "回复")?;
    let idem = Idempotency::build(
        &ctx,
        "POST",
        ROUTE_FEEDBACK,
        &value,
        input.mutation_id.clone(),
    );
    if let Some(replayed) = replay(store, ctx.user.id, &idem).await? {
        return web_ok(replayed);
    }
    match store.feedback_ticket_view(ticket_id).await? {
        Some(ticket) if ticket.user_id == ctx.user.id => {}
        _ => return Err(WebError::not_found("工单不存在")),
    }

    let text = require_text(&input.body, "回复内容", 4000)?;
    let reply = store
        .add_feedback_reply(
            ticket_id,
            ctx.user.id,
            &text,
            false,
            &ctx.actor(),
            state.web.audit.as_ref(),
        )
        .await?;
    let result = serde_json::to_value(&reply).map_err(|_| WebError::internal("回复序列化失败"))?;
    remember(store, ctx.user.id, &idem, "feedback", "update", &result).await;
    web_ok(result)
}

// ---------------------------------------------------------------------------
// 个人页
// ---------------------------------------------------------------------------

/// `GET /me/activity`：通知 + 审计 + 申请合并后的时间线。
pub async fn list_activity(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
) -> WebResult {
    let items = state
        .service
        .store()
        .user_activity(ctx.user.id, ACTIVITY_LIMIT)
        .await?;
    web_ok(items)
}

/// `GET /me/managed-streamers`：我拿到维护授权的主播（不含已撤销）。
pub async fn list_managed_streamers(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
) -> WebResult {
    let items = state
        .service
        .store()
        .list_managed_streamers(ctx.user.id, false)
        .await?;
    web_ok(items)
}

// ---------------------------------------------------------------------------
// 同步
// ---------------------------------------------------------------------------

/// `GET /sync/bootstrap`：一次拿齐首屏所需数据（契约 §4.4）。
pub async fn sync_bootstrap(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
) -> WebResult {
    let store = state.service.store();
    let user_id = ctx.user.id;

    let catalog = store.list_catalog(false).await?;
    let subscriptions = store.list_subscriptions(user_id).await?;
    let managed_streamers = store.list_managed_streamers(user_id, false).await?;

    // 未来 8 周的共享日程，按可见主播过滤。
    let window_start = Utc::now();
    let window_end = window_start + ChronoDuration::days(BOOTSTRAP_SCHEDULE_DAYS);
    let mut schedules = state
        .service
        .list_schedules(window_start, window_end)
        .await?;
    let mut weekly_rules = state.service.list_weekly_rules(None).await?;
    if !ctx.is_admin() {
        let visible = visible_streamer_ids(store, &ctx).await?;
        schedules.retain(|schedule| visible.contains(&schedule.streamer_id));
        weekly_rules.retain(|rule| visible.contains(&rule.streamer_id));
    }

    let (announcements, _) = store
        .list_announcements(Some(user_id), false, 20, 0)
        .await?;
    let (notifications, _) = store.list_notifications(user_id, 50, 0).await?;
    let unread_announcement_count = store.unread_announcement_count(user_id).await?;
    let unread_notification_count = store.unread_notification_count(user_id).await?;
    let latest_seq = store.latest_web_change_seq().await?;
    let permission_version = store.web_permission_version().await?;

    // `WebUserView::from_record` 的计数字段默认 0，这里用已经取到的列表补齐，
    // 省掉 store 侧的子查询统计。
    let mut user = WebUserView::from_record(&ctx.user);
    user.subscription_count = subscriptions.len() as i64;
    user.managed_streamer_count = managed_streamers.len() as i64;
    let me_filter = ApplicationFilter {
        applicant_user_id: Some(user_id),
        ..ApplicationFilter::default()
    };
    let (my_applications, _) = store.list_applications(&me_filter, 100, 0).await?;
    user.open_application_count = my_applications
        .iter()
        .filter(|view| view.status == APPLICATION_PENDING || view.status == APPLICATION_NEED_INFO)
        .count() as i64;

    let bootstrap = WebBootstrap {
        cursor: latest_seq,
        latest_seq,
        permission_version,
        user,
        catalog,
        subscriptions,
        managed_streamers,
        schedules,
        weekly_rules,
        announcements,
        notifications,
        unread_announcement_count,
        unread_notification_count,
        server_time: now_rfc3339(),
    };
    web_ok(bootstrap)
}

/// `GET /sync/changes?cursor&limit`：增量变更流。
pub async fn sync_changes(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Query(query): Query<ChangesQuery>,
) -> WebResult {
    let limit = query
        .limit
        .unwrap_or(CHANGES_DEFAULT_LIMIT)
        .clamp(1, CHANGES_MAX_LIMIT);
    let page = state
        .service
        .store()
        .web_changes_after(ctx.user.id, query.cursor.max(0), limit)
        .await?;
    web_ok(page)
}

/// `POST /sync/mutations`：批量写，逐条处理、单条失败不影响其它条。
pub async fn sync_mutations(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    body: Bytes,
) -> WebResult {
    let value = body_object(&body)?;
    let input: SyncMutationsBody = parse_payload(&value, "变更批次")?;
    if input.mutations.len() > SYNC_MAX_MUTATIONS {
        return Err(WebError::validation("单批变更过多"));
    }
    // 设备是回执与 ACK 的定位键，缺了整批拒绝（契约 §4.4 请求体必带 deviceId）。
    let device = resolve_device(&ctx, input.device_id.as_deref())?;

    let mut results = Vec::with_capacity(input.mutations.len());
    for mutation in &input.mutations {
        results.push(apply_sync_mutation(&state, &ctx, &device, mutation).await);
    }
    web_ok(Value::Array(results))
}

/// 单条同步变更：回执查重 → 执行 → 落回执 → 组装成 `{mutationId, status, ...}`。
async fn apply_sync_mutation(
    state: &AppState,
    ctx: &WebSessionContext,
    device: &str,
    mutation: &SyncMutationInput,
) -> Value {
    let mutation_id = mutation.mutation_id.trim();
    if mutation_id.is_empty() || mutation_id.len() > MUTATION_ID_MAX_LEN {
        return json!({
            "mutationId": mutation.mutation_id,
            "status": "failed",
            "error": { "code": "INVALID_MUTATION_ID", "message": "mutationId 为空或过长" }
        });
    }
    let store = state.service.store();
    let user_id = ctx.user.id;
    let canonical_payload =
        serde_json::to_string(&mutation.payload).unwrap_or_else(|_| String::from("null"));
    let request_hash = hash_request(&[
        "POST",
        ROUTE_SYNC_MUTATIONS,
        mutation.entity.trim(),
        mutation.operation.trim(),
        canonical_payload.as_str(),
    ]);

    match store.mutation_receipt(user_id, mutation_id).await {
        Ok(Some(receipt)) => {
            if receipt.request_hash != request_hash {
                return failed_mutation(
                    mutation_id,
                    ERR_MUTATION_CONFLICT,
                    "该 mutationId 已用于不同的请求内容",
                );
            }
            return json!({
                "mutationId": mutation_id,
                "status": "applied",
                "result": json_value(Some(receipt.result_json.as_str()))
            });
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(%error, user_id, mutation_id, "同步变更回执查询失败");
            return failed_mutation(mutation_id, "STORE_UNAVAILABLE", "回执查询失败，请稍后重试");
        }
    }

    let idem = Idempotency {
        mutation_id: Some(mutation_id.to_owned()),
        device_id: device.to_owned(),
        request_hash,
    };
    match run_sync_mutation(state, ctx, mutation).await {
        Ok(result) => {
            remember(
                store,
                user_id,
                &idem,
                normalize_entity(&mutation.entity),
                &mutation.operation,
                &result,
            )
            .await;
            json!({ "mutationId": mutation_id, "status": "applied", "result": result })
        }
        Err(error) => failed_mutation(mutation_id, &error.code, &error.message),
    }
}

fn failed_mutation(mutation_id: &str, code: &str, message: &str) -> Value {
    json!({
        "mutationId": mutation_id,
        "status": "failed",
        "error": { "code": code, "message": message }
    })
}

fn normalize_entity(entity: &str) -> &'static str {
    match entity.trim().to_ascii_lowercase().as_str() {
        "subscription" => "subscription",
        "schedule" => "schedule",
        _ => "unknown",
    }
}

/// 真正执行一条同步变更；只支持 `subscription` 与 `schedule` 两类实体。
async fn run_sync_mutation(
    state: &AppState,
    ctx: &WebSessionContext,
    mutation: &SyncMutationInput,
) -> Result<Value, WebError> {
    let store = state.service.store();
    let actor = ctx.actor();
    let audit = state.web.audit.as_ref();
    let entity = mutation.entity.trim().to_ascii_lowercase();
    let operation = mutation.operation.trim().to_ascii_lowercase();
    match (entity.as_str(), operation.as_str()) {
        ("subscription", "upsert" | "create" | "add") => {
            let streamer_id = payload_i64(&mutation.payload, "streamerId")?;
            let (view, _created) = store
                .add_user_subscription(ctx.user.id, streamer_id, &actor, audit, None)
                .await?;
            serde_json::to_value(&view).map_err(|_| WebError::internal("订阅结果序列化失败"))
        }
        ("subscription", "update" | "patch") => {
            let streamer_id = payload_i64(&mutation.payload, "streamerId")?;
            let body: UpdateSubscriptionBody = parse_payload(&mutation.payload, "payload")?;
            let patch = SubscriptionPatch {
                schedule_enabled: body.schedule_enabled,
                live_notify_enabled: body.live_notify_enabled,
                live_stats_enabled: body.live_stats_enabled,
                sort_order: body.sort_order,
                revision: body.revision.or(mutation.base_revision),
            };
            let view = store
                .update_user_subscription(ctx.user.id, streamer_id, &patch, &actor, audit)
                .await?;
            serde_json::to_value(&view).map_err(|_| WebError::internal("订阅结果序列化失败"))
        }
        ("subscription", "delete" | "remove") => {
            let streamer_id = payload_i64(&mutation.payload, "streamerId")?;
            let removed = store
                .remove_subscription(ctx.user.id, streamer_id, &actor, audit)
                .await?;
            Ok(json!({ "removed": removed }))
        }
        ("schedule", "upsert" | "create" | "add") => {
            let body: CreateScheduleBody = parse_payload(&mutation.payload, "payload")?;
            require_manage_streamer(store, ctx, body.streamer_id).await?;
            let new_schedule = NewSchedule {
                streamer_id: body.streamer_id,
                participants: body.participants,
                title: require_text(&body.title, "标题", 200)?,
                start_at: body.start_at,
                end_at: body.end_at,
                room_url: optional_text(body.room_url, "房间链接", 512)?,
                room_owner_mid: optional_text(body.room_owner_mid, "房主 mid", 64)?,
                room_owner_name: optional_text(body.room_owner_name, "房主昵称", 64)?,
                source_kind: require_text(&body.source_kind, "来源类型", 32)?,
                source_post_id: optional_text(body.source_post_id, "来源动态 id", 128)?,
                source_image_url: optional_text(body.source_image_url, "来源图片", 512)?,
                source_author_mid: optional_text(body.source_author_mid, "来源作者 mid", 64)?,
                source_fingerprint: optional_text(body.source_fingerprint, "来源指纹", 128)?,
                source_identity: optional_text(body.source_identity, "来源标识", 128)?,
                source_published_at: body.source_published_at,
                confidence: body.confidence.clamp(0.0, 1.0),
            };
            let schedule = store
                .create_web_schedule(&new_schedule, &actor, audit)
                .await?;
            serde_json::to_value(&schedule).map_err(|_| WebError::internal("日程序列化失败"))
        }
        ("schedule", "update" | "patch") => {
            let target: SyncScheduleTarget = parse_payload(&mutation.payload, "payload")?;
            require_manage_schedule(store, ctx, target.id).await?;
            let update = UpdateSchedule {
                title: match target.title {
                    Some(raw) => Some(require_text(&raw, "标题", 200)?),
                    None => None,
                },
                start_at: target.start_at,
                end_at: target.end_at,
                room_url: optional_text(target.room_url, "房间链接", 512)?,
            };
            let schedule = store
                .update_web_schedule(target.id, &update, &actor, audit)
                .await?;
            serde_json::to_value(&schedule).map_err(|_| WebError::internal("日程序列化失败"))
        }
        ("schedule", "delete" | "remove") => {
            let target: SyncScheduleTarget = parse_payload(&mutation.payload, "payload")?;
            require_manage_schedule(store, ctx, target.id).await?;
            store.delete_web_schedule(target.id, &actor, audit).await?;
            Ok(json!({ "deleted": true }))
        }
        _ => Err(WebError::bad_request(
            "UNSUPPORTED_ENTITY",
            format!(
                "不支持的实体或操作：{}/{}",
                mutation.entity, mutation.operation
            ),
        )),
    }
}

fn payload_i64(payload: &Value, field: &str) -> Result<i64, WebError> {
    payload
        .get(field)
        .and_then(Value::as_i64)
        .ok_or_else(|| WebError::validation(format!("payload.{field} 必须是整数")))
}

/// `POST /sync/ack`：把客户端的已读游标推进到 `seq`。
pub async fn sync_ack(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    body: Bytes,
) -> WebResult {
    let value = body_object(&body)?;
    let input: SyncAckBody = parse_payload(&value, "ACK")?;
    let device = resolve_device(&ctx, input.device_id.as_deref())?;
    state
        .service
        .store()
        .ack_web_device(ctx.user.id, &device, input.seq.max(0))
        .await?;
    web_ok(json!({ "acked": true }))
}
