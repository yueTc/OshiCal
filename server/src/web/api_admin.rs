//! 管理端 API（`/api/web/v1/admin/*`）。
//!
//! 职责
//! ----
//! 1. 用户治理：列表 / 详情 / 停用 / 恢复 / 软删除（含匿名化）/ 改角色 / 撤销会话；
//! 2. 主播目录：全量列出 / 新建（upsert）/ 局部更新；
//! 3. 维护员授权：按主播列出、手工授予、收回；
//! 4. 上架申请审核：队列、通过、驳回、补充资料；
//! 5. AI 凭据：列 / 建 / 改 / 删 / 连通性测试（密钥只落密文）；
//! 6. B 站集成：登录态概览、扫码登录（创建 + 轮询）、登出；
//! 7. 公告：管理端列表、增 / 改 / 删、发布 / 撤回；
//! 8. 反馈工单：队列、详情、管理员回复、改状态；
//! 9. 审计链：浏览、校验、打检查点。
//!
//! 事务与审计边界
//! --------------
//! - 本模块**不自开事务**：凡是要「业务写入 + 审计 + 变更流 + 提权版本」原子完成的操作，
//!   都由对应 store 方法在内部用 `web_tx::begin_immediate` 包住（例如
//!   `upsert_catalog_entry` / `approve_application` / `create_ai_credential`）；
//! - 少数没有 store 内建审计的写操作（用户治理、B 站登录态、AI 测试结果）由
//!   `push_audit` 追加一条 `append_audit_event`，动作名必须在
//!   [`oshical_core::web::AUDIT_ACTIONS`] 白名单内，否则直接 500 暴露拼写错误；
//! - 审计链本身只追加、不更新；`create_audit_checkpoint` 的签名口径见该函数文档。
//!
//! 依赖（均为冻结接口）
//! --------------------
//! `server/src/web/{mod,error,session}.rs`、`crates/core/src/web/mod.rs`（DTO / 校验器 /
//! `AuditKey`）、`crates/core/src/store/web_*.rs`（A1–A4 并行实现）、
//! `server/src/secrets.rs`（`SecretVault`）、`crates/core/src/service.rs`（`test_llm`、
//! B 站扫码与 cookie 更新）。

use axum::extract::{Path, Query, State};
use axum::Extension;
use axum::Json;
use chrono::{Duration as ChronoDuration, Utc};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;

use oshical_core::models::AddSubscription;
use oshical_core::store::{AiCredentialPatch, NewAiCredential};
use oshical_core::web::{
    is_known_audit_action, is_valid_application_status, is_valid_catalog_status,
    is_valid_feedback_status, is_valid_role, is_valid_user_status, mask_api_key, now_rfc3339,
    AiCredentialRecord, AiCredentialView, ApplicationFilter, AuditFilter, FeedbackFilter, WebActor,
    WebUserFilter, WebUserRecord, WebUserView, ANNOUNCEMENT_ARCHIVED, ANNOUNCEMENT_PUBLISHED,
    AUDIT_GENESIS_HASH, ERR_AI_CREDENTIAL_NOT_CONFIGURED, ERR_AI_CREDENTIAL_NOT_FOUND,
    ERR_AI_CREDENTIAL_TEST_FAILED, ERR_ANNOUNCEMENT_NOT_FOUND, ERR_INVALID_STATE, ERR_LAST_ADMIN,
    ERR_SELF_PROTECTED, ERR_STREAMER_NOT_AVAILABLE, ERR_TICKET_NOT_FOUND, ERR_USER_NOT_FOUND,
    MANAGER_SOURCE_MANUAL, ROLE_ADMIN, USER_STATUS_ACTIVE, USER_STATUS_DELETED,
    USER_STATUS_DISABLED,
};
use oshical_core::{AppError, LlmConfig};

use crate::api::AppState;
use crate::web::{page_params, web_ok, web_page, WebError, WebResult, WebSessionContext};

/// AI 凭据密文使用的 AAD。改动即等于让所有历史密文失效，必须与契约逐字一致。
const AI_CREDENTIAL_AAD: &[u8] = b"oshical:server-secret:ai-credential:v1";

/// `record_ai_credential_test` 的 status 取值（契约未规定，本模块统一这两个）。
const AI_TEST_STATUS_SUCCESS: &str = "success";
const AI_TEST_STATUS_FAILED: &str = "failed";

// ---------------------------------------------------------------------------
// 审计动作字面量（全部在 AUDIT_ACTIONS 白名单内，见文件末尾单元测试）
// ---------------------------------------------------------------------------

const AUDIT_USER_DISABLE: &str = "user.disable";
const AUDIT_USER_RESTORE: &str = "user.restore";
const AUDIT_USER_DELETE: &str = "user.delete";
const AUDIT_USER_ANONYMIZE: &str = "user.anonymize";
const AUDIT_USER_ROLE_CHANGE: &str = "user.role_change";
const AUDIT_AI_CREDENTIAL_TEST: &str = "ai_credential.test";
const AUDIT_BILIBILI_LOGIN: &str = "bilibili.login";
const AUDIT_BILIBILI_LOGOUT: &str = "bilibili.logout";
/// 管理员自己撤销自己的其它会话。
const AUDIT_AUTH_SESSION_REVOKE: &str = "auth.session_revoke";
/// 管理员撤销他人会话（强制下线）。
const AUDIT_AUTH_FORCE_LOGOUT: &str = "auth.force_logout";

/// 审计实体类型：用户（对应 `user.*` 动作）。
const ENTITY_USER: &str = "user";
/// 审计实体类型：AI 凭据（对应 `ai_credential.*` 动作）。
const ENTITY_AI_CREDENTIAL: &str = "ai_credential";
/// 审计实体类型：B 站集成（单例实体）。
const ENTITY_BILIBILI: &str = "bilibili";
/// B 站集成审计事件的 `entity_id`（单例，固定字面量）。
const ENTITY_BILIBILI_ID: &str = "bilibili";

/// 管理端反馈回复固定以管理员身份写入。
const FEEDBACK_IS_ADMIN: bool = true;

