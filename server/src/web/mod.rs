//! 多用户网页端（`/api/web/v1/*`）。
//!
//! 模块分工：
//!
//! | 模块 | 职责 |
//! | --- | --- |
//! | `config` | 部署相关开关（同源地址、Cookie、验证码、发信、审计密钥） |
//! | `error` | `WebError` / `web_ok` / 错误码 → HTTP 映射 |
//! | `cookies` | 会话 Cookie 的读写与属性 |
//! | `session` | 会话中间件、CSRF、`WebSessionContext` |
//! | `access` | 主播级授权判定（能否管理某主播 / 某日程） |
//! | `captcha` | Cloudflare Turnstile 服务端校验 |
//! | `email` | 事务性邮件发送（Resend / 关闭） |
//! | `auth` | 注册、登录、找回口令、会话、设备、首个管理员 |
//! | `api_user` | 用户端：目录、订阅、日程、申请、公告、通知、反馈、同步 |
//! | `api_admin` | 管理员端：用户、目录、维护员、审核、AI、B 站、公告、反馈、审计 |
//! | `ws` | WebSocket 推送（变更流 + 权限版本 + 会话失效） |
//!
//! 路由装配集中在本文件，处理器实现分散在各模块；新增路由必须同时改
//! 本文件的 `router()` 与 `docs/24-web-implementation-contract.md` 的路由表。

pub mod access;
pub mod api_admin;
pub mod api_user;
pub mod auth;
pub mod captcha;
pub mod config;
pub mod cookies;
pub mod email;
pub mod error;
pub mod session;
pub mod ws;

use std::sync::Arc;

use axum::routing::{delete, get, patch, post};
use axum::{middleware, Router};
use oshical_core::web::AuditKey;

pub use config::WebConfig;
pub use cookies::CookieSettings;
pub use error::{page_params, web_ok, web_page, WebError, WebResult};
pub use session::WebSessionContext;

use crate::AppState;

/// Web 端运行时依赖，挂在 `AppState.web` 上。
///
/// 刻意与 `AppState` 的既有字段分开：旧 `/api/*` 只看 `api_token`，
/// 新接口只看 Cookie 会话，两者的命周期与测试构造可以独立演进。
#[derive(Clone)]
pub struct WebRuntime {
    pub config: Arc<WebConfig>,
    pub cookies: CookieSettings,
    /// 审计哈希链的 HMAC 密钥。
    pub audit: Arc<AuditKey>,
    /// 令牌 / 验证码 / 指纹的 HMAC 密钥。
    pub pepper: Arc<Vec<u8>>,
    pub captcha: captcha::Captcha,
    pub mailer: email::Mailer,
}

impl WebRuntime {
    /// 由配置装配运行时。
    ///
    /// 审计密钥与令牌 pepper 由调用方从环境变量派生：同一个数据库必须配同一套密钥，
    /// 否则既有会话校验不过、审计链也校验不过 —— 这是刻意的「密钥即身份」语义。
    pub fn build(config: WebConfig, audit: AuditKey, pepper: Vec<u8>) -> Self {
        let cookies = CookieSettings::new(
            &config.public_origin,
            None,
            config.session_ttl_hours.saturating_mul(3600),
        );
        let captcha = captcha::Captcha::from_config(&config.captcha);
        let mailer = email::Mailer::from_config(&config.email);
        Self {
            config: Arc::new(config),
            cookies,
            audit: Arc::new(audit),
            pepper: Arc::new(pepper),
            captcha,
            mailer,
        }
    }

    pub fn session_ttl_hours(&self) -> i64 {
        self.config.session_ttl_hours
    }

    pub fn email_daily_limit(&self) -> i64 {
        self.config.email_daily_limit
    }
}

