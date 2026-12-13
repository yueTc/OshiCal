//! 会话中间件与请求上下文。
//!
//! 所有 `/api/web/v1/*` 的「已登录」路由都挂 `require_web_session`：
//!
//! 1. 从 `__Host-oshical_sid` Cookie 取令牌，用 `AUTH_PEPPER` 做 HMAC 后查库；
//! 2. 校验会话未撤销、未过期，账号状态为 `active`；
//! 3. 不安全方法（POST/PUT/PATCH/DELETE）校验 `X-CSRF-Token`（双提交）；
//! 4. 校验 `Origin`/`Referer` 与 `OSHICAL_PUBLIC_ORIGIN` 同源；
//! 5. 可选 `X-Device-Id` 落 `web_devices`，用于幂等键与设备管理；
//! 6. 把 `WebSessionContext` 注入请求扩展，供 handler 用 `Extension<WebSessionContext>` 取。
//!
//! 失败一律返回 §9.5 的稳定错误码，不区分「会话不存在」与「会话过期」的细节。

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method};
use axum::middleware::Next;
use axum::response::Response;
use oshical_core::web::password::{
    fingerprint, generate_token, hash_token, verify_token_hash, TOKEN_CONTEXT_CSRF,
    TOKEN_CONTEXT_IP, TOKEN_CONTEXT_SESSION, TOKEN_CONTEXT_USER_AGENT,
};
use oshical_core::web::{
    is_valid_device_id, now_rfc3339, sha256_hex, WebActor, WebSessionRecord, WebUserRecord,
    ROLE_ADMIN, USER_STATUS_ACTIVE,
};

use crate::web::error::WebError;
use crate::web::WebRuntime;
use crate::AppState;

pub const CSRF_HEADER: &str = "x-csrf-token";
pub const DEVICE_HEADER: &str = "x-device-id";
pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// 已认证的 Web 会话上下文。
#[derive(Debug, Clone)]
pub struct WebSessionContext {
    pub user: WebUserRecord,
    pub session: WebSessionRecord,
    pub permission_version: i64,
    pub device_id: Option<String>,
    pub ip_hash: Option<String>,
    pub user_agent_hash: Option<String>,
    pub request_id: String,
}

impl WebSessionContext {
    pub fn actor(&self) -> WebActor {
        WebActor {
            user_id: self.user.id,
            device_id: self.device_id.clone(),
            role: self.user.role.clone(),
            ip_hash: self.ip_hash.clone(),
            request_id: Some(self.request_id.clone()),
        }
    }

    pub fn is_admin(&self) -> bool {
        self.user.role == ROLE_ADMIN
    }

    pub fn require_admin(&self) -> Result<(), WebError> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(WebError::permission_denied())
        }
    }

    pub fn device_id(&self) -> Result<&str, WebError> {
        self.device_id.as_deref().ok_or_else(|| {
            WebError::bad_request(
                oshical_core::web::ERR_DEVICE_NOT_FOUND,
                "缺少 X-Device-Id 请求头",
            )
        })
    }
}

