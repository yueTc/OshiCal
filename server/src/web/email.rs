//! 事务性邮件发送（Resend HTTP API / 关闭态）。
//!
//! 职责：把「发一封验证码 / 安全通知邮件」抽象成 `Mailer`，业务代码只见
//! `EmailMessage`，不直接依赖任何厂商 SDK；换 SMTP/SES 时只改本文件。
//!
//! 依赖：`reqwest`（Resend HTTP API）。事务边界：不读写数据库，纯外部调用。
//!
//! 失败口径：
//!
//! - 发送失败、非 2xx、缺少 API Key → `EMAIL_UNAVAILABLE`（503），
//!   让调用方明确告知「稍后重试」，绝不假装已发送；
//! - `Disabled`（本地调试）只用 `tracing::warn!` 记录收件人、主题与正文，
//!   不触网；此时正文里的验证码会进日志，这是「关闭发信」唯一的用途，
//!   生产必须配置 `OSHICAL_EMAIL_PROVIDER=resend` 与 API Key。

use axum::http::header::CONTENT_TYPE;
use oshical_core::web::{CODE_PURPOSE_REGISTER, CODE_PURPOSE_RESET, ERR_EMAIL_UNAVAILABLE};
use serde::Serialize;
use serde_json::{json, Value};
use std::time::Duration;

use crate::web::error::WebError;

/// 关闭发信（本地调试）。
pub const PROVIDER_NONE: &str = "none";
/// Resend HTTP API。
pub const PROVIDER_RESEND: &str = "resend";
/// Resend 发信端点。
pub const DEFAULT_API_URL: &str = "https://api.resend.com/emails";
pub const DEFAULT_FROM_NAME: &str = "OshiCal";
pub const DEFAULT_FROM_ADDRESS: &str = "no-reply@oshical.local";
/// 发信超时：注册链路等不起外部服务，超时即 503。
const SEND_TIMEOUT_SECS: u64 = 10;
/// 日志里截断第三方响应体，避免把整页错误页倒进日志。
const ERROR_BODY_LOG_LIMIT: usize = 200;

