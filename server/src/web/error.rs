//! Web API 的错误类型与响应封装。
//!
//! 与既有 `/api/*` 的 `ApiError` 保持同一响应形状：
//!
//! ```json
//! {"ok":false,"error":{"code":"AUTH_SESSION_EXPIRED","message":"登录状态已失效"}}
//! ```
//!
//! 差异在于：Web 端错误一律映射到设计文档 §9.5 的稳定错误码，
//! 且 404 不做枚举泄漏（资源不存在与无权访问统一返回 404）。

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use oshical_core::web as webcore;
use oshical_core::AppError;
use serde::Serialize;
use serde_json::{json, Value};

pub type WebResult = Result<Json<Value>, WebError>;

#[derive(Debug, Clone)]
pub struct WebError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
}

impl WebError {
    pub fn new(status: StatusCode, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn bad_request(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    pub fn unauthorized(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, code, message)
    }

    pub fn forbidden(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, code, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "NOT_FOUND", message)
    }

    pub fn conflict(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    pub fn too_many(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, code, message)
    }

    pub fn unavailable(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, code, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL_ERROR", message)
    }

    pub fn validation(message: impl Into<String>) -> Self {
        Self::bad_request("VALIDATION_FAILED", message)
    }

    pub fn permission_denied() -> Self {
        Self::forbidden(webcore::ERR_PERMISSION_DENIED, "没有该操作的权限")
    }

    pub fn session_required() -> Self {
        Self::unauthorized(webcore::ERR_SESSION_REQUIRED, "请先登录")
    }

    pub fn session_expired() -> Self {
        Self::unauthorized(
            webcore::ERR_AUTH_SESSION_EXPIRED,
            "登录状态已失效，请重新登录",
        )
    }

    pub fn csrf_invalid() -> Self {
        Self::forbidden(webcore::ERR_CSRF_INVALID, "CSRF 校验失败，请刷新页面重试")
    }

    pub fn origin_invalid() -> Self {
        Self::forbidden(webcore::ERR_ORIGIN_INVALID, "请求来源不被信任")
    }
}

impl std::fmt::Display for WebError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} ({}): {}",
            self.code, self.status, self.message
        )
    }
}

impl std::error::Error for WebError {}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        let body = json!({
            "ok": false,
            "error": { "code": self.code, "message": self.message }
        });
        (self.status, Json(body)).into_response()
    }
}

impl From<AppError> for WebError {
    fn from(error: AppError) -> Self {
        match &error {
            AppError::Validation(message) => WebError::validation(message.clone()),
            AppError::NotFound(message) => WebError::not_found(message.clone()),
            AppError::Unauthorized => WebError::session_expired(),
            AppError::NotConfigured(message) => {
                WebError::unavailable("NOT_CONFIGURED", message.clone())
            }
            AppError::External { code, message } => map_domain_code(code, message),
            _ => {
                tracing::error!(error = %error, "web 请求处理失败");
                WebError::internal("服务器内部错误")
            }
        }
    }
}

/// 领域错误码 → HTTP 状态码。
///
/// store 层用 `AppError::External { code, message }` 抛出的稳定码在这里落地，
/// 保证「同一语义在客户端永远是同一个码 + 同一个状态」。
fn map_domain_code(code: &str, message: &str) -> WebError {
    let status = match code {
        webcore::ERR_AUTH_INVALID_CREDENTIALS
        | webcore::ERR_SESSION_REQUIRED
        | webcore::ERR_AUTH_SESSION_EXPIRED => StatusCode::UNAUTHORIZED,
        webcore::ERR_PERMISSION_DENIED
        | webcore::ERR_CSRF_INVALID
        | webcore::ERR_ORIGIN_INVALID => StatusCode::FORBIDDEN,
        webcore::ERR_USER_NOT_FOUND
        | webcore::ERR_TICKET_NOT_FOUND
        | webcore::ERR_ANNOUNCEMENT_NOT_FOUND
        | webcore::ERR_AI_CREDENTIAL_NOT_FOUND
        | webcore::ERR_DEVICE_NOT_FOUND => StatusCode::NOT_FOUND,
        webcore::ERR_EMAIL_TAKEN
        | webcore::ERR_MUTATION_CONFLICT
        | webcore::ERR_REVISION_CONFLICT
        | webcore::ERR_APPLICATION_DUPLICATE
        | webcore::ERR_STREAMER_ALREADY_CATALOGED
        | webcore::ERR_APPLICATION_INVALID_STATE
        | webcore::ERR_INVALID_STATE
        | webcore::ERR_LAST_ADMIN
        | webcore::ERR_SETUP_CLOSED
        | webcore::ERR_SELF_PROTECTED => StatusCode::CONFLICT,
        webcore::ERR_AUTH_RATE_LIMITED | webcore::ERR_FEEDBACK_RATE_LIMITED => {
            StatusCode::TOO_MANY_REQUESTS
        }
        webcore::ERR_CAPTCHA_INVALID
        | webcore::ERR_AUTH_CODE_INVALID
        | webcore::ERR_CAPTCHA_UNAVAILABLE
        | webcore::ERR_AI_CREDENTIAL_NOT_CONFIGURED
        | webcore::ERR_AI_CREDENTIAL_TEST_FAILED
        | webcore::ERR_DISPLAY_NAME_INVALID
        | webcore::ERR_PASSWORD_TOO_WEAK
        | webcore::ERR_STREAMER_NOT_AVAILABLE => StatusCode::BAD_REQUEST,
        webcore::ERR_AUTH_CODE_EXPIRED => StatusCode::BAD_REQUEST,
        webcore::ERR_EMAIL_UNAVAILABLE => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::BAD_REQUEST,
    };
    WebError::new(status, code, message)
}

/// 成功响应。
pub fn web_ok<T: Serialize>(data: T) -> WebResult {
    Ok(Json(json!({ "ok": true, "data": data })))
}

/// 分页响应：`{"items": [...], "total": n, "limit": l, "offset": o}`。
pub fn web_page<T: Serialize>(items: T, total: i64, limit: i64, offset: i64) -> WebResult {
    Ok(Json(json!({
        "ok": true,
        "data": { "items": items, "total": total, "limit": limit, "offset": offset }
    })))
}

/// 统一分页参数解析：默认 20，上限 100。
pub fn page_params(limit: Option<i64>, offset: Option<i64>) -> (i64, i64) {
    let limit = limit.unwrap_or(20).clamp(1, 100);
    let offset = offset.unwrap_or(0).max(0);
    (limit, offset)
}