/// 计算请求指纹（用于幂等回执），参数按固定顺序拼接后做 SHA-256。
pub fn hash_request(parts: &[&str]) -> String {
    sha256_hex(parts.join("\u{1f}").as_bytes())
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn request_id(headers: &HeaderMap) -> String {
    header_str(headers, REQUEST_ID_HEADER)
        .filter(|value| value.len() <= 64)
        .map(str::to_owned)
        .unwrap_or_else(|| generate_token(12))
}

fn client_ip_hash(runtime: &WebRuntime, headers: &HeaderMap) -> Option<String> {
    let raw = header_str(headers, "x-forwarded-for")
        .or_else(|| header_str(headers, "x-real-ip"))
        .unwrap_or_default();
    let client = raw.split(',').next().unwrap_or_default().trim();
    if client.is_empty() {
        return None;
    }
    Some(fingerprint(&runtime.pepper, TOKEN_CONTEXT_IP, client))
}

fn client_agent_hash(runtime: &WebRuntime, headers: &HeaderMap) -> Option<String> {
    let agent = header_str(headers, header::USER_AGENT.as_str()).unwrap_or_default();
    if agent.is_empty() {
        return None;
    }
    Some(fingerprint(
        &runtime.pepper,
        TOKEN_CONTEXT_USER_AGENT,
        agent,
    ))
}

/// 校验 `Origin`/`Referer` 与 `OSHICAL_PUBLIC_ORIGIN`（或额外允许的源）同源。
///
/// 公开出来是给 WebSocket 升级用的：`/ws` 是 GET，同样是「不安全」的跨站向量
/// （跨站页面可以发起带 Cookie 的 WebSocket 握手），必须独立校验。
pub fn origin_allowed(runtime: &WebRuntime, headers: &HeaderMap) -> bool {
    let expected = runtime
        .config
        .public_origin
        .trim_end_matches('/')
        .to_owned();
    let candidate = header_str(headers, header::ORIGIN.as_str())
        .or_else(|| header_str(headers, header::REFERER.as_str()));
    let Some(candidate) = candidate else {
        // 同源 GET 与命令行调试通常不带 Origin，交给 Cookie 校验兜底。
        return true;
    };
    let candidate = candidate.trim_end_matches('/');
    if candidate == expected || candidate.starts_with(&format!("{expected}/")) {
        return true;
    }
    runtime
        .config
        .extra_origins
        .iter()
        .any(|origin| candidate.starts_with(origin.trim_end_matches('/')))
}

fn is_expired(expires_at: &str) -> bool {
    match chrono::DateTime::parse_from_rfc3339(expires_at) {
        Ok(parsed) => parsed <= chrono::Utc::now(),
        Err(_) => true,
    }
}

/// 会话中间件。
pub async fn require_web_session(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, WebError> {
    let runtime = state.web.clone();
    let store = state.service.store();
    let headers = request.headers().clone();
    let method = request.method().clone();

    if method != Method::GET && method != Method::HEAD && !origin_allowed(&runtime, &headers) {
        return Err(WebError::origin_invalid());
    }

    let token = runtime
        .cookies
        .session_token(&headers)
        .ok_or_else(WebError::session_required)?;
    let token_hash = hash_token(&runtime.pepper, TOKEN_CONTEXT_SESSION, &token);

    let (session, user) = store
        .web_session_by_token(&token_hash)
        .await?
        .ok_or_else(WebError::session_expired)?;

    if session.revoked_at.is_some() || is_expired(&session.expires_at) {
        return Err(WebError::session_expired());
    }
    if user.status != USER_STATUS_ACTIVE {
        return Err(WebError::forbidden(
            oshical_core::web::ERR_PERMISSION_DENIED,
            "账号已被停用",
        ));
    }

    if method != Method::GET && method != Method::HEAD {
        let csrf = header_str(&headers, CSRF_HEADER).unwrap_or_default();
        if !verify_token_hash(
            &session.csrf_hash,
            &runtime.pepper,
            TOKEN_CONTEXT_CSRF,
            csrf,
        ) {
            return Err(WebError::csrf_invalid());
        }
    }

    let device_id = header_str(&headers, DEVICE_HEADER)
        .filter(|value| is_valid_device_id(value))
        .map(str::to_owned);
    let ip_hash = client_ip_hash(&runtime, &headers);
    let user_agent_hash = client_agent_hash(&runtime, &headers);

    let _ = store.touch_web_session_if_stale(session.id, 300).await;

    if let Some(device) = device_id.as_deref() {
        let now = now_rfc3339();
        let _ = store
            .upsert_web_device(&oshical_core::web::NewWebDevice {
                user_id: user.id,
                device_id: device.to_owned(),
                name: header_str(&headers, "x-device-name")
                    .unwrap_or("Web 浏览器")
                    .to_owned(),
                platform: header_str(&headers, "x-device-platform")
                    .unwrap_or("web")
                    .to_owned(),
                app_version: header_str(&headers, "x-app-version")
                    .unwrap_or("web")
                    .to_owned(),
                last_seen_at: now.clone(),
                created_at: now,
            })
            .await;
    }

    let permission_version = store.web_permission_version().await.unwrap_or(1);
    let context = WebSessionContext {
        user,
        session,
        permission_version,
        device_id,
        ip_hash,
        user_agent_hash,
        request_id: request_id(&headers),
    };

    request.extensions_mut().insert(context);
    Ok(next.run(request).await)
}