fn env_string(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// 发信配置（`WebConfig.email`）。
#[derive(Debug, Clone)]
pub struct EmailConfig {
    /// `resend` | `none`。
    pub provider: String,
    /// Resend API Key（服务端专用）。
    pub api_key: Option<String>,
    pub from_name: String,
    pub from_address: String,
    pub api_url: String,
}

impl EmailConfig {
    pub fn from_env() -> Self {
        let api_key = env_string("OSHICAL_RESEND_API_KEY");
        // 未显式声明 provider 时：有 API Key 就按 resend 走，否则关闭。
        let provider = match env_string("OSHICAL_EMAIL_PROVIDER") {
            Some(value) => value.to_ascii_lowercase(),
            None if api_key.is_some() => PROVIDER_RESEND.to_owned(),
            None => PROVIDER_NONE.to_owned(),
        };

        Self {
            provider,
            api_key,
            from_name: env_string("OSHICAL_EMAIL_FROM_NAME")
                .unwrap_or_else(|| DEFAULT_FROM_NAME.to_owned()),
            from_address: env_string("OSHICAL_EMAIL_FROM_ADDRESS")
                .unwrap_or_else(|| DEFAULT_FROM_ADDRESS.to_owned()),
            api_url: env_string("OSHICAL_RESEND_API_URL")
                .unwrap_or_else(|| DEFAULT_API_URL.to_owned()),
        }
    }

    pub fn is_disabled(&self) -> bool {
        let provider = self.provider.trim();
        provider.is_empty() || provider.eq_ignore_ascii_case(PROVIDER_NONE)
    }

    fn is_resend(&self) -> bool {
        self.provider.trim().eq_ignore_ascii_case(PROVIDER_RESEND)
    }

    /// `Name <address>` 形式的发件人；`from_name` 为空时退化为裸地址。
    pub fn from_header(&self) -> String {
        if self.from_name.trim().is_empty() {
            self.from_address.trim().to_owned()
        } else {
            format!("{} <{}>", self.from_name.trim(), self.from_address.trim())
        }
    }
}

/// 一封待发送邮件（纯文本 + 可选简单 HTML）。
#[derive(Debug, Clone)]
pub struct EmailMessage {
    pub to: String,
    pub subject: String,
    pub text: String,
    pub html: Option<String>,
}

/// Resend 发送器。
#[derive(Debug, Clone)]
pub struct ResendMailer {
    client: reqwest::Client,
    api_key: String,
    /// 已拼装好的 `Name <address>` 发件人，避免每封信重复格式化。
    from: String,
    api_url: String,
}

impl ResendMailer {
    async fn send(&self, message: EmailMessage) -> Result<(), WebError> {
        if self.api_key.trim().is_empty() {
            tracing::error!("已启用 Resend 发信但缺少 OSHICAL_RESEND_API_KEY");
            return Err(WebError::unavailable(
                ERR_EMAIL_UNAVAILABLE,
                "邮件服务未配置 API Key",
            ));
        }

        // 先取出收件人副本：后面构造 JSON 会移动 `message` 的字段。
        let recipient = message.to;
        let mut payload = serde_json::Map::new();
        payload.insert("from".to_owned(), json!(self.from));
        payload.insert("to".to_owned(), json!([recipient.clone()]));
        payload.insert("subject".to_owned(), json!(message.subject));
        payload.insert("text".to_owned(), json!(message.text));
        if let Some(html) = message.html.as_deref() {
            payload.insert("html".to_owned(), json!(html));
        }

        let body = serde_json::to_vec(&Value::Object(payload)).map_err(|error| {
            tracing::error!(error = %error, "邮件正文序列化失败");
            WebError::internal("服务器内部错误")
        })?;

        let response = self
            .client
            .post(&self.api_url)
            .bearer_auth(&self.api_key)
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|error| {
                tracing::warn!(error = %error, "Resend 发信请求失败");
                WebError::unavailable(ERR_EMAIL_UNAVAILABLE, "邮件发送失败，请稍后重试")
            })?;

        let status = response.status();
        if status.is_success() {
            tracing::info!(to = %mask_recipient(&recipient), "Resend 发信成功");
            return Ok(());
        }

        let detail = response.text().await.unwrap_or_default();
        let detail: String = detail.chars().take(ERROR_BODY_LOG_LIMIT).collect();
        tracing::warn!(%status, detail = %detail, "Resend 发信返回非 2xx");
        Err(WebError::unavailable(
            ERR_EMAIL_UNAVAILABLE,
            "邮件发送失败，请稍后重试",
        ))
    }
}

/// 发信器：枚举分派，避免为单一实现引入 `async-trait`。
#[derive(Debug, Clone)]
pub enum Mailer {
    Disabled,
    Resend(ResendMailer),
}

impl Mailer {
    pub fn from_config(config: &EmailConfig) -> Self {
        if config.is_disabled() {
            return Self::Disabled;
        }
        if !config.is_resend() {
            tracing::warn!(
                provider = %config.provider,
                "未知的 OSHICAL_EMAIL_PROVIDER，按关闭处理"
            );
            return Self::Disabled;
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(SEND_TIMEOUT_SECS))
            .build()
            .unwrap_or_else(|error| {
                tracing::warn!(error = %error, "邮件 HTTP 客户端构建失败，退回默认客户端");
                reqwest::Client::new()
            });
        Self::Resend(ResendMailer {
            client,
            api_key: config.api_key.clone().unwrap_or_default(),
            from: config.from_header(),
            api_url: config.api_url.clone(),
        })
    }

    pub fn is_disabled(&self) -> bool {
        matches!(self, Self::Disabled)
    }