/// 组装 `/api/web/v1` 子路由。
///
/// 公共认证路由不挂会话中间件；其余全部经过 `require_web_session`，
/// 管理员权限在各自 handler 里用 `ctx.require_admin()` 二次校验
/// （路由层不做角色区分，避免「忘记挂管理员守卫」的静默越权）。
pub fn router(state: AppState) -> Router<AppState> {
    let public = Router::new()
        .route("/auth-config", get(auth::auth_config))
        .route("/register/request-code", post(auth::register_request_code))
        .route("/register/complete", post(auth::register_complete))
        .route("/login", post(auth::login))
        .route("/password/forgot", post(auth::password_forgot))
        .route("/password/reset", post(auth::password_reset))
        .route("/setup/status", get(auth::setup_status))
        .route("/setup/admin", post(auth::setup_admin));

    let authed = Router::new()
        // 账号与会话
        .route("/auth/me", get(auth::me).patch(auth::update_me))
        .route("/auth/password", post(auth::change_password))
        .route("/auth/sessions", get(auth::list_sessions))
        .route("/auth/sessions/{session_id}", delete(auth::revoke_session))
        .route("/logout", post(auth::logout))
        .route("/me/devices", get(auth::list_devices))
        .route("/me/devices/{device_id}", delete(auth::revoke_device))
        // 目录与订阅
        .route("/catalog", get(api_user::list_catalog))
        .route(
            "/subscriptions",
            get(api_user::list_subscriptions).post(api_user::add_subscription),
        )
        .route(
            "/subscriptions/{streamer_id}",
            patch(api_user::update_subscription).delete(api_user::remove_subscription),
        )
        // 日程
        .route(
            "/schedules",
            get(api_user::list_schedules).post(api_user::create_schedule),
        )
        .route(
            "/schedules/{schedule_id}",
            patch(api_user::update_schedule).delete(api_user::delete_schedule),
        )
        // 主播申请
        .route(
            "/streamer-applications",
            get(api_user::list_applications).post(api_user::create_application),
        )
        .route(
            "/streamer-applications/{application_id}",
            get(api_user::get_application),
        )
        .route(
            "/streamer-applications/{application_id}/supplement",
            post(api_user::supplement_application),
        )
        .route(
            "/streamer-applications/{application_id}/cancel",
            post(api_user::cancel_application),
        )
        // 公告与通知
        .route("/announcements", get(api_user::list_announcements))
        .route(
            "/announcements/{announcement_id}/read",
            post(api_user::read_announcement),
        )
        .route(
            "/announcements/read-all",
            post(api_user::read_all_announcements),
        )
        .route("/me/notifications", get(api_user::list_notifications))
        .route(
            "/me/notifications/{notification_id}/read",
            post(api_user::read_notification),
        )
        .route(
            "/me/notifications/read-all",
            post(api_user::read_all_notifications),
        )
        // 反馈
        .route(
            "/feedback",
            get(api_user::list_feedback).post(api_user::create_feedback),
        )
        .route("/feedback/{ticket_id}", get(api_user::get_feedback))
        .route(
            "/feedback/{ticket_id}/replies",
            post(api_user::reply_feedback),
        )
        // 个人页
        .route("/me/activity", get(api_user::list_activity))
        .route(
            "/me/managed-streamers",
            get(api_user::list_managed_streamers),
        )
        // 同步
        .route("/sync/bootstrap", get(api_user::sync_bootstrap))
        .route("/sync/changes", get(api_user::sync_changes))
        .route("/sync/mutations", post(api_user::sync_mutations))
        .route("/sync/ack", post(api_user::sync_ack))
        // 推送
        .route("/ws", get(ws::web_socket))
        // 管理端：用户
        .route("/admin/users", get(api_admin::list_users))
        .route("/admin/users/{user_id}", get(api_admin::get_user))
        .route(
            "/admin/users/{user_id}/disable",
            post(api_admin::disable_user),
        )
        .route(
            "/admin/users/{user_id}/restore",
            post(api_admin::restore_user),
        )
        .route(
            "/admin/users/{user_id}/delete",
            post(api_admin::delete_user),
        )
        .route(
            "/admin/users/{user_id}/role",
            post(api_admin::set_user_role),
        )
        .route(
            "/admin/users/{user_id}/sessions/revoke",
            post(api_admin::revoke_user_sessions),
        )
        // 管理端：目录与维护员
        .route(
            "/admin/bilibili/search",
            get(api_admin::search_bilibili_accounts),
        )
        .route(
            "/admin/catalog",
            get(api_admin::list_catalog).post(api_admin::create_catalog_entry),
        )
        .route(
            "/admin/catalog/{streamer_id}",
            patch(api_admin::update_catalog_entry),
        )
        .route(
            "/admin/streamers/{streamer_id}/managers",
            get(api_admin::list_managers).post(api_admin::grant_manager),
        )
        .route(
            "/admin/streamers/{streamer_id}/managers/{user_id}",
            delete(api_admin::revoke_manager),
        )
        // 管理端：主播申请审核
        .route(
            "/admin/streamer-applications",
            get(api_admin::list_applications),
        )
        .route(
            "/admin/streamer-applications/{application_id}/approve",
            post(api_admin::approve_application),
        )
        .route(
            "/admin/streamer-applications/{application_id}/reject",
            post(api_admin::reject_application),
        )
        .route(
            "/admin/streamer-applications/{application_id}/request-info",
            post(api_admin::request_application_info),
        )
        // 管理端：AI 凭据
        .route(
            "/admin/ai-credentials",
            get(api_admin::list_ai_credentials).post(api_admin::create_ai_credential),
        )
        .route(
            "/admin/ai-credentials/{credential_id}",
            patch(api_admin::update_ai_credential).delete(api_admin::delete_ai_credential),
        )
        .route(
            "/admin/ai-credentials/{credential_id}/test",
            post(api_admin::test_ai_credential),
        )
        // 管理端：B 站集成
        .route(
            "/admin/integrations/bilibili",
            get(api_admin::bilibili_status),
        )
        .route(
            "/admin/integrations/bilibili/qr",
            post(api_admin::bilibili_qr_create),
        )
        .route(
            "/admin/integrations/bilibili/qr/{qrcode_key}",
            get(api_admin::bilibili_qr_poll),
        )
        .route(
            "/admin/integrations/bilibili/logout",
            post(api_admin::bilibili_logout),
        )
        // 管理端：公告
        .route(
            "/admin/announcements",
            get(api_admin::list_announcements).post(api_admin::create_announcement),
        )
        .route(
            "/admin/announcements/{announcement_id}",
            patch(api_admin::update_announcement).delete(api_admin::delete_announcement),
        )
        .route(
            "/admin/announcements/{announcement_id}/publish",
            post(api_admin::publish_announcement),
        )
        .route(
            "/admin/announcements/{announcement_id}/withdraw",
            post(api_admin::withdraw_announcement),
        )
        // 管理端：反馈
        .route("/admin/feedback", get(api_admin::list_feedback))
        .route("/admin/feedback/{ticket_id}", get(api_admin::get_feedback))
        .route(
            "/admin/feedback/{ticket_id}/replies",
            post(api_admin::reply_feedback),
        )
        .route(
            "/admin/feedback/{ticket_id}/status",
            post(api_admin::set_feedback_status),
        )
        // 管理端：审计
        .route("/admin/audit", get(api_admin::list_audit))
        .route("/admin/audit/verify", get(api_admin::verify_audit))
        .route(
            "/admin/audit/checkpoint",
            post(api_admin::create_audit_checkpoint),
        )
        .route_layer(middleware::from_fn_with_state(
            state,
            session::require_web_session,
        ));

    public.merge(authed)
}
