//! 身份与账号：注册、登录、找回口令、会话、设备、首个管理员。
//!
//! 职责：`/api/web/v1` 的公共认证链路（`auth-config`、注册、登录、找回口令、
//! 初始化管理员）与已登录自助链路（`me`、改口令、会话列表、设备列表、登出）。
//!
//! 事务边界：本模块**只编排**，不写 SQL。所有持久化都走 `SqliteStore` 的冻结方法；
//! 审计走 `append_audit_event`（A3），通知走 `append_user_notification`。
//! 唯一的外部副作用是发信（`Mailer`）与人机校验（`Captcha`），两者失败都按 503 报错。
//!
//! 安全要点：
//!
//! - 登录、注册验证码、找回口令都不泄漏「邮箱是否已注册」：账号不存在时仍做等价
//!   哈希开销，找回口令仍返回成功形状；
//! - 会话令牌与 CSRF 令牌只存 HMAC，明文仅在响应体下发一次（CSRF 可经 `me` 轮换）；
//! - 验证码限流三层：同邮箱 60 秒、同邮箱每日 10 次、同 IP 每日 30 次；
//! - 首个管理员创建后不可重放（`setup_closed`），令牌比较走常量时间；
//! - 普通用户操作别人的会话/设备一律 404，不区分「不存在」与「没权限」。