// ---------------------------------------------------------------------------
// 查询参数与请求体
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserListQuery {
    query: Option<String>,
    role: Option<String>,
    status: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogListQuery {
    include_hidden: Option<String>,
}

impl CatalogListQuery {
    /// `includeHidden` 兼容 `true/1/yes/on` 四种写法，缺省为「只看可见条目」。
    fn include_hidden(&self) -> bool {
        match self.include_hidden.as_deref().map(str::trim) {
            Some(value) => matches!(
                value.to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            ),
            None => false,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplicationListQuery {
    status: Option<String>,
    query: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackListQuery {
    status: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

/// 只关心分页的列表接口（公告）。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageQuery {
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditListQuery {
    action: Option<String>,
    actor_user_id: Option<i64>,
    entity_type: Option<String>,
    entity_id: Option<String>,
    streamer_id: Option<i64>,
    before_seq: Option<i64>,
    limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditVerifyQuery {
    from_seq: Option<i64>,
    to_seq: Option<i64>,
}

/// 可选原因体（停用 / 删除）。空体与空对象都当作「未提供原因」。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasonBody {
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleBody {
    role: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogUpsertBody {
    /// 已有主播的内部 ID。与 `mid` 二选一：给了 ID 就不再解析 MID。
    streamer_id: Option<i64>,
    /// B 站 UID。库里还没有这个主播时，按它建 `streamers` 行再落目录。
    mid: Option<String>,
    name: Option<String>,
    avatar_url: Option<String>,
    room_id: Option<String>,
    status: String,
    sort_order: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BiliSearchQuery {
    q: Option<String>,
    limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogPatchBody {
    status: Option<String>,
    sort_order: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantManagerBody {
    user_id: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApproveApplicationBody {
    /// 已有主播的内部 ID；缺省时用 `mid` 解析或新建。
    streamer_id: Option<i64>,
    /// 要落库的主播 B 站 UID（通常是申请里那个 MID，也允许管理员改）。
    mid: Option<String>,
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageBody {
    message: String,
}

/// AI 凭据的创建体与更新体共用同一形状：创建时校验必填，更新时全部可选。
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiCredentialBody {
    name: Option<String>,
    provider: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    api_key: Option<String>,
    enabled: Option<bool>,
    is_default: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnouncementBody {
    title: Option<String>,
    body: Option<String>,
    pinned: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyBody {
    body: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackStatusBody {
    status: String,
}

// ---------------------------------------------------------------------------
// 通用小工具
// ---------------------------------------------------------------------------

/// 用领域错误码构造 `WebError`：HTTP 状态由 `web::error::map_domain_code` 统一裁决，
/// 避免各处手写 `StatusCode` 导致 409 / 404 口径漂移。
fn domain_error(code: &str, message: impl Into<String>) -> WebError {
    WebError::from(AppError::External {
        code: code.to_owned(),
        message: message.into(),
    })
}

/// 空串与纯空白一律视为「未提供」，避免把空过滤条件带进 SQL。
fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// 取必填字段并去空白；缺失或全空白 → 400 参数校验失败。
fn required_field(value: Option<String>, field: &str) -> Result<String, WebError> {
    non_empty(value).ok_or_else(|| WebError::validation(format!("缺少必填字段：{field}")))
}

/// 把任意可序列化快照转成审计用的 `before_json` / `after_json` 文本。
fn snapshot<T: serde::Serialize>(value: &T) -> Option<String> {
    serde_json::to_string(value).ok()
}

/// 追加一条审计事件。
///
/// 动作名必须在白名单内：不在白名单说明是代码写错了，直接 500 暴露，
/// 绝不把未登记的 action 写进链里。
async fn push_audit(
    state: &AppState,
    actor: &WebActor,
    action: &str,
    entity_type: &str,
    entity_id: Option<String>,
    before_json: Option<String>,
    after_json: Option<String>,
) -> Result<(), WebError> {
    if !is_known_audit_action(action) {
        tracing::error!(action, "未登记的审计动作，拒绝写入审计链");
        return Err(WebError::internal(format!("未登记的审计动作: {action}")));
    }
    let mut input = actor.audit_input(action, entity_type, entity_id);
    input.before_json = before_json;
    input.after_json = after_json;
    state
        .service
        .store()
        .append_audit_event(&state.web.audit, input)
        .await?;
    Ok(())
}

/// 读取目标用户；不存在 → 404 `ERR_USER_NOT_FOUND`。
async fn load_target_user(state: &AppState, user_id: i64) -> Result<WebUserRecord, WebError> {
    state
        .service
        .store()
        .web_user_by_id(user_id)
        .await?
        .ok_or_else(|| domain_error(ERR_USER_NOT_FOUND, "用户不存在"))
}

/// 「不能操作自己」判定：命中 → 409 `ERR_SELF_PROTECTED`。
///
/// 覆盖停用 / 删除 / 改角色三个入口：允许管理员对自己做这些操作，会立刻造成
/// 自我锁死（最坏情况是 0 个活跃管理员，系统再也无法管理）。
fn ensure_not_self(ctx: &WebSessionContext, target_id: i64) -> Result<(), WebError> {
    if ctx.user.id == target_id {
        return Err(domain_error(ERR_SELF_PROTECTED, "不能对自己执行该管理操作"));
    }
    Ok(())
}

/// 「最后一个活跃管理员」判定：命中 → 409 `ERR_LAST_ADMIN`。
///
/// 判定顺序：
/// 1. 目标不是「活跃的 admin」→ 没有最后管理员风险，直接放行
///    （停用普通用户、删除已停用的管理员都安全）；
/// 2. `other_active_admin_ids(target)` 为空 → 目标是唯一活跃管理员 → 拒绝；
/// 3. 再用 `admin_user_count()` 兜一层：即使前者统计口径将来发生偏移
///    （比如把 `deleted` 也算进去），只要活跃管理员总数 ≤ 1 也拒绝。
///
/// 两个 store 方法都只读不写，因此本判定可安全重入。
async fn ensure_not_last_active_admin(
    state: &AppState,
    target: &WebUserRecord,
) -> Result<(), WebError> {
    if target.role != ROLE_ADMIN || target.status != USER_STATUS_ACTIVE {
        return Ok(());
    }
    let store = state.service.store();
    let others = store.other_active_admin_ids(target.id).await?;
    let total = store.admin_user_count().await?;
    if others.is_empty() || total <= 1 {
        return Err(domain_error(
            ERR_LAST_ADMIN,
            "不能停用、删除或降级最后一个活跃管理员",
        ));
    }
    Ok(())
}

/// AI 凭据记录 → 对外视图。
///
/// `api_key_masked` 需要明文 key 才能算出「前 4 位 + 后 2 位」，所以这里解密一次
/// （内存中用完即弃，绝不外泄）。解密失败（密钥轮换 / 数据损坏）时退化为固定
/// `****`，仍然不透露任何密文信息。
fn ai_view(state: &AppState, record: &AiCredentialRecord) -> AiCredentialView {
    let api_key_masked = match state
        .secret_vault
        .decrypt_with_aad(&record.encrypted_api_key, AI_CREDENTIAL_AAD)
    {
        Ok(plain) => mask_api_key(&plain),
        Err(error) => {
            tracing::warn!(
                %error,
                credential_id = record.id,
                "ai 凭据密文无法解密，脱敏字段退化为固定掩码"
            );
            "****".to_owned()
        }
    };
    AiCredentialView {
        id: record.id,
        name: record.name.clone(),
        provider: record.provider.clone(),
        base_url: record.base_url.clone(),
        model: record.model.clone(),
        api_key_masked,
        key_version: record.key_version,
        enabled: record.enabled != 0,
        is_default: record.is_default != 0,
        last_test_at: record.last_test_at.clone(),
        last_test_status: record.last_test_status.clone(),
        last_error: record.last_error.clone(),
        created_at: record.created_at.clone(),
        updated_at: record.updated_at.clone(),
    }
}

// ===========================================================================
// 用户治理
// ===========================================================================

/// `GET /admin/users?query&role&status&limit&offset` — 分页列出网页端用户。
///
/// `role` / `status` 非法值按「不过滤」处理：列表页容错优先，写接口才严格校验。
pub async fn list_users(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Query(query): Query<UserListQuery>,
) -> WebResult {
    ctx.require_admin()?;
    let (limit, offset) = page_params(query.limit, query.offset);
    let filter = WebUserFilter {
        query: non_empty(query.query),
        role: non_empty(query.role).filter(|role| is_valid_role(role)),
        status: non_empty(query.status).filter(|status| is_valid_user_status(status)),
    };
    let (items, total) = state
        .service
        .store()
        .list_web_users(&filter, limit, offset)
        .await?;
    web_page(items, total, limit, offset)
}

/// `GET /admin/users/{user_id}` — 单个用户详情。
pub async fn get_user(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(user_id): Path<i64>,
) -> WebResult {
    ctx.require_admin()?;
    let record = load_target_user(&state, user_id).await?;
    web_ok(WebUserView::from_record(&record))
}

/// `POST /admin/users/{user_id}/disable` — 停用账号并踢掉全部会话。
pub async fn disable_user(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(user_id): Path<i64>,
    body: Option<Json<ReasonBody>>,
) -> WebResult {
    ctx.require_admin()?;
    ensure_not_self(&ctx, user_id)?;
    let before = load_target_user(&state, user_id).await?;
    ensure_not_last_active_admin(&state, &before).await?;
    if before.status == USER_STATUS_DELETED {
        return Err(domain_error(ERR_INVALID_STATE, "已删除的账号无法停用"));
    }

    let store = state.service.store();
    let actor = ctx.actor();
    // 先落状态，再撤会话：即使撤销失败，账号也已经无法登录（中间态可重试收敛）。
    let after = store
        .set_web_user_status(user_id, USER_STATUS_DISABLED)
        .await?;
    let revoked = store.revoke_web_user_sessions(user_id, None).await?;
    let reason = body.and_then(|Json(payload)| non_empty(payload.reason));
    push_audit(
        &state,
        &actor,
        AUDIT_USER_DISABLE,
        ENTITY_USER,
        Some(user_id.to_string()),
        snapshot(&WebUserView::from_record(&before)),
        Some(
            json!({
                "reason": reason,
                "revokedSessions": revoked,
                "status": after.status,
            })
            .to_string(),
        ),
    )
    .await?;
    web_ok(WebUserView::from_record(&after))
}

/// `POST /admin/users/{user_id}/restore` — 恢复被停用的账号。
///
/// 恢复不涉及「最后管理员」风险（只会增加可用管理员），但要求目标确实是
/// `disabled`，避免对活跃 / 已删除账号做无意义的写入。
pub async fn restore_user(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(user_id): Path<i64>,
) -> WebResult {
    ctx.require_admin()?;
    let before = load_target_user(&state, user_id).await?;
    if before.status != USER_STATUS_DISABLED {
        return Err(domain_error(ERR_INVALID_STATE, "只有已停用的账号可以恢复"));
    }
    let actor = ctx.actor();
    let after = state
        .service
        .store()
        .set_web_user_status(user_id, USER_STATUS_ACTIVE)
        .await?;
    push_audit(
        &state,
        &actor,
        AUDIT_USER_RESTORE,
        ENTITY_USER,
        Some(user_id.to_string()),
        snapshot(&WebUserView::from_record(&before)),
        snapshot(&WebUserView::from_record(&after)),
    )
    .await?;
    web_ok(WebUserView::from_record(&after))
}

/// `POST /admin/users/{user_id}/delete` — 软删除 + 匿名化 + 撤销全部会话。
///
/// 顺序：撤销会话 → 置 `deleted` → 匿名化。先断会话可以确保匿名化窗口内不存在
/// 「旧会话继续以原身份读到自己邮箱」的可能。
pub async fn delete_user(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(user_id): Path<i64>,
    body: Option<Json<ReasonBody>>,
) -> WebResult {
    ctx.require_admin()?;
    ensure_not_self(&ctx, user_id)?;
    let before = load_target_user(&state, user_id).await?;
    if before.status == USER_STATUS_DELETED {
        return Err(domain_error(ERR_INVALID_STATE, "账号已删除"));
    }
    ensure_not_last_active_admin(&state, &before).await?;

    let store = state.service.store();
    let actor = ctx.actor();
    let revoked = store.revoke_web_user_sessions(user_id, None).await?;
    let after = store
        .set_web_user_status(user_id, USER_STATUS_DELETED)
        .await?;
    store.anonymize_web_user(user_id).await?;
    // 匿名化改了邮箱 / 昵称，视图要重新取一次，保证响应里不回显任何 PII。
    let anonymized = store.web_user_by_id(user_id).await?.unwrap_or(after);

    let reason = body.and_then(|Json(payload)| non_empty(payload.reason));
    push_audit(
        &state,
        &actor,
        AUDIT_USER_DELETE,
        ENTITY_USER,
        Some(user_id.to_string()),
        snapshot(&WebUserView::from_record(&before)),
        Some(
            json!({
                "reason": reason,
                "revokedSessions": revoked,
            })
            .to_string(),
        ),
    )
    .await?;
    push_audit(
        &state,
        &actor,
        AUDIT_USER_ANONYMIZE,
        ENTITY_USER,
        Some(user_id.to_string()),
        None,
        Some(json!({ "status": anonymized.status }).to_string()),
    )
    .await?;
    web_ok(WebUserView::from_record(&anonymized))
}

/// `POST /admin/users/{user_id}/role` — 修改角色（`user` / `admin`）。
///
/// 降级活跃管理员前必须确认「还有别的活跃管理员」，否则系统失去管理能力。
pub async fn set_user_role(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(user_id): Path<i64>,
    Json(body): Json<RoleBody>,
) -> WebResult {
    ctx.require_admin()?;
    ensure_not_self(&ctx, user_id)?;
    let role = body.role.trim().to_owned();
    if !is_valid_role(&role) {
        return Err(WebError::validation("角色只能是 user 或 admin"));
    }
    let before = load_target_user(&state, user_id).await?;
    if before.status == USER_STATUS_DELETED {
        return Err(domain_error(ERR_INVALID_STATE, "已删除的账号无法改角色"));
    }
    if before.role == role {
        // 幂等：角色没变就不写库、不落审计。
        return web_ok(WebUserView::from_record(&before));
    }
    if role != ROLE_ADMIN {
        ensure_not_last_active_admin(&state, &before).await?;
    }

    let actor = ctx.actor();
    let after = state
        .service
        .store()
        .update_web_user_role(user_id, &role)
        .await?;
    push_audit(
        &state,
        &actor,
        AUDIT_USER_ROLE_CHANGE,
        ENTITY_USER,
        Some(user_id.to_string()),
        Some(json!({ "role": before.role }).to_string()),
        Some(json!({ "role": after.role }).to_string()),
    )
    .await?;
    web_ok(WebUserView::from_record(&after))
}

/// `POST /admin/users/{user_id}/sessions/revoke` — 撤销该用户的全部会话。
///
/// 撤销自己时保留当前会话（`except_session_id`），否则管理员一点就掉线；
/// 撤销别人时一次性清空。
///
/// 这是**写入**（会改动 `web_sessions.revoked_at`），必须落审计：
/// 撤自己走 `auth.session_revoke`，撤别人走 `auth.force_logout`——两者都在白名单内，
/// 事后能区分「管理员自己换了设备」和「管理员把人踢下线」。
pub async fn revoke_user_sessions(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(user_id): Path<i64>,
) -> WebResult {
    ctx.require_admin()?;
    load_target_user(&state, user_id).await?;
    let is_self = user_id == ctx.user.id;
    let except = if is_self { Some(ctx.session.id) } else { None };
    let revoked = state
        .service
        .store()
        .revoke_web_user_sessions(user_id, except)
        .await?;
    let actor = ctx.actor();
    push_audit(
        &state,
        &actor,
        if is_self {
            AUDIT_AUTH_SESSION_REVOKE
        } else {
            AUDIT_AUTH_FORCE_LOGOUT
        },
        ENTITY_USER,
        Some(user_id.to_string()),
        None,
        Some(
            json!({
                "revoked": revoked,
                "keptCurrentSession": is_self,
            })
            .to_string(),
        ),
    )
    .await?;
    web_ok(json!({ "revoked": revoked }))
}

// ===========================================================================
// 主播目录
// ===========================================================================

/// `GET /admin/catalog?includeHidden` — 目录全量（不分页，目录规模受控）。
pub async fn list_catalog(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Query(query): Query<CatalogListQuery>,
) -> WebResult {
    ctx.require_admin()?;
    let entries = state
        .service
        .store()
        .list_catalog(query.include_hidden())
        .await?;
    web_ok(entries)
}

/// 把「内部主播 ID 或 B 站 MID」解析成 `streamers.id`。
///
/// 网页端管理员没有桌面端那套「先搜索再加订阅」的入口，所以目录上架必须能从 MID
/// 起行：库里没有该 MID 时按 `streamers` 的最小必填列建一行。
///
/// 资料缺省交给 `AppService::add_subscription`：名称/头像/房间号哪个缺，它就去 B 站
/// 拉一次账号资料补齐；三者都给全（前端搜索后直接加入目录）时不会产生额外请求。
async fn resolve_streamer_id(
    state: &AppState,
    streamer_id: Option<i64>,
    mid: Option<&str>,
    name: Option<&str>,
    avatar_url: Option<&str>,
    room_id: Option<&str>,
) -> Result<i64, WebError> {
    if let Some(id) = streamer_id {
        return Ok(id);
    }
    let mid = mid.map(str::trim).filter(|value| !value.is_empty());
    let Some(mid) = mid else {
        return Err(WebError::validation("需要提供 streamerId 或 mid"));
    };
    if !mid.chars().all(|value| value.is_ascii_digit()) || mid.len() > 20 {
        return Err(WebError::validation("mid 必须是 B 站数字 UID"));
    }
    let store = state.service.store();
    if let Some(existing) = store.get_streamer_by_mid(mid).await? {
        return Ok(existing.id);
    }
    let non_empty = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let created = state
        .service
        .add_subscription(AddSubscription {
            platform: oshical_core::Platform::Bilibili,
            mid: mid.to_owned(),
            name: non_empty(name),
            avatar_url: non_empty(avatar_url),
            handle: None,
            profile_url: None,
            uploads_playlist_id: None,
            room_id: non_empty(room_id),
            aliases: None,
            schedule_enabled: true,
            live_notify_enabled: true,
            live_stats_enabled: false,
        })
        .await?;
    Ok(created.id)
}

/// `GET /admin/bilibili/search` —— 按关键词搜索 B 站主播，用于「搜到后直接加入公共目录」。
///
/// 返回里带上 `streamerId` 与 `catalogStatus`：前端据此把已在库/已在架的结果标出来，
/// 避免管理员重复点击同一主播（重复 upsert 不会出错，但会白跑一次资料抓取）。
pub async fn search_bilibili_accounts(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Query(query): Query<BiliSearchQuery>,
) -> WebResult {
    ctx.require_admin()?;
    let keyword = query.q.unwrap_or_default();
    let keyword = keyword.trim();
    if keyword.is_empty() {
        return Err(WebError::validation("请输入搜索关键词"));
    }
    let limit = query.limit.unwrap_or(20).clamp(1, 50) as usize;
    let accounts = state.service.search_accounts(keyword).await?;

    let store = state.service.store();
    let streamers = store.list_streamers().await?;
    let catalog = store.list_catalog(true).await?;
    let mut known: HashMap<String, (i64, Option<String>)> = HashMap::new();
    for streamer in &streamers {
        known.insert(streamer.mid.clone(), (streamer.id, None));
    }
    for entry in &catalog {
        let slot = known
            .entry(entry.mid.clone())
            .or_insert((entry.streamer_id, None));
        slot.1 = Some(entry.catalog_status.clone());
    }

    let items: Vec<_> = accounts
        .iter()
        .take(limit)
        .map(|account| {
            let hit = known.get(&account.mid);
            json!({
                "mid": account.mid,
                "name": account.name,
                "avatarUrl": account.avatar_url,
                "sign": account.sign,
                "roomId": account.room_id,
                "fans": account.fans,
                "isLive": account.is_live,
                "streamerId": hit.map(|value| value.0),
                "catalogStatus": hit.and_then(|value| value.1.clone()),
            })
        })
        .collect();
    web_ok(json!({ "keyword": keyword, "items": items }))
}

/// `POST /admin/catalog` — 新建或覆盖目录项（`streamer_catalog.*` 审计由 store ）。
///
/// `streamerId` 与 `mid` 二选一：只给 `mid` 时先确保 `streamers` 行存在（首次上架
/// 的全新主播），再落目录项。
pub async fn create_catalog_entry(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Json(body): Json<CatalogUpsertBody>,
) -> WebResult {
    ctx.require_admin()?;
    let status = body.status.trim().to_owned();
    if !is_valid_catalog_status(&status) {
        return Err(WebError::validation(
            "目录状态只能是 draft / listed / unlisted / archived",
        ));
    }
    let actor = ctx.actor();
    let streamer_id = resolve_streamer_id(
        &state,
        body.streamer_id,
        body.mid.as_deref(),
        body.name.as_deref(),
        body.avatar_url.as_deref(),
        body.room_id.as_deref(),
    )
    .await?;
    let view = state
        .service
        .store()
        .upsert_catalog_entry(
            streamer_id,
            &status,
            body.sort_order.unwrap_or(0),
            &actor,
            &state.web.audit,
        )
        .await?;
    web_ok(view)
}

/// `PATCH /admin/catalog/{streamer_id}` — 局部更新目录项。
///
/// `sortOrder` 只能通过 `upsert_catalog_entry` 落库（`set_catalog_status` 只管状态），
/// 所以这里先取现状做合并再整体 upsert；两个字段都没给就只回读、不写库。
pub async fn update_catalog_entry(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(streamer_id): Path<i64>,
    Json(body): Json<CatalogPatchBody>,
) -> WebResult {
    ctx.require_admin()?;
    let store = state.service.store();
    let current = store
        .catalog_view(streamer_id)
        .await?
        .ok_or_else(|| domain_error(ERR_STREAMER_NOT_AVAILABLE, "目录项不存在"))?;

    if body.status.is_none() && body.sort_order.is_none() {
        return web_ok(current);
    }
    let status = match non_empty(body.status) {
        Some(value) => {
            if !is_valid_catalog_status(&value) {
                return Err(WebError::validation(
                    "目录状态只能是 draft / listed / unlisted / archived",
                ));
            }
            value
        }
        None => current.catalog_status.clone(),
    };
    let sort_order = body.sort_order.unwrap_or(current.sort_order);

    let actor = ctx.actor();
    let view = store
        .upsert_catalog_entry(streamer_id, &status, sort_order, &actor, &state.web.audit)
        .await?;
    web_ok(view)
}

// ===========================================================================
// 维护员授权
// ===========================================================================

/// `GET /admin/streamers/{streamer_id}/managers` — 该主播的全部维护员（含已撤销记录）。
pub async fn list_managers(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(streamer_id): Path<i64>,
) -> WebResult {
    ctx.require_admin()?;
    let managers = state
        .service
        .store()
        .list_streamer_managers(streamer_id)
        .await?;
    web_ok(managers)
}

/// `POST /admin/streamers/{streamer_id}/managers` — 手工授予维护权限。
///
/// 来源固定 `MANAGER_SOURCE_MANUAL`，与申请审核通过的 `application_approval`
/// 区分开（撤销审计里能看出权限是怎么来的）。
pub async fn grant_manager(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(streamer_id): Path<i64>,
    Json(body): Json<GrantManagerBody>,
) -> WebResult {
    ctx.require_admin()?;
    let target = load_target_user(&state, body.user_id).await?;
    if target.status != USER_STATUS_ACTIVE {
        return Err(domain_error(
            ERR_INVALID_STATE,
            "只有活跃账号可以被授予维护权限",
        ));
    }
    let actor = ctx.actor();
    state
        .service
        .store()
        .grant_streamer_manager(
            body.user_id,
            streamer_id,
            MANAGER_SOURCE_MANUAL,
            None,
            &actor,
            &state.web.audit,
        )
        .await?;
    web_ok(json!({ "granted": true }))
}

/// `DELETE /admin/streamers/{streamer_id}/managers/{user_id}` — 收回维护权限。
pub async fn revoke_manager(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path((streamer_id, user_id)): Path<(i64, i64)>,
) -> WebResult {
    ctx.require_admin()?;
    let actor = ctx.actor();
    let revoked = state
        .service
        .store()
        .revoke_streamer_manager(user_id, streamer_id, &actor, &state.web.audit)
        .await?;
    if !revoked {
        return Err(domain_error(
            ERR_INVALID_STATE,
            "该用户不是该主播的有效维护员",
        ));
    }
    web_ok(json!({ "revoked": true }))
}

// ===========================================================================
// 上架申请审核
// ===========================================================================

/// `GET /admin/streamer-applications?status&query&limit&offset` — 分页审核队列。
pub async fn list_applications(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Query(query): Query<ApplicationListQuery>,
) -> WebResult {
    ctx.require_admin()?;
    let (limit, offset) = page_params(query.limit, query.offset);
    let filter = ApplicationFilter {
        status: non_empty(query.status).filter(|status| is_valid_application_status(status)),
        applicant_user_id: None,
        query: non_empty(query.query),
    };
    let (items, total) = state
        .service
        .store()
        .list_applications(&filter, limit, offset)
        .await?;
    web_page(items, total, limit, offset)
}

/// `POST /admin/streamer-applications/{application_id}/approve` — 通过申请。
///
/// store 在单一事务里完成：目录置 `listed` + 授权维护员（申请人）+ 订阅 + 申请状态
/// + 通知 + 变更流 + 提权版本 + 审计 `streamer_application.approve`。
pub async fn approve_application(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(application_id): Path<i64>,
    Json(body): Json<ApproveApplicationBody>,
) -> WebResult {
    ctx.require_admin()?;
    let actor = ctx.actor();
    // 通过审核时要落目录 + 授权 + 默认订阅，目标主播必须先存在于 `streamers`。
    // 管理员通常只知道申请里的 MID，所以这里允许用 MID 起行；申请自己的 MID 也可以
    // 作缺省值，管理员只点「通过」就能走通。
    let application = state
        .service
        .store()
        .application_record(application_id)
        .await?
        .ok_or_else(|| WebError::not_found("申请不存在"))?;
    // 申请自带的 MID / 昵称 / 头像是「新建主播行」的缺省值：管理员只点通过也能走通。
    let requested_name = application.requested_name.trim();
    let streamer_id = resolve_streamer_id(
        &state,
        body.streamer_id,
        body.mid
            .as_deref()
            .or(Some(application.requested_mid.as_str())),
        (!requested_name.is_empty()).then_some(requested_name),
        application
            .requested_avatar_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty()),
        None,
    )
    .await?;
    let view = state
        .service
        .store()
        .approve_application(
            application_id,
            streamer_id,
            non_empty(body.message).as_deref(),
            &actor,
            &state.web.audit,
        )
        .await?;
    web_ok(view)
}

/// `POST /admin/streamer-applications/{application_id}/reject` — 驳回申请（必须给理由）。
pub async fn reject_application(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(application_id): Path<i64>,
    Json(body): Json<MessageBody>,
) -> WebResult {
    ctx.require_admin()?;
    let message = required_field(Some(body.message), "message")?;
    let actor = ctx.actor();
    let view = state
        .service
        .store()
        .reject_application(application_id, &message, &actor, &state.web.audit)
        .await?;
    web_ok(view)
}

/// `POST /admin/streamer-applications/{application_id}/request-info` — 要求补充资料。
pub async fn request_application_info(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(application_id): Path<i64>,
    Json(body): Json<MessageBody>,
) -> WebResult {
    ctx.require_admin()?;
    let message = required_field(Some(body.message), "message")?;
    let actor = ctx.actor();
    let view = state
        .service
        .store()
        .request_application_info(application_id, &message, &actor, &state.web.audit)
        .await?;
    web_ok(view)
}

// ===========================================================================
// AI 凭据
// ===========================================================================

/// `GET /admin/ai-credentials` — 全部凭据（明文 key 永不出网）。
pub async fn list_ai_credentials(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
) -> WebResult {
    ctx.require_admin()?;
    let records = state.service.store().list_ai_credentials().await?;
    let mut views = Vec::with_capacity(records.len());
    for record in &records {
        views.push(ai_view(&state, record));
    }
    web_ok(views)
}

/// `POST /admin/ai-credentials` — 新建凭据。
///
/// 加密口径：`SecretVault::encrypt_with_aad(api_key, AI_CREDENTIAL_AAD)`，
/// `key_nonce = Uuid::new_v4()`，落库的只有密文 + nonce + `key_version`。
/// `enabled` / `isDefault` 不在 `NewAiCredential` 里，所以建完再补一次
/// `update_ai_credential`（会额外产生一条 `ai_credential.update` 审计，属预期）。
pub async fn create_ai_credential(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Json(body): Json<AiCredentialBody>,
) -> WebResult {
    ctx.require_admin()?;
    let name = required_field(body.name, "name")?;
    let provider = required_field(body.provider, "provider")?;
    let base_url = required_field(body.base_url, "baseUrl")?;
    let model = required_field(body.model, "model")?;
    let api_key = required_field(body.api_key, "apiKey")?;

    let encrypted_api_key = state
        .secret_vault
        .encrypt_with_aad(&api_key, AI_CREDENTIAL_AAD)?;
    let input = NewAiCredential {
        name,
        provider,
        base_url,
        model,
        encrypted_api_key,
        key_nonce: uuid::Uuid::new_v4().to_string(),
        created_by: ctx.user.id,
    };
    let store = state.service.store();
    let actor = ctx.actor();
    let mut record = store
        .create_ai_credential(&input, &actor, &state.web.audit)
        .await?;

    if body.enabled.is_some() || body.is_default.is_some() {
        let patch = AiCredentialPatch {
            name: None,
            provider: None,
            base_url: None,
            model: None,
            encrypted_api_key: None,
            key_nonce: None,
            enabled: body.enabled,
            is_default: body.is_default,
        };
        record = store
            .update_ai_credential(record.id, &patch, &actor, &state.web.audit)
            .await?;
    }
    web_ok(ai_view(&state, &record))
}

/// `PATCH /admin/ai-credentials/{credential_id}` — 局部更新；换 key 时重新加密并换 nonce。
pub async fn update_ai_credential(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(credential_id): Path<i64>,
    Json(body): Json<AiCredentialBody>,
) -> WebResult {
    ctx.require_admin()?;
    let store = state.service.store();
    store
        .ai_credential(credential_id)
        .await?
        .ok_or_else(|| domain_error(ERR_AI_CREDENTIAL_NOT_FOUND, "AI 凭据不存在"))?;

    // 只有显式给了非空 apiKey 才换钥：空串代表「保持原钥」，
    // 避免前端把整张表单回传时误把密钥清空。
    let (encrypted_api_key, key_nonce) = match non_empty(body.api_key) {
        Some(plain) => (
            Some(
                state
                    .secret_vault
                    .encrypt_with_aad(&plain, AI_CREDENTIAL_AAD)?,
            ),
            Some(uuid::Uuid::new_v4().to_string()),
        ),
        None => (None, None),
    };
    let patch = AiCredentialPatch {
        name: non_empty(body.name),
        provider: non_empty(body.provider),
        base_url: non_empty(body.base_url),
        model: non_empty(body.model),
        encrypted_api_key,
        key_nonce,
        enabled: body.enabled,
        is_default: body.is_default,
    };
    let actor = ctx.actor();
    let record = store
        .update_ai_credential(credential_id, &patch, &actor, &state.web.audit)
        .await?;
    web_ok(ai_view(&state, &record))
}

/// `DELETE /admin/ai-credentials/{credential_id}` — 删除凭据。
pub async fn delete_ai_credential(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(credential_id): Path<i64>,
) -> WebResult {
    ctx.require_admin()?;
    let actor = ctx.actor();
    let deleted = state
        .service
        .store()
        .delete_ai_credential(credential_id, &actor, &state.web.audit)
        .await?;
    if !deleted {
        return Err(domain_error(ERR_AI_CREDENTIAL_NOT_FOUND, "AI 凭据不存在"));
    }
    web_ok(json!({ "deleted": true }))
}

/// `POST /admin/ai-credentials/{credential_id}/test` — 连通性测试。
///
/// 语义约定（全局唯一一处，前后端保持一致）：
/// - **测试结论**（模型能连通 / 连不上）走 HTTP 200 + `data = { ok, message, ... }`，
///   失败时 `data.code = ERR_AI_CREDENTIAL_TEST_FAILED`，前端据此渲染结论卡片；
/// - **无法测试**（凭据不存在 404、密文解不开 / 缺配置 400）走错误信封，
///   因为这些不是「模型不通」，而是「这条凭据根本没法测」。
///
/// 无论成功失败都写 `record_ai_credential_test`，让列表页能看到 `lastTestStatus`。
pub async fn test_ai_credential(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(credential_id): Path<i64>,
) -> WebResult {
    ctx.require_admin()?;
    let store = state.service.store();
    let record = store
        .ai_credential(credential_id)
        .await?
        .ok_or_else(|| domain_error(ERR_AI_CREDENTIAL_NOT_FOUND, "AI 凭据不存在"))?;

    let plain_api_key = state
        .secret_vault
        .decrypt_with_aad(&record.encrypted_api_key, AI_CREDENTIAL_AAD)
        .map_err(|error| {
            tracing::error!(%error, credential_id, "ai 凭据密文解密失败");
            domain_error(
                ERR_AI_CREDENTIAL_NOT_CONFIGURED,
                "凭据密文无法解密，请重新录入 API Key",
            )
        })?;
    if plain_api_key.trim().is_empty() {
        return Err(domain_error(
            ERR_AI_CREDENTIAL_NOT_CONFIGURED,
            "凭据没有可用的 API Key",
        ));
    }

    // prompt 版本跟随服务端全局设置（凭据只覆盖 baseUrl / model / key）。
    let settings = oshical_core::load_settings(store).await?;
    let config = LlmConfig {
        base_url: record.base_url.clone(),
        api_key: plain_api_key,
        model: record.model.clone(),
        prompt_version: settings.llm_prompt_version,
        reasoning_effort: settings.llm_reasoning_effort,
    };

    let actor = ctx.actor();
    match state.service.test_llm(config).await {
        Ok(report) => {
            let ok = report.connected;
            let status = if ok {
                AI_TEST_STATUS_SUCCESS
            } else {
                AI_TEST_STATUS_FAILED
            };
            store
                .record_ai_credential_test(
                    credential_id,
                    status,
                    if ok {
                        None
                    } else {
                        Some(report.message.as_str())
                    },
                )
                .await?;
            push_audit(
                &state,
                &actor,
                AUDIT_AI_CREDENTIAL_TEST,
                ENTITY_AI_CREDENTIAL,
                Some(credential_id.to_string()),
                None,
                Some(
                    json!({
                        "ok": ok,
                        "status": status,
                        "latencyMs": report.latency_ms,
                        "matchedCount": report.matched_count,
                        "expectedCount": report.expected_count,
                    })
                    .to_string(),
                ),
            )
            .await?;
            web_ok(json!({
                "ok": ok,
                "message": report.message,
                "latencyMs": report.latency_ms,
                "eventCount": report.event_count,
                "expectedCount": report.expected_count,
                "matchedCount": report.matched_count,
                "successRate": report.success_rate,
            }))
        }
        Err(error) => {
            let message = error.to_string();
            store
                .record_ai_credential_test(credential_id, AI_TEST_STATUS_FAILED, Some(&message))
                .await?;
            push_audit(
                &state,
                &actor,
                AUDIT_AI_CREDENTIAL_TEST,
                ENTITY_AI_CREDENTIAL,
                Some(credential_id.to_string()),
                None,
                Some(
                    json!({ "ok": false, "status": AI_TEST_STATUS_FAILED, "error": &message })
                        .to_string(),
                ),
            )
            .await?;
            web_ok(json!({
                "ok": false,
                "code": ERR_AI_CREDENTIAL_TEST_FAILED,
                "message": message,
            }))
        }
    }
}

// ===========================================================================
// B 站集成
// ===========================================================================

/// `GET /admin/integrations/bilibili` — 登录态概览。
///
/// `updatedAt` 取最近一条 `entity_type = bilibili` 的审计事件时间
/// （`bilibili.login/rotate/logout` 都会落一条），没有则返回 `null`。
pub async fn bilibili_status(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
) -> WebResult {
    ctx.require_admin()?;
    let configured = state.service.bili_cookie_configured().await;
    let filter = AuditFilter {
        action: None,
        actor_user_id: None,
        entity_type: Some(ENTITY_BILIBILI.to_owned()),
        entity_id: None,
        streamer_id: None,
        before_seq: None,
    };
    let recent = state.service.store().list_audit_events(&filter, 1).await?;
    let updated_at = recent.first().map(|event| event.created_at.clone());
    web_ok(json!({
        "configured": configured,
        "updatedAt": updated_at,
        "accountName": serde_json::Value::Null,
    }))
}

/// `POST /admin/integrations/bilibili/qr` — 申请扫码登录二维码。
pub async fn bilibili_qr_create(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
) -> WebResult {
    ctx.require_admin()?;
    let start = state.service.create_bili_qr_login().await?;
    let expires_at =
        (Utc::now() + ChronoDuration::seconds(start.expires_in_seconds as i64)).to_rfc3339();
    web_ok(json!({
        "qrcodeKey": start.qrcode_key,
        "url": start.url,
        "expiresAt": expires_at,
        "expiresInSeconds": start.expires_in_seconds,
    }))
}

/// `GET /admin/integrations/bilibili/qr/{qrcode_key}` — 轮询扫码状态。
///
/// 一旦 `confirmed` 且带回 cookie：
/// 1. `update_bili_cookie` 更新进程内客户端；
/// 2. `save_persisted_bili_secret` 落库（runtime 只在启动时读盘，不落库就会重启丢失）；
/// 3. 审计 `bilibili.login`（`entity_type = bilibili`，供状态接口回填 `updatedAt`）。
pub async fn bilibili_qr_poll(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(qrcode_key): Path<String>,
) -> WebResult {
    ctx.require_admin()?;
    let poll = state.service.poll_bili_qr_login(&qrcode_key).await?;
    let status = poll.status.as_str().to_owned();

    // 用字符串比对而不是枚举等值：`QrLoginStatus` 只保证提供 `as_str()`。
    if status == "confirmed" {
        if let Some(cookie) = poll.cookie.clone() {
            state
                .service
                .update_bili_cookie(Some(cookie.clone()))
                .await?;
            crate::secrets::save_persisted_bili_secret(
                state.service.store(),
                &state.secret_vault,
                &cookie,
            )
            .await?;
            let actor = ctx.actor();
            push_audit(
                &state,
                &actor,
                AUDIT_BILIBILI_LOGIN,
                ENTITY_BILIBILI,
                Some(ENTITY_BILIBILI_ID.to_owned()),
                None,
                // 绝不把 cookie 写进审计：只记长度与来源。
                Some(
                    json!({
                        "source": "qr_login",
                        "cookieLength": cookie.chars().count(),
                    })
                    .to_string(),
                ),
            )
            .await?;
        }
    }

    web_ok(json!({
        "status": status,
        "message": poll.message,
        "accountName": serde_json::Value::Null,
    }))
}

/// `POST /admin/integrations/bilibili/logout` — 清除 B 站登录态。
pub async fn bilibili_logout(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
) -> WebResult {
    ctx.require_admin()?;
    state.service.update_bili_cookie(None).await?;
    crate::secrets::clear_persisted_bili_secret(state.service.store()).await?;
    let actor = ctx.actor();
    push_audit(
        &state,
        &actor,
        AUDIT_BILIBILI_LOGOUT,
        ENTITY_BILIBILI,
        Some(ENTITY_BILIBILI_ID.to_owned()),
        None,
        Some(json!({ "loggedOut": true }).to_string()),
    )
    .await?;
    web_ok(json!({ "loggedOut": true }))
}

// ===========================================================================
// 公告
// ===========================================================================

/// `GET /admin/announcements` — 管理端公告列表（含草稿与已归档）。
pub async fn list_announcements(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Query(query): Query<PageQuery>,
) -> WebResult {
    ctx.require_admin()?;
    let (limit, offset) = page_params(query.limit, query.offset);
    // user_id = None：管理端不关心「我读没读」；include_unpublished = true：草稿也要看。
    let (items, total) = state
        .service
        .store()
        .list_announcements(None, true, limit, offset)
        .await?;
    web_page(items, total, limit, offset)
}

/// `POST /admin/announcements` — 新建公告（默认草稿，`pinned` 缺省 false）。
pub async fn create_announcement(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Json(body): Json<AnnouncementBody>,
) -> WebResult {
    ctx.require_admin()?;
    let title = required_field(body.title, "title")?;
    let content = required_field(body.body, "body")?;
    let actor = ctx.actor();
    let view = state
        .service
        .store()
        .create_announcement(
            &title,
            &content,
            body.pinned.unwrap_or(false),
            &actor,
            &state.web.audit,
        )
        .await?;
    web_ok(view)
}

/// `PATCH /admin/announcements/{announcement_id}` — 局部更新。
///
/// 审计由 store 的 `update_announcement` 在事务内写入：白名单里没有
/// `announcement.update`，A4 把「登录态变更」统一记为 `announcement.publish`
/// （`set_announcement_status` 的 `archived` 分支才记 `announcement.withdraw`，
/// `delete_announcement` 也复用 `announcement.withdraw`）。本模块不重复埋点，
/// 否则同一动作会在链上出现两条互相矛盾的口径。
pub async fn update_announcement(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(announcement_id): Path<i64>,
    Json(body): Json<AnnouncementBody>,
) -> WebResult {
    ctx.require_admin()?;
    let title = non_empty(body.title);
    let content = non_empty(body.body);
    if title.is_none() && content.is_none() && body.pinned.is_none() {
        return Err(WebError::validation("至少提供 title / body / pinned 之一"));
    }
    let actor = ctx.actor();
    let view = state
        .service
        .store()
        .update_announcement(
            announcement_id,
            title.as_deref(),
            content.as_deref(),
            body.pinned,
            &actor,
            &state.web.audit,
        )
        .await?;
    web_ok(view)
}

/// `DELETE /admin/announcements/{announcement_id}` — 删除公告。
pub async fn delete_announcement(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(announcement_id): Path<i64>,
) -> WebResult {
    ctx.require_admin()?;
    let actor = ctx.actor();
    let deleted = state
        .service
        .store()
        .delete_announcement(announcement_id, &actor, &state.web.audit)
        .await?;
    if !deleted {
        return Err(domain_error(
            ERR_ANNOUNCEMENT_NOT_FOUND,
            "公告不存在或不可删除",
        ));
    }
    web_ok(json!({ "deleted": true }))
}

/// `POST /admin/announcements/{announcement_id}/publish` — 发布。
pub async fn publish_announcement(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(announcement_id): Path<i64>,
) -> WebResult {
    ctx.require_admin()?;
    let actor = ctx.actor();
    let view = state
        .service
        .store()
        .set_announcement_status(
            announcement_id,
            ANNOUNCEMENT_PUBLISHED,
            &actor,
            &state.web.audit,
        )
        .await?;
    web_ok(view)
}

/// `POST /admin/announcements/{announcement_id}/withdraw` — 撤回（归档，不再对用户可见）。
pub async fn withdraw_announcement(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(announcement_id): Path<i64>,
) -> WebResult {
    ctx.require_admin()?;
    let actor = ctx.actor();
    let view = state
        .service
        .store()
        .set_announcement_status(
            announcement_id,
            ANNOUNCEMENT_ARCHIVED,
            &actor,
            &state.web.audit,
        )
        .await?;
    web_ok(view)
}

// ===========================================================================
// 反馈工单
// ===========================================================================

/// `GET /admin/feedback?status&limit&offset` — 全站反馈工单（含回复）。
pub async fn list_feedback(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Query(query): Query<FeedbackListQuery>,
) -> WebResult {
    ctx.require_admin()?;
    let (limit, offset) = page_params(query.limit, query.offset);
    let filter = FeedbackFilter {
        status: non_empty(query.status).filter(|status| is_valid_feedback_status(status)),
        user_id: None,
    };
    let (items, total) = state
        .service
        .store()
        .list_feedback_tickets(&filter, limit, offset)
        .await?;
    web_page(items, total, limit, offset)
}

/// `GET /admin/feedback/{ticket_id}` — 工单详情（带完整回复串）。
pub async fn get_feedback(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(ticket_id): Path<i64>,
) -> WebResult {
    ctx.require_admin()?;
    let view = state
        .service
        .store()
        .feedback_ticket_view(ticket_id)
        .await?
        .ok_or_else(|| domain_error(ERR_TICKET_NOT_FOUND, "反馈工单不存在"))?;
    web_ok(view)
}

/// `POST /admin/feedback/{ticket_id}/replies` — 管理员回复（`new` 自动推进为 `in_progress`）。
pub async fn reply_feedback(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(ticket_id): Path<i64>,
    Json(body): Json<ReplyBody>,
) -> WebResult {
    ctx.require_admin()?;
    let content = required_field(Some(body.body), "body")?;
    let actor = ctx.actor();
    let reply = state
        .service
        .store()
        .add_feedback_reply(
            ticket_id,
            ctx.user.id,
            &content,
            FEEDBACK_IS_ADMIN,
            &actor,
            &state.web.audit,
        )
        .await?;
    web_ok(reply)
}

/// `POST /admin/feedback/{ticket_id}/status` — 改工单状态。
pub async fn set_feedback_status(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(ticket_id): Path<i64>,
    Json(body): Json<FeedbackStatusBody>,
) -> WebResult {
    ctx.require_admin()?;
    let status = body.status.trim().to_owned();
    if !is_valid_feedback_status(&status) {
        return Err(WebError::validation(
            "工单状态只能是 new / in_progress / resolved / rejected",
        ));
    }
    let actor = ctx.actor();
    let view = state
        .service
        .store()
        .set_feedback_status(ticket_id, &status, &actor, &state.web.audit)
        .await?;
    web_ok(view)
}

// ===========================================================================
// 审计链
// ===========================================================================

/// `GET /admin/audit?action&actorUserId&entityType&entityId&streamerId&beforeSeq&limit`
/// — 审计浏览。
///
/// 游标是 `beforeSeq`（按 `chain_seq` 倒序翻页，比 offset 稳定：审计链只追加）。
/// 这里刻意**不**给读取动作额外埋点：审计链的价值在于「不被读者污染」，
/// 高频浏览若逐条写入反而让链本身失去可核查性（导出 / 校验才记 `audit.*`）。
pub async fn list_audit(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Query(query): Query<AuditListQuery>,
) -> WebResult {
    ctx.require_admin()?;
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let filter = AuditFilter {
        action: non_empty(query.action),
        actor_user_id: query.actor_user_id,
        entity_type: non_empty(query.entity_type),
        entity_id: non_empty(query.entity_id),
        streamer_id: query.streamer_id,
        before_seq: query.before_seq,
    };
    let events = state
        .service
        .store()
        .list_audit_events(&filter, limit)
        .await?;
    web_ok(events)
}

/// `GET /admin/audit/verify?fromSeq&toSeq` — 重算并校验哈希链。
pub async fn verify_audit(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Query(query): Query<AuditVerifyQuery>,
) -> WebResult {
    ctx.require_admin()?;
    let from_seq = query.from_seq.unwrap_or(1).max(0);
    let verification = state
        .service
        .store()
        .verify_audit_chain(&state.web.audit, from_seq, query.to_seq)
        .await?;
    web_ok(json!({
        "ok": verification.ok,
        "checked": verification.checked,
        "fromSeq": verification.from_seq,
        "toSeq": verification.to_seq,
        "firstBadSeq": verification.first_bad_seq,
    }))
}

/// `POST /admin/audit/checkpoint` — 给当前链头打一个 HMAC 检查点。
///
/// 签名口径（契约 §3.3）：`canonical = "{chain_seq}|{event_hash}|{created_at}"`，
/// `signature = hash(prev = AUDIT_GENESIS_HASH, canonical)`，密钥是 `state.web.audit`。
///
/// 一个必须说清楚的实现约束：`create_audit_checkpoint(audit, signature)` 在**它自己的
/// BEGIN IMMEDIATE 里**读链头并生成检查点 `created_at`，调用方拿到签名对象之前无法得知
/// 这两个值。因此这里的签名材料取「读取到的链头事件自身的 `(chain_seq, event_hash,
/// created_at)`」——即 HMAC 绑定的是**那一条链头事件**，而不是检查点行的落库时间。
/// 校验方只需按 `chain_seq` 读回该事件即可复算，语义上是更强的承诺（签名不依赖时钟）。
///
/// 并发窗口处理：读头与落库之间若有新事件追加，store 会把检查点挂到更新的链头上，
/// 此时签名与链头就不再对应。这里落库后回读比对，不一致就重读重签（审计链只追加，
/// 多写一行无害），最多 3 轮；仍不一致则在响应里显式标注 `signatureMatchesHead: false`，
/// 让运维能看到链路繁忙而不是拿到一个「看起来成功」的假检查点。
pub async fn create_audit_checkpoint(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
) -> WebResult {
    ctx.require_admin()?;
    let store = state.service.store();
    let head_filter = AuditFilter {
        action: None,
        actor_user_id: None,
        entity_type: None,
        entity_id: None,
        streamer_id: None,
        before_seq: None,
    };

    let mut attempt = 0;
    loop {
        attempt += 1;
        let head = store.list_audit_events(&head_filter, 1).await?;
        let (head_seq, head_hash, head_created_at) = match head.first() {
            Some(event) => (
                event.chain_seq,
                event.event_hash.clone(),
                event.created_at.clone(),
            ),
            // 空链：对创世哈希与当前时刻签名，检查点自身成为第一条链上证据。
            None => (0, AUDIT_GENESIS_HASH.to_owned(), now_rfc3339()),
        };
        let canonical = format!("{head_seq}|{head_hash}|{head_created_at}");
        let signature = state.web.audit.hash(AUDIT_GENESIS_HASH, &canonical);

        let checkpoint = store
            .create_audit_checkpoint(&state.web.audit, &signature)
            .await?;
        let matched = checkpoint.chain_seq == head_seq && checkpoint.event_hash == head_hash;
        if matched || attempt >= 3 {
            return web_ok(json!({
                "chainSeq": checkpoint.chain_seq,
                "eventHash": checkpoint.event_hash,
                "keyId": checkpoint.key_id,
                "createdAt": checkpoint.created_at,
                "signature": checkpoint.signature,
                "canonical": canonical,
                "headSeq": head_seq,
                "signatureMatchesHead": matched,
            }));
        }
    }
}

// ===========================================================================
// 单元测试（不触库：只覆盖本模块常量与解析口径）
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// 本模块手写的审计动作必须在白名单内，防止拼写漂移把 500 留到运行时。
    #[test]
    fn audit_action_literals_are_whitelisted() {
        for action in [
            AUDIT_USER_DISABLE,
            AUDIT_USER_RESTORE,
            AUDIT_USER_DELETE,
            AUDIT_USER_ANONYMIZE,
            AUDIT_USER_ROLE_CHANGE,
            AUDIT_AI_CREDENTIAL_TEST,
            AUDIT_BILIBILI_LOGIN,
            AUDIT_BILIBILI_LOGOUT,
            AUDIT_AUTH_SESSION_REVOKE,
            AUDIT_AUTH_FORCE_LOGOUT,
        ] {
            assert!(is_known_audit_action(action), "未登记的审计动作: {action}");
        }
    }

    /// AI 凭据的 AAD 与契约逐字一致：改动会让历史密文全部解不开。
    #[test]
    fn ai_credential_aad_matches_contract() {
        assert_eq!(
            AI_CREDENTIAL_AAD,
            b"oshical:server-secret:ai-credential:v1".as_slice()
        );
    }

    /// `includeHidden` 的宽松解析：前端可能传 true/1/yes/on，也可能干脆不带。
    #[test]
    fn include_hidden_flag_parsing() {
        let cases = [
            ("true", true),
            ("1", true),
            ("YES", true),
            ("on", true),
            ("false", false),
            ("0", false),
            ("", false),
        ];
        for (raw, expected) in cases {
            let query = CatalogListQuery {
                include_hidden: Some(raw.to_owned()),
            };
            assert_eq!(query.include_hidden(), expected, "raw = {raw}");
        }
        let absent = CatalogListQuery {
            include_hidden: None,
        };
        assert!(!absent.include_hidden());
    }

    /// 空串与纯空白不能变成 SQL 过滤条件（否则会把整个列表筛空）。
    #[test]
    fn blank_values_are_dropped() {
        assert_eq!(non_empty(Some("   ".to_owned())), None);
        assert_eq!(non_empty(None), None);
        assert_eq!(
            non_empty(Some(" admin ".to_owned())),
            Some("admin".to_owned())
        );
        assert!(required_field(Some("  ".to_owned()), "role").is_err());
        assert_eq!(
            required_field(Some(" admin ".to_owned()), "role").unwrap(),
            "admin"
        );
    }
}