    pub async fn send(&self, message: EmailMessage) -> Result<(), WebError> {
        match self {
            Self::Disabled => {
                // 调试构建里把正文写进日志，方便本地走通注册/找回流程；
                // release 构建只记收件人与主题，避免验证码落进生产日志。
                if cfg!(debug_assertions) {
                    tracing::warn!(
                        to = %message.to,
                        subject = %message.subject,
                        text = %message.text,
                        "邮件发信已关闭，仅记录不发送"
                    );
                } else {
                    tracing::warn!(
                        to = %message.to,
                        subject = %message.subject,
                        "邮件发信已关闭，正文未记录"
                    );
                }
                Ok(())
            }
            Self::Resend(mailer) => mailer.send(message).await,
        }
    }
}

/// 收件人掩码：日志里只保留前 2 位本地部分与完整域名。
fn mask_recipient(email: &str) -> String {
    oshical_core::web::redact_email(email)
}

fn purpose_label(purpose: &str) -> &'static str {
    match purpose {
        CODE_PURPOSE_REGISTER => "注册",
        CODE_PURPOSE_RESET => "口令重置",
        _ => "身份验证",
    }
}

/// 转义 HTML 文本节点，模板里的用户可控内容（显示名、原因）必须经过它。
fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// 验证码邮件（注册 / 口令重置共用）。
pub fn code_mail(to: &str, code: &str, purpose: &str, ttl_minutes: i64) -> EmailMessage {
    let label = purpose_label(purpose);
    let subject = format!("OshiCal {label}验证码");
    let text = format!(
        "你好，\n\n\
         你的 OshiCal {label}验证码是：{code}\n\n\
         该验证码 {ttl_minutes} 分钟内有效，且只能使用一次。\n\
         如果不是你本人操作，请忽略这封邮件，并考虑修改账号口令。\n\n\
         —— OshiCal"
    );
    let html = format!(
        "<div style=\"font-family:system-ui,-apple-system,'Segoe UI',sans-serif;line-height:1.6\">\
         <p>你好，</p>\
         <p>你的 OshiCal {label}验证码是：</p>\
         <p style=\"font-size:28px;letter-spacing:6px;font-weight:600\">{code}</p>\
         <p>该验证码 {ttl_minutes} 分钟内有效，且只能使用一次。</p>\
         <p>如果不是你本人操作，请忽略这封邮件，并考虑修改账号口令。</p>\
         <p>—— OshiCal</p>\
         </div>"
    );
    EmailMessage {
        to: to.to_owned(),
        subject,
        text,
        html: Some(html),
    }
}

/// 口令已变更通知。
pub fn password_changed_mail(to: &str, display_name: &str) -> EmailMessage {
    let name = escape_html(display_name);
    let subject = "OshiCal 口令已变更".to_owned();
    let text = format!(
        "你好 {display_name}，\n\n\
         你的 OshiCal 账号口令刚刚被修改成功。\n\
         如果这不是你本人的操作，请立即使用「找回口令」重置，并联系站点管理员。\n\n\
         —— OshiCal"
    );
    let html = format!(
        "<div style=\"font-family:system-ui,-apple-system,'Segoe UI',sans-serif;line-height:1.6\">\
         <p>你好 {name}，</p>\
         <p>你的 OshiCal 账号口令刚刚被修改成功。</p>\
         <p>如果这不是你本人的操作，请立即使用「找回口令」重置，并联系站点管理员。</p>\
         <p>—— OshiCal</p>\
         </div>"
    );
    EmailMessage {
        to: to.to_owned(),
        subject,
        text,
        html: Some(html),
    }
}