use axum::extract::{Extension, Path, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use oshical_core::web::password::{
    fingerprint, generate_otp, generate_token, hash_password, hash_token, verify_password,
    verify_token_hash, TOKEN_CONTEXT_CODE, TOKEN_CONTEXT_CSRF, TOKEN_CONTEXT_IP,
    TOKEN_CONTEXT_SESSION, TOKEN_CONTEXT_USER_AGENT,
};
use oshical_core::web::schema::SETTING_REGISTRATION_ENABLED;
use oshical_core::web::{
    is_valid_device_id, normalize_email, now_rfc3339, redact_email, sha256_hex, validate_password,
    AuditEventInput, AuthCodeRecord, NewAuthCode, NewNotification, NewWebDevice, NewWebSession,
    NewWebUser, PublicAuthConfig, SetupStatus, WebActor, WebSessionView, WebUserRecord,
    WebUserView, CODE_PURPOSE_REGISTER, CODE_PURPOSE_RESET, ERR_AUTH_CODE_EXPIRED,
    ERR_AUTH_CODE_INVALID, ERR_AUTH_INVALID_CREDENTIALS, ERR_AUTH_RATE_LIMITED,
    ERR_DISPLAY_NAME_INVALID, ERR_EMAIL_TAKEN, ERR_PASSWORD_TOO_WEAK, ERR_PERMISSION_DENIED,
    ERR_SETUP_CLOSED, NOTIFICATION_ACCOUNT_SECURITY, ROLE_ADMIN, ROLE_USER, USER_STATUS_ACTIVE,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use subtle::ConstantTimeEq;

use crate::web::captcha::{PROVIDER_NONE, PROVIDER_TURNSTILE};
use crate::web::email::{code_mail, password_changed_mail};
use crate::web::error::{web_ok, WebError, WebResult};
use crate::web::session::{WebSessionContext, DEVICE_HEADER, REQUEST_ID_HEADER};
use crate::web::WebRuntime;
use crate::AppState;

// ---------------------------------------------------------------------------
// 策略常量
// ---------------------------------------------------------------------------

/// 注册验证码有效期（分钟）：设计文档 §9.2 与 §12.2。
pub const REGISTER_CODE_TTL_MINUTES: i64 = 10;
/// 找回口令验证码有效期（分钟）：设计文档 §10.2 给 15 分钟（契约 §4.3 写 10，
/// 按契约 §7 兜底「以设计文档为准」）。
pub const RESET_CODE_TTL_MINUTES: i64 = 15;
/// 单个验证码最多尝试次数。
pub const CODE_MAX_ATTEMPTS: i64 = 5;
/// 同邮箱再次索取验证码的最小间隔（秒）。
pub const CODE_RESEND_COOLDOWN_SECONDS: i64 = 60;
/// 同邮箱每日验证码上限。
pub const CODE_DAILY_EMAIL_LIMIT: i64 = 10;
/// 同 IP 每日验证码上限。
pub const CODE_DAILY_IP_LIMIT: i64 = 30;
/// 连续登录失败达到该次数即锁定。
pub const LOGIN_MAX_FAILURES: i64 = 5;
/// 登录锁定时长（秒）。
pub const LOGIN_LOCK_SECONDS: i64 = 900;
/// 口令长度下限（字符）：`validate_password` 同口径。
pub const PASSWORD_MIN_LENGTH: usize = 12;
/// 口令长度上限（字符）。
pub const PASSWORD_MAX_LENGTH: usize = 128;
/// 显示名最大字符数。
pub const DISPLAY_NAME_MAX_CHARS: usize = 32;
/// 取不到真实 IP 时的固定占位（绝不落空串，避免所有无 IP 请求共用一个空键）。
pub const UNKNOWN_IP: &str = "unknown";
/// 防时序枚举用的固定假口令。
const DUMMY_PASSWORD: &str = "oshical-dummy-password-for-timing-only";
/// 自动轮换 CSRF 令牌使用的响应头。
const CSRF_ROTATE_HEADER: &str = "x-csrf-token";

// ---------------------------------------------------------------------------
// 请求 / 响应体
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterRequestCodeRequest {
    pub email: String,
    #[serde(default)]
    pub captcha_token: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterCompleteRequest {
    pub email: String,
    pub code: String,
    pub password: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub captcha_token: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub captcha_token: Option<String>,
    #[serde(default)]
    pub device_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordForgotRequest {
    pub email: String,
    #[serde(default)]
    pub captcha_token: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordResetRequest {
    pub email: String,
    pub code: String,
    pub password: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupAdminRequest {
    pub token: String,
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateMeRequest {
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

/// 设备视图（与 `web_devices` 行同形，camelCase 下发）。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub app_version: String,
    pub last_seen_at: String,
    pub last_ack_seq: i64,
    pub revoked_at: Option<String>,
}

// ---------------------------------------------------------------------------
// 公共认证
// ---------------------------------------------------------------------------

/// `GET /auth-config`：前端启动时拿公开认证配置。
pub async fn auth_config(State(state): State<AppState>) -> WebResult {
    let site_key = state.web.captcha.widget_site_key();
    let captcha_provider = if site_key.is_some() {
        PROVIDER_TURNSTILE.to_owned()
    } else {
        PROVIDER_NONE.to_owned()
    };

    web_ok(PublicAuthConfig {
        captcha_provider,
        captcha_site_key: site_key,
        registration_enabled: registration_open(&state).await?,
        password_min_length: PASSWORD_MIN_LENGTH,
        password_max_length: PASSWORD_MAX_LENGTH,
        setup_open: setup_is_open(&state).await?,
        server_time: now_rfc3339(),
    })
}

/// `POST /register/request-code`：索取注册验证码。
pub async fn register_request_code(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<RegisterRequestCodeRequest>,
) -> WebResult {
    let (raw_email, email) = parse_email(&body.email)?;
    state
        .web
        .captcha
        .verify(
            body.captcha_token.as_deref().unwrap_or_default(),
            client_ip(&headers).as_deref(),
        )
        .await?;
    ensure_registration_open(&state).await?;

    let ip_hash = request_ip_hash(&state.web, &headers);
    enforce_code_rate_limit(&state, &email, CODE_PURPOSE_REGISTER, &ip_hash).await?;

    // 邮箱已注册时不发信、不下发验证码，但仍返回成功形状：不泄漏账号存在性。
    if state
        .service
        .store()
        .web_user_by_email(&email)
        .await?
        .is_some()
    {
        tracing::info!(
            email = %redact_email(&email),
            "注册验证码请求命中已注册邮箱，按不泄漏策略静默返回"
        );
        return web_ok(json!({
            "sent": true,
            "retryAfterSeconds": CODE_RESEND_COOLDOWN_SECONDS,
        }));
    }

    let store = state.service.store();
    store
        .invalidate_auth_codes(&email, CODE_PURPOSE_REGISTER)
        .await?;
    let code = generate_otp();
    let now = Utc::now();
    store
        .create_auth_code(&NewAuthCode {
            email: email.clone(),
            purpose: CODE_PURPOSE_REGISTER.to_owned(),
            code_hash: hash_token(state.web.pepper.as_slice(), TOKEN_CONTEXT_CODE, &code),
            expires_at: (now + Duration::minutes(REGISTER_CODE_TTL_MINUTES)).to_rfc3339(),
            request_ip_hash: Some(ip_hash),
            created_at: now.to_rfc3339(),
        })
        .await?;
    state
        .web
        .mailer
        .send(code_mail(
            &raw_email,
            &code,
            CODE_PURPOSE_REGISTER,
            REGISTER_CODE_TTL_MINUTES,
        ))
        .await?;

    web_ok(json!({
        "sent": true,
        "retryAfterSeconds": CODE_RESEND_COOLDOWN_SECONDS,
    }))
}

/// `POST /register/complete`：校验验证码、建号并直接建立会话。
pub async fn register_complete(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<RegisterCompleteRequest>,
) -> Result<Response, WebError> {
    let (raw_email, email) = parse_email(&body.email)?;
    // 注册完成阶段 captchaToken 可选：索取验证码时已经校验过一次，此处只在
    // 客户端再次提交时校验（不强制，避免前端二次渲染 widget）。
    if let Some(token) = body
        .captcha_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        state
            .web
            .captcha
            .verify(token, client_ip(&headers).as_deref())
            .await?;
    }
    ensure_registration_open(&state).await?;

    let display_name = ensure_display_name(body.display_name.as_deref(), &email)?;
    validate_password(&body.password).map_err(password_policy_error)?;
    consume_code(&state, &email, CODE_PURPOSE_REGISTER, &body.code).await?;

    if state
        .service
        .store()
        .web_user_by_email(&email)
        .await?
        .is_some()
    {
        return Err(WebError::conflict(
            ERR_EMAIL_TAKEN,
            "该邮箱已完成注册，请直接登录",
        ));
    }

    let password_hash = hash_password_async(body.password.clone()).await?;
    let now = now_rfc3339();
    let user = state
        .service
        .store()
        .create_web_user(&NewWebUser {
            email: raw_email,
            email_normalized: email.clone(),
            display_name,
            password_hash,
            role: ROLE_USER.to_owned(),
            status: USER_STATUS_ACTIVE.to_owned(),
            email_verified_at: Some(now.clone()),
            created_at: now.clone(),
            updated_at: now,
        })
        .await?;

    let ip_hash = Some(request_ip_hash(&state.web, &headers));
    let actor = anonymous_actor(&user, &headers, ip_hash);
    let mut input = actor.audit_input("auth.register", "user", Some(user.id.to_string()));
    input.after_json = Some(json!({ "role": user.role }).to_string());
    write_audit(&state, input).await;

    let issued = issue_session(&state, &user, &headers).await?;
    session_response(issued)
}

/// `POST /login`：口令登录，成功即开会话。
pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Result<Response, WebError> {
    let (_raw_email, email) = parse_email(&body.email)?;
    state
        .web
        .captcha
        .verify(
            body.captcha_token.as_deref().unwrap_or_default(),
            client_ip(&headers).as_deref(),
        )
        .await?;

    let store = state.service.store();
    let user = store.web_user_by_email(&email).await?;
    let Some(user) = user else {
        // 防时序枚举：账号不存在时仍走一次等价的 Argon2id 开销。
        let _ = hash_password_async(DUMMY_PASSWORD.to_owned()).await;
        tracing::info!(email = %redact_email(&email), "登录失败：账号不存在");
        return Err(invalid_credentials());
    };

    if is_locked(&user, Utc::now()) {
        return Err(WebError::too_many(
            ERR_AUTH_RATE_LIMITED,
            "登录失败次数过多，请稍后再试",
        ));
    }

    if !verify_password_async(user.password_hash.clone(), body.password.clone()).await {
        let failure = store
            .record_web_login_failure(user.id, LOGIN_MAX_FAILURES, LOGIN_LOCK_SECONDS)
            .await?;
        tracing::info!(
            user_id = user.id,
            failed_count = failure.failed_count,
            "登录失败：口令不正确"
        );
        return Err(invalid_credentials());
    }

    // 停用判定放在口令校验之后：只有真正知道口令的人才会得到「已停用」，
    // 枚举者拿不到账号状态，与注册 / 找回口令的「不泄漏」口径一致。
    if user.status != USER_STATUS_ACTIVE {
        tracing::info!(user_id = user.id, "登录失败：账号已被停用");
        return Err(WebError::forbidden(
            ERR_PERMISSION_DENIED,
            "账号已被停用，请联系管理员",
        ));
    }

    store.reset_web_login_failures(user.id).await?;
    let ip_hash = request_ip_hash(&state.web, &headers);
    store
        .record_web_login_success(user.id, Some(ip_hash.as_str()))
        .await?;

    if let Some(device_id) = body
        .device_id
        .as_deref()
        .map(str::trim)
        .filter(|value| is_valid_device_id(value))
    {
        let now = now_rfc3339();
        store
            .upsert_web_device(&NewWebDevice {
                user_id: user.id,
                device_id: device_id.to_owned(),
                name: header_value(&headers, "x-device-name")
                    .unwrap_or("Web 浏览器")
                    .to_owned(),
                platform: header_value(&headers, "x-device-platform")
                    .unwrap_or("web")
                    .to_owned(),
                app_version: header_value(&headers, "x-app-version")
                    .unwrap_or("web")
                    .to_owned(),
                last_seen_at: now.clone(),
                created_at: now,
            })
            .await?;
    }

    let actor = anonymous_actor(&user, &headers, Some(ip_hash));
    write_audit(
        &state,
        actor.audit_input("auth.login", "user", Some(user.id.to_string())),
    )
    .await;

    let issued = issue_session(&state, &user, &headers).await?;
    session_response(issued)
}

/// `POST /password/forgot`：索取口令重置验证码。
pub async fn password_forgot(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<PasswordForgotRequest>,
) -> WebResult {
    let (raw_email, email) = parse_email(&body.email)?;
    state
        .web
        .captcha
        .verify(
            body.captcha_token.as_deref().unwrap_or_default(),
            client_ip(&headers).as_deref(),
        )
        .await?;

    let ip_hash = request_ip_hash(&state.web, &headers);
    enforce_code_rate_limit(&state, &email, CODE_PURPOSE_RESET, &ip_hash).await?;

    let store = state.service.store();
    let user = store.web_user_by_email(&email).await?;
    // 账号不存在或已停用：一律返回成功形状，不发信（不泄漏账号状态）。
    let Some(user) = user.filter(|record| record.status == USER_STATUS_ACTIVE) else {
        tracing::info!(
            email = %redact_email(&email),
            "口令重置请求未命中可用账号，按不泄漏策略静默返回"
        );
        return web_ok(json!({
            "sent": true,
            "retryAfterSeconds": CODE_RESEND_COOLDOWN_SECONDS,
        }));
    };

    store
        .invalidate_auth_codes(&email, CODE_PURPOSE_RESET)
        .await?;
    let code = generate_otp();
    let now = Utc::now();
    store
        .create_auth_code(&NewAuthCode {
            email: email.clone(),
            purpose: CODE_PURPOSE_RESET.to_owned(),
            code_hash: hash_token(state.web.pepper.as_slice(), TOKEN_CONTEXT_CODE, &code),
            expires_at: (now + Duration::minutes(RESET_CODE_TTL_MINUTES)).to_rfc3339(),
            request_ip_hash: Some(ip_hash),
            created_at: now.to_rfc3339(),
        })
        .await?;
    state
        .web
        .mailer
        .send(code_mail(
            &raw_email,
            &code,
            CODE_PURPOSE_RESET,
            RESET_CODE_TTL_MINUTES,
        ))
        .await?;
    tracing::info!(user_id = user.id, "已下发口令重置验证码");

    web_ok(json!({
        "sent": true,
        "retryAfterSeconds": CODE_RESEND_COOLDOWN_SECONDS,
    }))
}

/// `POST /password/reset`：验证码换口令，并踢掉全部旧会话。
pub async fn password_reset(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<PasswordResetRequest>,
) -> WebResult {
    let (raw_email, email) = parse_email(&body.email)?;
    validate_password(&body.password).map_err(password_policy_error)?;
    consume_code(&state, &email, CODE_PURPOSE_RESET, &body.code).await?;

    let store = state.service.store();
    let Some(user) = store.web_user_by_email(&email).await? else {
        return Err(WebError::bad_request(
            ERR_AUTH_CODE_INVALID,
            "验证码不正确或已失效",
        ));
    };
    if user.status != USER_STATUS_ACTIVE {
        return Err(WebError::forbidden(
            ERR_PERMISSION_DENIED,
            "账号已被停用，请联系管理员",
        ));
    }

    let password_hash = hash_password_async(body.password.clone()).await?;
    store.set_web_user_password(user.id, &password_hash).await?;
    let revoked = store.revoke_web_user_sessions(user.id, None).await?;

    let actor = anonymous_actor(&user, &headers, Some(request_ip_hash(&state.web, &headers)));
    let mut input = actor.audit_input("auth.password_reset", "user", Some(user.id.to_string()));
    input.after_json = Some(json!({ "revoked_sessions": revoked }).to_string());
    write_audit(&state, input).await;

    // 安全通知：邮件失败不回滚口令修改，只记日志。
    if let Err(error) = state
        .web
        .mailer
        .send(password_changed_mail(&raw_email, &user.display_name))
        .await
    {
        tracing::warn!(user_id = user.id, code = %error.code, "口令变更通知邮件发送失败");
    }

    web_ok(json!({ "reset": true }))
}

/// `GET /setup/status`：初始化入口状态。
pub async fn setup_status(State(state): State<AppState>) -> WebResult {
    let store = state.service.store();
    let admin_exists = store.admin_user_count().await? > 0;
    let closed = store.setup_closed().await?;

    web_ok(SetupStatus {
        setup_open: !closed && !admin_exists,
        admin_exists,
        token_configured: state.web.config.setup_token.is_some(),
        server_time: now_rfc3339(),
    })
}

/// `POST /setup/admin`：创建首个管理员，成功后永久关闭初始化入口。
pub async fn setup_admin(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<SetupAdminRequest>,
) -> Result<Response, WebError> {
    let store = state.service.store();
    if store.setup_closed().await? {
        return Err(setup_closed());
    }
    if store.admin_user_count().await? > 0 {
        // 自愈：库里已有管理员就立即关闭入口，避免历史数据留下开放窗口。
        store.close_setup().await?;
        return Err(setup_closed());
    }

    let Some(expected) = state.web.config.setup_token.clone() else {
        return Err(WebError::unavailable(
            "NOT_CONFIGURED",
            "未配置 OSHICAL_ADMIN_SETUP_TOKEN，无法创建首个管理员",
        ));
    };
    if !constant_time_text_eq(&body.token, &expected) {
        tracing::warn!("首个管理员初始化令牌不匹配");
        return Err(WebError::forbidden(
            ERR_PERMISSION_DENIED,
            "初始化令牌不正确",
        ));
    }

    let (raw_email, email) = parse_email(&body.email)?;
    let display_name = ensure_display_name(body.display_name.as_deref(), &email)?;
    validate_password(&body.password).map_err(password_policy_error)?;

    if store.web_user_by_email(&email).await?.is_some() {
        return Err(WebError::conflict(
            ERR_EMAIL_TAKEN,
            "该邮箱已完成注册，无法用于初始化管理员",
        ));
    }

    let password_hash = hash_password_async(body.password.clone()).await?;
    let now = now_rfc3339();
    let user = store
        .create_web_user(&NewWebUser {
            email: raw_email,
            email_normalized: email,
            display_name,
            password_hash,
            role: ROLE_ADMIN.to_owned(),
            status: USER_STATUS_ACTIVE.to_owned(),
            email_verified_at: Some(now.clone()),
            created_at: now.clone(),
            updated_at: now,
        })
        .await?;
    store.close_setup().await?;

    let actor = anonymous_actor(&user, &headers, Some(request_ip_hash(&state.web, &headers)));
    let mut input = actor.audit_input("admin.setup", "user", Some(user.id.to_string()));
    input.after_json = Some(json!({ "role": ROLE_ADMIN }).to_string());
    write_audit(&state, input).await;

    let issued = issue_session(&state, &user, &headers).await?;
    session_response(issued)
}

// ---------------------------------------------------------------------------
// 已登录自助链路
// ---------------------------------------------------------------------------

/// `POST /logout`：撤销当前会话并清 Cookie。
pub async fn logout(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
) -> Result<Response, WebError> {
    let _ = state
        .service
        .store()
        .revoke_web_session(ctx.session.id)
        .await?;
    let input = ctx
        .actor()
        .audit_input("auth.logout", "session", Some(ctx.session.id.to_string()));
    write_audit(&state, input).await;

    let mut response = ok_response(json!({ "loggedOut": true }))?;
    add_header(
        &mut response,
        header::SET_COOKIE,
        &state.web.cookies.clear_header(),
    )?;
    Ok(response)
}

/// `GET /auth/me`：当前会话视图，并轮换下发 CSRF 令牌。
///
/// 令牌明文不落库，刷新页面后前端拿不到 CSRF，因此这里每次读取都轮换一次并把
/// 新明文放进 `X-CSRF-Token` 响应头（同时更新会话行里的 `csrf_hash`）。
pub async fn me(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
) -> Result<Response, WebError> {
    let csrf = rotate_csrf(&state, ctx.session.id).await?;
    let mut response = ok_response(json!(session_view(&ctx, String::new())))?;
    add_header(
        &mut response,
        HeaderName::from_static(CSRF_ROTATE_HEADER),
        &csrf,
    )?;
    Ok(response)
}

/// `PATCH /auth/me`：改显示名。
pub async fn update_me(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Json(body): Json<UpdateMeRequest>,
) -> WebResult {
    let candidate = body
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let Some(candidate) = candidate else {
        return Err(WebError::bad_request(
            ERR_DISPLAY_NAME_INVALID,
            "显示名不能为空",
        ));
    };
    let display_name = ensure_display_name(Some(candidate), &ctx.user.email)?;

    let user = state
        .service
        .store()
        .update_web_user_display_name(ctx.user.id, &display_name)
        .await?;
    web_ok(WebUserView::from_record(&user))
}

/// `POST /auth/password`：改口令，撤销其它会话并通知账号安全。
pub async fn change_password(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Json(body): Json<ChangePasswordRequest>,
) -> WebResult {
    if !verify_password_async(
        ctx.user.password_hash.clone(),
        body.current_password.clone(),
    )
    .await
    {
        tracing::info!(user_id = ctx.user.id, "改口令失败：当前口令不正确");
        return Err(WebError::unauthorized(
            ERR_AUTH_INVALID_CREDENTIALS,
            "当前口令不正确",
        ));
    }
    validate_password(&body.new_password).map_err(password_policy_error)?;

    let store = state.service.store();
    let password_hash = hash_password_async(body.new_password.clone()).await?;
    store
        .set_web_user_password(ctx.user.id, &password_hash)
        .await?;
    let revoked = store
        .revoke_web_user_sessions(ctx.user.id, Some(ctx.session.id))
        .await?;

    notify(
        &state,
        NewNotification {
            user_id: ctx.user.id,
            kind: NOTIFICATION_ACCOUNT_SECURITY.to_owned(),
            title: "口令已变更".to_owned(),
            body: format!(
                "你的 OshiCal 账号口令刚刚在网页端被修改，其它 {revoked} 个登录会话已退出。如非本人操作，请立即使用「找回口令」重置。"
            ),
            related_type: None,
            related_id: None,
            dedupe_key: format!("password-changed:{}", now_rfc3339()),
            created_at: now_rfc3339(),
            expires_at: None,
        },
    )
    .await;

    let mut input =
        ctx.actor()
            .audit_input("auth.password_reset", "user", Some(ctx.user.id.to_string()));
    input.after_json = Some(json!({ "revoked_sessions": revoked }).to_string());
    write_audit(&state, input).await;

    if let Err(error) = state
        .web
        .mailer
        .send(password_changed_mail(
            &ctx.user.email,
            &ctx.user.display_name,
        ))
        .await
    {
        tracing::warn!(user_id = ctx.user.id, code = %error.code, "口令变更通知邮件发送失败");
    }

    web_ok(json!({ "changed": true }))
}

/// `GET /auth/sessions`：当前用户全部有效会话（CSRF 明文不下发）。
pub async fn list_sessions(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
) -> WebResult {
    let records = state.service.store().list_web_sessions(ctx.user.id).await?;
    let now = Utc::now();
    let mut items: Vec<WebSessionView> = records
        .into_iter()
        .filter(|record| record.revoked_at.is_none())
        .filter(|record| match parse_time(&record.expires_at) {
            Some(expires_at) => expires_at > now,
            None => false,
        })
        .map(|record| WebSessionView {
            session_id: record.id,
            user: WebUserView::from_record(&ctx.user),
            csrf_token: String::new(),
            permission_version: ctx.permission_version,
            expires_at: record.expires_at,
        })
        .collect();
    // 新会话在前，便于前端高亮「当前设备」。
    items.sort_by_key(|item| std::cmp::Reverse(item.session_id));

    web_ok(items)
}

/// `DELETE /auth/sessions/{session_id}`：撤销自己的某个会话。
pub async fn revoke_session(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(session_id): Path<i64>,
) -> WebResult {
    let store = state.service.store();
    let Some(session) = store.web_session_by_id(session_id).await? else {
        return Err(session_not_found());
    };
    if session.user_id != ctx.user.id {
        return Err(session_not_found());
    }
    store.revoke_web_session(session.id).await?;

    let input = ctx.actor().audit_input(
        "auth.session_revoke",
        "session",
        Some(session.id.to_string()),
    );
    write_audit(&state, input).await;

    web_ok(json!({ "revoked": true }))
}

/// `GET /me/devices`：当前用户设备列表（含已撤销，前端据此展示）。
pub async fn list_devices(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
) -> WebResult {
    let records = state.service.store().list_web_devices(ctx.user.id).await?;
    let items: Vec<DeviceView> = records
        .into_iter()
        .map(|record| DeviceView {
            device_id: record.device_id,
            name: record.name,
            platform: record.platform,
            app_version: record.app_version,
            last_seen_at: record.last_seen_at,
            last_ack_seq: record.last_ack_seq,
            revoked_at: record.revoked_at,
        })
        .collect();

    web_ok(items)
}

/// `DELETE /me/devices/{device_id}`：撤销自己的某个设备。
pub async fn revoke_device(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    Path(device_id): Path<String>,
) -> WebResult {
    let revoked = state
        .service
        .store()
        .revoke_web_device(ctx.user.id, &device_id)
        .await?;
    if !revoked {
        return Err(WebError::not_found("资源不存在"));
    }

    web_ok(json!({ "revoked": true }))
}

// ---------------------------------------------------------------------------
// 内部助手
// ---------------------------------------------------------------------------

/// 已签发会话：Cookie 明文 + 对外视图。
struct IssuedSession {
    cookie: String,
    view: WebSessionView,
}

/// 校验并规范化邮箱：返回（原样 trim 后用于展示/存库，规范化后用于查询与哈希）。
fn parse_email(raw: &str) -> Result<(String, String), WebError> {
    let trimmed = raw.trim();
    let normalized =
        normalize_email(trimmed).ok_or_else(|| WebError::validation("邮箱格式不正确"))?;
    Ok((trimmed.to_owned(), normalized))
}

/// 口令策略错误：统一映射为 400 `PASSWORD_TOO_WEAK`。
fn password_policy_error(message: String) -> WebError {
    WebError::bad_request(ERR_PASSWORD_TOO_WEAK, message)
}

/// 登录凭证错误：登录失败、账号不存在共用同一条消息。
fn invalid_credentials() -> WebError {
    WebError::unauthorized(ERR_AUTH_INVALID_CREDENTIALS, "邮箱或口令不正确")
}

/// 会话/设备不属于自己或不存在。
fn session_not_found() -> WebError {
    WebError::not_found("资源不存在")
}

/// 初始化入口已关闭。
fn setup_closed() -> WebError {
    WebError::conflict(ERR_SETUP_CLOSED, "首个管理员已创建，初始化入口已关闭")
}

fn is_locked(user: &WebUserRecord, now: DateTime<Utc>) -> bool {
    match user.locked_until.as_deref() {
        Some(locked_until) => parse_time(locked_until).map(|at| at > now).unwrap_or(false),
        None => false,
    }
}

fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

fn truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// 显示名：缺省取邮箱本地部分；1–32 字符且不含控制字符。
fn ensure_display_name(raw: Option<&str>, email: &str) -> Result<String, WebError> {
    let candidate = raw.map(str::trim).filter(|value| !value.is_empty());
    let name = match candidate {
        Some(value) => value.to_owned(),
        None => email
            .split('@')
            .next()
            .filter(|value| !value.is_empty())
            .unwrap_or("用户")
            .to_owned(),
    };
    let length = name.chars().count();
    if length == 0 || length > DISPLAY_NAME_MAX_CHARS || name.chars().any(char::is_control) {
        return Err(WebError::bad_request(
            ERR_DISPLAY_NAME_INVALID,
            format!("显示名需为 1–{DISPLAY_NAME_MAX_CHARS} 个字符，且不能包含控制字符"),
        ));
    }
    Ok(name)
}

/// 常量时间比较 setup 令牌：先各自做 SHA-256 归一到定长，再逐字节比较，
/// 这样既隐藏长度差异，也避免 `subtle` 在长度不等时短路。
fn constant_time_text_eq(candidate: &str, expected: &str) -> bool {
    let left = sha256_hex(candidate.trim().as_bytes());
    let right = sha256_hex(expected.trim().as_bytes());
    left.as_bytes().ct_eq(right.as_bytes()).into()
}

fn header_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// 客户端 IP：取 `X-Forwarded-For` 第一段，退化到 `X-Real-IP`。
fn client_ip(headers: &HeaderMap) -> Option<String> {
    if let Some(forwarded) = header_value(headers, "x-forwarded-for") {
        if let Some(first) = forwarded.split(',').next() {
            let first = first.trim();
            if !first.is_empty() {
                return Some(first.to_owned());
            }
        }
    }
    header_value(headers, "x-real-ip").map(str::to_owned)
}

/// IP 指纹：不落明文 IP，取不到时用固定串 `unknown`。
fn request_ip_hash(runtime: &WebRuntime, headers: &HeaderMap) -> String {
    match client_ip(headers) {
        Some(ip) => fingerprint(runtime.pepper.as_slice(), TOKEN_CONTEXT_IP, &ip),
        None => UNKNOWN_IP.to_owned(),
    }
}

fn anonymous_actor(user: &WebUserRecord, headers: &HeaderMap, ip_hash: Option<String>) -> WebActor {
    let mut actor = WebActor::new(user.id, user.role.clone());
    actor.ip_hash = ip_hash;
    actor.request_id = header_value(headers, REQUEST_ID_HEADER).map(str::to_owned);
    actor.device_id = header_value(headers, DEVICE_HEADER)
        .filter(|value| is_valid_device_id(value))
        .map(str::to_owned);
    actor
}

/// 注册是否开放：部署开关（`WebConfig.registration_enabled`）与运行时设置同时为真。
async fn registration_open(state: &AppState) -> Result<bool, WebError> {
    if !state.web.config.registration_enabled {
        return Ok(false);
    }
    let setting = state
        .service
        .store()
        .web_setting(SETTING_REGISTRATION_ENABLED)
        .await?;
    Ok(match setting {
        Some(value) => truthy(&value),
        None => true,
    })
}

async fn ensure_registration_open(state: &AppState) -> Result<(), WebError> {
    if registration_open(state).await? {
        return Ok(());
    }
    Err(WebError::forbidden(ERR_PERMISSION_DENIED, "注册暂未开放"))
}

/// 初始化入口是否开放：未关闭且尚无管理员。
async fn setup_is_open(state: &AppState) -> Result<bool, WebError> {
    let store = state.service.store();
    if store.setup_closed().await? {
        return Ok(false);
    }
    Ok(store.admin_user_count().await? == 0)
}

/// 验证码三层限流：同邮箱 60 秒、同邮箱每日 10 次、同 IP 每日 30 次。
async fn enforce_code_rate_limit(
    state: &AppState,
    email: &str,
    purpose: &str,
    ip_hash: &str,
) -> Result<(), WebError> {
    let store = state.service.store();

    if let Some(latest) = store.latest_auth_code(email, purpose).await? {
        if let Some(created_at) = parse_time(&latest.created_at) {
            let elapsed = Utc::now().signed_duration_since(created_at).num_seconds();
            if elapsed < CODE_RESEND_COOLDOWN_SECONDS {
                return Err(WebError::too_many(
                    ERR_AUTH_RATE_LIMITED,
                    "请求过于频繁，请稍后再试",
                ));
            }
        }
    }

    let since = (Utc::now() - Duration::hours(24)).to_rfc3339();
    let usage = store
        .count_auth_codes(purpose, email, Some(ip_hash), &since)
        .await?;
    if usage.email_count >= CODE_DAILY_EMAIL_LIMIT || usage.ip_count >= CODE_DAILY_IP_LIMIT {
        return Err(WebError::too_many(
            ERR_AUTH_RATE_LIMITED,
            "今日验证码请求次数已达上限，请明天再试",
        ));
    }

    Ok(())
}

/// 校验码状态判定（纯函数，便于测试）。
#[derive(Debug, PartialEq, Eq)]
enum CodeVerdict {
    Accept,
    Missing,
    Consumed,
    TooManyAttempts,
    Expired,
}

fn code_verdict(record: Option<&AuthCodeRecord>, now: DateTime<Utc>) -> CodeVerdict {
    let Some(record) = record else {
        return CodeVerdict::Missing;
    };
    if record.consumed_at.is_some() {
        return CodeVerdict::Consumed;
    }
    if record.attempt_count >= CODE_MAX_ATTEMPTS {
        return CodeVerdict::TooManyAttempts;
    }
    match parse_time(&record.expires_at) {
        Some(expires_at) if expires_at > now => CodeVerdict::Accept,
        _ => CodeVerdict::Expired,
    }
}

/// 校验并消费一枚验证码。尝试失败会累加 `attempt_count`，超限即作废。
async fn consume_code(
    state: &AppState,
    email: &str,
    purpose: &str,
    code: &str,
) -> Result<(), WebError> {
    let store = state.service.store();
    let record = store.latest_auth_code(email, purpose).await?;

    match code_verdict(record.as_ref(), Utc::now()) {
        CodeVerdict::Accept => {}
        CodeVerdict::Missing | CodeVerdict::Consumed => {
            return Err(WebError::bad_request(
                ERR_AUTH_CODE_INVALID,
                "验证码不正确或已失效",
            ));
        }
        CodeVerdict::TooManyAttempts => {
            return Err(WebError::bad_request(
                ERR_AUTH_CODE_INVALID,
                "验证码尝试次数过多，请重新获取",
            ));
        }
        CodeVerdict::Expired => {
            return Err(WebError::bad_request(
                ERR_AUTH_CODE_EXPIRED,
                "验证码已过期，请重新获取",
            ));
        }
    }

    let Some(record) = record else {
        return Err(WebError::bad_request(
            ERR_AUTH_CODE_INVALID,
            "验证码不正确或已失效",
        ));
    };

    if !verify_token_hash(
        &record.code_hash,
        state.web.pepper.as_slice(),
        TOKEN_CONTEXT_CODE,
        code.trim(),
    ) {
        // 累加失败次数；即使写入失败也按验证失败返回。
        if let Err(error) = store.increment_auth_code_attempt(record.id).await {
            tracing::warn!(error = %error, code_id = record.id, "验证码失败次数累加失败");
        }
        return Err(WebError::bad_request(
            ERR_AUTH_CODE_INVALID,
            "验证码不正确或已失效",
        ));
    }

    if !store.consume_auth_code(record.id).await? {
        return Err(WebError::bad_request(
            ERR_AUTH_CODE_INVALID,
            "验证码已被使用，请重新获取",
        ));
    }
    Ok(())
}

/// 创建会话：令牌只存哈希，CSRF 明文只在响应体里出现一次。
async fn issue_session(
    state: &AppState,
    user: &WebUserRecord,
    headers: &HeaderMap,
) -> Result<IssuedSession, WebError> {
    let runtime = state.web.clone();
    let store = state.service.store();

    let token = generate_token(32);
    let csrf = generate_token(32);
    let now = Utc::now();
    let expires_at = (now + Duration::hours(runtime.config.session_ttl_hours)).to_rfc3339();

    let ip_hash =
        client_ip(headers).map(|ip| fingerprint(runtime.pepper.as_slice(), TOKEN_CONTEXT_IP, &ip));
    let user_agent_hash = header_value(headers, header::USER_AGENT.as_str())
        .map(|agent| fingerprint(runtime.pepper.as_slice(), TOKEN_CONTEXT_USER_AGENT, agent));

    let session_id = store
        .create_web_session(&NewWebSession {
            user_id: user.id,
            token_hash: hash_token(runtime.pepper.as_slice(), TOKEN_CONTEXT_SESSION, &token),
            csrf_hash: hash_token(runtime.pepper.as_slice(), TOKEN_CONTEXT_CSRF, &csrf),
            created_at: now.to_rfc3339(),
            expires_at: expires_at.clone(),
            ip_hash,
            user_agent_hash,
        })
        .await?;

    Ok(IssuedSession {
        cookie: runtime.cookies.session_header(&token),
        view: WebSessionView {
            session_id,
            user: WebUserView::from_record(user),
            csrf_token: csrf,
            permission_version: store.web_permission_version().await?,
            expires_at,
        },
    })
}

/// 轮换 CSRF 令牌：把新令牌的哈希写回会话行。
///
/// 依赖 A1 在 `crates/core/src/store/web_auth.rs` 提供
/// `pub async fn update_web_session_csrf(&self, session_id: i64, csrf_hash: &str) -> AppResult<()>`
/// （本模块不写 SQL；若方法缺失需 lead/A1 补，见交付说明）。
async fn rotate_csrf(state: &AppState, session_id: i64) -> Result<String, WebError> {
    let csrf = generate_token(32);
    let csrf_hash = hash_token(state.web.pepper.as_slice(), TOKEN_CONTEXT_CSRF, &csrf);
    state
        .service
        .store()
        .update_web_session_csrf(session_id, &csrf_hash)
        .await?;
    Ok(csrf)
}

fn session_view(ctx: &WebSessionContext, csrf_token: String) -> WebSessionView {
    WebSessionView {
        session_id: ctx.session.id,
        user: WebUserView::from_record(&ctx.user),
        csrf_token,
        permission_version: ctx.permission_version,
        expires_at: ctx.session.expires_at.clone(),
    }
}

/// `{"ok":true,"data":…}` 并附 `Cache-Control: no-store`。
fn ok_response(data: Value) -> Result<Response, WebError> {
    let mut response = Json(json!({ "ok": true, "data": data })).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, private"),
    );
    Ok(response)
}

fn add_header(response: &mut Response, name: HeaderName, value: &str) -> Result<(), WebError> {
    let value = HeaderValue::from_str(value).map_err(|error| {
        tracing::error!(error = %error, header = %name, "响应头构造失败");
        WebError::internal("服务器内部错误")
    })?;
    response.headers_mut().insert(name, value);
    Ok(())
}

/// 会话响应：下发 Cookie + 会话视图。
fn session_response(issued: IssuedSession) -> Result<Response, WebError> {
    let mut response = ok_response(json!(issued.view))?;
    add_header(&mut response, header::SET_COOKIE, &issued.cookie)?;
    Ok(response)
}

/// 写审计：失败不阻塞业务，只记错误日志（审计链断裂由 A3 的校验接口兜底）。
async fn write_audit(state: &AppState, input: AuditEventInput) {
    if let Err(error) = state
        .service
        .store()
        .append_audit_event(state.web.audit.as_ref(), input)
        .await
    {
        tracing::error!(error = %error, "审计事件写入失败");
    }
}

/// 写站内通知：失败只记日志。
async fn notify(state: &AppState, notification: NewNotification) {
    let user_id = notification.user_id;
    if let Err(error) = state
        .service
        .store()
        .append_user_notification(&notification)
        .await
    {
        tracing::warn!(error = %error, user_id, "站内通知写入失败");
    }
}

/// Argon2id 哈希放线程池，避免阻塞 axum 的 reactor。
async fn hash_password_async(password: String) -> Result<String, WebError> {
    let hash = tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|error| {
            tracing::error!(error = %error, "口令哈希任务失败");
            WebError::internal("服务器内部错误")
        })?;
    hash.map_err(|error| {
        tracing::error!(error = %error, "口令哈希失败");
        WebError::validation("口令无法处理，请重试")
    })
}

async fn verify_password_async(password_hash: String, password: String) -> bool {
    tokio::task::spawn_blocking(move || verify_password(&password_hash, &password))
        .await
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code_record(
        expires_at: &str,
        attempt_count: i64,
        consumed_at: Option<&str>,
    ) -> AuthCodeRecord {
        AuthCodeRecord {
            id: 1,
            email: "user@example.com".to_owned(),
            purpose: CODE_PURPOSE_REGISTER.to_owned(),
            code_hash: "hash".to_owned(),
            expires_at: expires_at.to_owned(),
            attempt_count,
            consumed_at: consumed_at.map(str::to_owned),
            request_ip_hash: Some(UNKNOWN_IP.to_owned()),
            created_at: "2026-01-01T00:00:00+00:00".to_owned(),
        }
    }

    #[test]
    fn code_verdict_covers_every_state() {
        let now = DateTime::parse_from_rfc3339("2026-01-01T00:10:00+00:00")
            .expect("固定时间")
            .with_timezone(&Utc);

        assert_eq!(code_verdict(None, now), CodeVerdict::Missing);
        assert_eq!(
            code_verdict(
                Some(&code_record("2026-01-01T00:20:00+00:00", 0, None)),
                now
            ),
            CodeVerdict::Accept
        );
        assert_eq!(
            code_verdict(
                Some(&code_record(
                    "2026-01-01T00:20:00+00:00",
                    0,
                    Some("2026-01-01T00:05:00+00:00")
                )),
                now
            ),
            CodeVerdict::Consumed
        );
        assert_eq!(
            code_verdict(
                Some(&code_record(
                    "2026-01-01T00:20:00+00:00",
                    CODE_MAX_ATTEMPTS,
                    None
                )),
                now
            ),
            CodeVerdict::TooManyAttempts
        );
        assert_eq!(
            code_verdict(
                Some(&code_record("2026-01-01T00:05:00+00:00", 0, None)),
                now
            ),
            CodeVerdict::Expired
        );
        assert_eq!(
            code_verdict(Some(&code_record("not-a-time", 0, None)), now),
            CodeVerdict::Expired
        );
    }

    #[test]
    fn display_name_defaults_to_email_local_part() {
        assert_eq!(
            ensure_display_name(None, "kirito@example.com").expect("默认显示名"),
            "kirito"
        );
        assert_eq!(
            ensure_display_name(Some("   "), "asuna@example.com").expect("空白回退"),
            "asuna"
        );
        assert_eq!(
            ensure_display_name(Some("  亚丝娜 "), "asuna@example.com").expect("trim 后保留"),
            "亚丝娜"
        );
        let too_long = "名".repeat(DISPLAY_NAME_MAX_CHARS + 1);
        let error = ensure_display_name(Some(&too_long), "a@example.com").expect_err("超长");
        assert_eq!(error.code, ERR_DISPLAY_NAME_INVALID);
        let error =
            ensure_display_name(Some("bad\u{7}name"), "a@example.com").expect_err("控制字符");
        assert_eq!(error.code, ERR_DISPLAY_NAME_INVALID);
    }

    #[test]
    fn setup_token_comparison_is_constant_time_and_exact() {
        assert!(constant_time_text_eq("s3cret-token", "s3cret-token"));
        assert!(constant_time_text_eq("  s3cret-token  ", "s3cret-token"));
        assert!(!constant_time_text_eq("s3cret-token", "s3cret-toke"));
        assert!(!constant_time_text_eq("s3cret-token", "s3cret-token2"));
        assert!(!constant_time_text_eq("", "s3cret-token"));
    }

    #[test]
    fn email_parsing_rejects_invalid_addresses() {
        let (raw, normalized) = parse_email("  User@Example.COM ").expect("合法邮箱");
        assert_eq!(raw, "User@Example.COM");
        assert_eq!(normalized, "user@example.com");
        let error = parse_email("user@example").expect_err("非法邮箱");
        assert_eq!(error.code, "VALIDATION_FAILED");
    }

    #[test]
    fn truthy_accepts_common_enable_spellings() {
        for value in ["1", "true", "TRUE", " yes ", "on"] {
            assert!(truthy(value), "{value} 应视为开启");
        }
        for value in ["0", "false", "off", "", "no"] {
            assert!(!truthy(value), "{value} 应视为关闭");
        }
    }

    #[test]
    fn locked_users_are_detected() {
        let mut user = WebUserRecord {
            id: 1,
            email: "user@example.com".to_owned(),
            email_normalized: "user@example.com".to_owned(),
            display_name: "测试".to_owned(),
            password_hash: "hash".to_owned(),
            role: ROLE_USER.to_owned(),
            status: USER_STATUS_ACTIVE.to_owned(),
            email_verified_at: None,
            last_login_at: None,
            failed_login_count: 5,
            locked_until: None,
            disabled_at: None,
            deleted_at: None,
            anonymized_at: None,
            created_at: "2026-01-01T00:00:00+00:00".to_owned(),
            updated_at: "2026-01-01T00:00:00+00:00".to_owned(),
        };
        let now = Utc::now();
        assert!(!is_locked(&user, now));

        user.locked_until = Some((now + Duration::minutes(5)).to_rfc3339());
        assert!(is_locked(&user, now));

        user.locked_until = Some((now - Duration::minutes(5)).to_rfc3339());
        assert!(!is_locked(&user, now));

        user.locked_until = Some("garbage".to_owned());
        assert!(!is_locked(&user, now));
    }
}