/// 账号被停用通知。
pub fn account_disabled_mail(to: &str, reason: Option<&str>) -> EmailMessage {
    let subject = "OshiCal 账号已被停用".to_owned();
    let reason_line = match reason.map(str::trim).filter(|value| !value.is_empty()) {
        Some(reason) => format!("\n原因：{reason}"),
        None => String::new(),
    };
    let text = format!(
        "你好，\n\n\
         你的 OshiCal 账号已被管理员停用，现有登录状态已全部失效。{reason_line}\n\n\
         如有疑问，请通过站点提供的联系方式与管理员联系。\n\n\
         —— OshiCal"
    );
    let reason_html = match reason.map(str::trim).filter(|value| !value.is_empty()) {
        Some(reason) => format!("<p>原因：{}</p>", escape_html(reason)),
        None => String::new(),
    };
    let html = format!(
        "<div style=\"font-family:system-ui,-apple-system,'Segoe UI',sans-serif;line-height:1.6\">\
         <p>你好，</p>\
         <p>你的 OshiCal 账号已被管理员停用，现有登录状态已全部失效。</p>\
         {reason_html}\
         <p>如有疑问，请通过站点提供的联系方式与管理员联系。</p>\
         <p>—— OshiCal</p>\
         </div>"
    );
    EmailMessage {
        to: to.to_owned(),
        subject,
        text,
        html: Some(html),
    }
}

/// 便于测试与外部拼装：把模板渲染成 `{from, to, subject, text}` 预览。
#[derive(Debug, Serialize)]
pub struct EmailPreview<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub subject: &'a str,
    pub text: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(provider: &str, api_key: Option<&str>) -> EmailConfig {
        EmailConfig {
            provider: provider.to_owned(),
            api_key: api_key.map(str::to_owned),
            from_name: DEFAULT_FROM_NAME.to_owned(),
            from_address: DEFAULT_FROM_ADDRESS.to_owned(),
            api_url: DEFAULT_API_URL.to_owned(),
        }
    }

    #[test]
    fn none_provider_is_disabled_and_unknown_falls_back() {
        assert!(config("", None).is_disabled());
        assert!(config("none", Some("key")).is_disabled());
        assert!(!config("resend", Some("key")).is_disabled());
        assert!(matches!(
            Mailer::from_config(&config("none", None)),
            Mailer::Disabled
        ));
        assert!(matches!(
            Mailer::from_config(&config("smtp", Some("key"))),
            Mailer::Disabled
        ));
        assert!(matches!(
            Mailer::from_config(&config("resend", Some("key"))),
            Mailer::Resend(_)
        ));
    }

    #[test]
    fn code_mail_states_purpose_and_ttl() {
        let register = code_mail("user@example.com", "123456", CODE_PURPOSE_REGISTER, 10);
        assert_eq!(register.to, "user@example.com");
        assert!(register.subject.contains("注册"));
        assert!(register.text.contains("123456"));
        assert!(register.text.contains("10 分钟"));
        assert!(register.text.contains("只能使用一次"));

        let reset = code_mail("user@example.com", "654321", CODE_PURPOSE_RESET, 15);
        assert!(reset.subject.contains("口令重置"));
        assert!(reset.text.contains("15 分钟"));
    }

    #[test]
    fn password_changed_mail_escapes_html_but_keeps_text_readable() {
        let message = password_changed_mail("user@example.com", "<script>alert(1)</script>");
        let html = message.html.expect("应有 HTML 版本");
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(message.text.contains("<script>alert(1)</script>"));
    }

    #[test]
    fn account_disabled_mail_renders_optional_reason() {
        let without = account_disabled_mail("user@example.com", None);
        assert!(!without.text.contains("原因："));
        let with = account_disabled_mail("user@example.com", Some("违反社区规范"));
        assert!(with.text.contains("违反社区规范"));
        assert!(with.html.expect("应有 HTML 版本").contains("违反社区规范"));
    }

    #[test]
    fn from_header_falls_back_to_address() {
        let mut cfg = config("resend", Some("key"));
        cfg.from_name = "   ".to_owned();
        assert_eq!(cfg.from_header(), DEFAULT_FROM_ADDRESS);
        cfg.from_name = "OshiCal 通知".to_owned();
        assert_eq!(
            cfg.from_header(),
            format!("OshiCal 通知 <{DEFAULT_FROM_ADDRESS}>")
        );
    }

    #[test]
    fn recipient_masking_keeps_domain_only() {
        assert_eq!(mask_recipient("user@example.com"), "us***@example.com");
        assert_eq!(mask_recipient("not-an-email"), "***");
    }
}
