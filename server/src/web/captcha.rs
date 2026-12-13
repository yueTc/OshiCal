//! Cloudflare Turnstile 人机校验。
//!
//! 职责：把 `WebConfig.captcha` 的部署配置转成可调用的校验器，在注册、找回口令、
//! 登录三条公共链路上做**服务端**校验（前端 widget 只是采集 token，不能作为判据）。
//!
//! 依赖：`reqwest`（HTTP 调用）、`url`（表单编码）。
//! 事务边界：不读写数据库，纯外部调用；失败按领域错误码返回，不落库。
//!
//! 安全取舍：
//!
//! - 令牌为空一律 `CAPTCHA_INVALID`，绝不静默放行；
//! - 网络错误、超时、非 2xx、响应体无法解析一律 `CAPTCHA_UNAVAILABLE`（503），
//!   让前端提示重试，而不是把「验证服务挂了」变成「人人通过」；
//! - 密钥缺失时同样按不可用处理，避免半配置部署悄悄失去人机校验。

use std::time::Duration;

use axum::http::header::CONTENT_TYPE;
use oshical_core::web::{ERR_CAPTCHA_INVALID, ERR_CAPTCHA_UNAVAILABLE};
use serde::Deserialize;

use crate::web::error::WebError;

/// 关闭人机校验。
pub const PROVIDER_NONE: &str = "none";
/// Cloudflare Turnstile。
pub const PROVIDER_TURNSTILE: &str = "turnstile";
/// Turnstile 官方校验端点。
pub const DEFAULT_VERIFY_URL: &str = "https://challenges.cloudflare.com/turnstile/v0/siteverify";
/// 校验请求超时：宁可 503，也不要让注册接口被外部服务拖死。
const VERIFY_TIMEOUT_SECS: u64 = 8;

fn env_string(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// 人机校验配置（`WebConfig.captcha`）。
#[derive(Debug, Clone)]
pub struct CaptchaConfig {
    /// `turnstile` | `none`；空值等价于 `none`。
    pub provider: String,
    /// 公开 site key，允许下发到前端。
    pub site_key: Option<String>,
    /// 服务端 secret，绝不外泄。
    pub secret: Option<String>,
    pub verify_url: String,
}

impl CaptchaConfig {
    pub fn from_env() -> Self {
        Self {
            provider: env_string("OSHICAL_CAPTCHA_PROVIDER")
                .map(|value| value.to_ascii_lowercase())
                .unwrap_or_default(),
            site_key: env_string("OSHICAL_CAPTCHA_SITE_KEY"),
            secret: env_string("OSHICAL_CAPTCHA_SECRET"),
            verify_url: env_string("OSHICAL_CAPTCHA_VERIFY_URL")
                .unwrap_or_else(|| DEFAULT_VERIFY_URL.to_owned()),
        }
    }

    /// 关闭状态：`provider` 为空或 `none`。
    pub fn is_disabled(&self) -> bool {
        let provider = self.provider.trim();
        provider.is_empty() || provider.eq_ignore_ascii_case(PROVIDER_NONE)
    }

    fn is_turnstile(&self) -> bool {
        self.provider
            .trim()
            .eq_ignore_ascii_case(PROVIDER_TURNSTILE)
    }
}

/// Turnstile 校验器：持有可复用的 `reqwest::Client`（连接池）。
#[derive(Debug, Clone)]
pub struct TurnstileVerifier {
    client: reqwest::Client,
    secret: String,
    site_key: Option<String>,
    verify_url: String,
}

impl TurnstileVerifier {
    fn new(client: reqwest::Client, config: &CaptchaConfig) -> Self {
        Self {
            client,
            secret: config.secret.clone().unwrap_or_default(),
            site_key: config.site_key.clone(),
            verify_url: config.verify_url.clone(),
        }
    }

    async fn verify(&self, token: &str, remote_ip: Option<&str>) -> Result<(), WebError> {
        let token = token.trim();
        if token.is_empty() {
            return Err(WebError::bad_request(
                ERR_CAPTCHA_INVALID,
                "请先完成人机验证",
            ));
        }
        if self.secret.is_empty() {
            // 半配置（启用了 provider 却没有 secret）按不可用处理，不放行。
            tracing::error!("已启用 Turnstile 但缺少 OSHICAL_CAPTCHA_SECRET");
            return Err(WebError::unavailable(
                ERR_CAPTCHA_UNAVAILABLE,
                "验证码服务未配置密钥",
            ));
        }

        let payload = {
            let mut serializer = url::form_urlencoded::Serializer::new(String::new());
            serializer.append_pair("secret", &self.secret);
            serializer.append_pair("response", token);
            if let Some(ip) = remote_ip.filter(|value| !value.trim().is_empty()) {
                serializer.append_pair("remoteip", ip.trim());
            }
            serializer.finish()
        };

        let response = self
            .client
            .post(&self.verify_url)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(payload)
            .send()
            .await
            .map_err(|error| {
                tracing::warn!(error = %error, "Turnstile 校验请求失败");
                WebError::unavailable(ERR_CAPTCHA_UNAVAILABLE, "验证码服务暂不可用")
            })?;

        let status = response.status();
        if !status.is_success() {
            tracing::warn!(%status, "Turnstile 校验返回非 2xx");
            return Err(WebError::unavailable(
                ERR_CAPTCHA_UNAVAILABLE,
                "验证码服务暂不可用",
            ));
        }

        let parsed: TurnstileResponse = response.json().await.map_err(|error| {
            tracing::warn!(error = %error, "Turnstile 响应体解析失败");
            WebError::unavailable(ERR_CAPTCHA_UNAVAILABLE, "验证码服务暂不可用")
        })?;

        if parsed.success {
            Ok(())
        } else {
            tracing::info!(
                error_codes = ?parsed.error_codes,
                "Turnstile 判定人机验证失败"
            );
            Err(WebError::bad_request(
                ERR_CAPTCHA_INVALID,
                "人机验证未通过，请重试",
            ))
        }
    }
}

/// Turnstile 校验响应（只取需要的字段）。
#[derive(Debug, Deserialize)]
struct TurnstileResponse {
    #[serde(default)]
    success: bool,
    /// Turnstile 用连字符键名 `error-codes`。
    #[serde(default, rename = "error-codes")]
    error_codes: Vec<String>,
}

/// 人机校验器：枚举分派，避免为单一实现引入 `async-trait`。
#[derive(Debug, Clone)]
pub enum Captcha {
    Disabled,
    Turnstile(TurnstileVerifier),
}

impl Captcha {
    pub fn from_config(config: &CaptchaConfig) -> Self {
        if config.is_disabled() {
            return Self::Disabled;
        }
        if !config.is_turnstile() {
            tracing::warn!(
                provider = %config.provider,
                "未知的 OSHICAL_CAPTCHA_PROVIDER，按关闭处理"
            );
            return Self::Disabled;
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(VERIFY_TIMEOUT_SECS))
            .build()
            .unwrap_or_else(|error| {
                tracing::warn!(error = %error, "Turnstile HTTP 客户端构建失败，退回默认客户端");
                reqwest::Client::new()
            });
        Self::Turnstile(TurnstileVerifier::new(client, config))
    }

    /// 前端 widget 需要的 site key；`None` 表示前端不渲染 widget。
    pub fn widget_site_key(&self) -> Option<String> {
        match self {
            Self::Disabled => None,
            Self::Turnstile(verifier) => verifier.site_key.clone(),
        }
    }

    /// 服务端校验。`Disabled` 直接通过；已启用时任何异常都不得放行。
    pub async fn verify(&self, token: &str, remote_ip: Option<&str>) -> Result<(), WebError> {
        match self {
            Self::Disabled => Ok(()),
            Self::Turnstile(verifier) => verifier.verify(token, remote_ip).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(provider: &str, site_key: Option<&str>, secret: Option<&str>) -> CaptchaConfig {
        CaptchaConfig {
            provider: provider.to_owned(),
            site_key: site_key.map(str::to_owned),
            secret: secret.map(str::to_owned),
            verify_url: DEFAULT_VERIFY_URL.to_owned(),
        }
    }

    #[test]
    fn empty_provider_means_disabled() {
        assert!(config("", None, None).is_disabled());
        assert!(config("none", None, None).is_disabled());
        assert!(config("NONE", None, None).is_disabled());
        assert!(!config("turnstile", Some("k"), Some("s")).is_disabled());
        assert!(!config("Turnstile", None, None).is_disabled());
    }

    #[test]
    fn disabled_config_yields_disabled_verifier_and_no_site_key() {
        let captcha = Captcha::from_config(&config("none", Some("k"), None));
        assert!(matches!(captcha, Captcha::Disabled));
        assert_eq!(captcha.widget_site_key(), None);

        let captcha = Captcha::from_config(&config("turnstile", Some("site-key"), Some("s")));
        assert!(matches!(captcha, Captcha::Turnstile(_)));
        assert_eq!(captcha.widget_site_key().as_deref(), Some("site-key"));
    }

    #[test]
    fn unknown_provider_is_treated_as_disabled() {
        let captcha = Captcha::from_config(&config("hcaptcha", Some("k"), Some("s")));
        assert!(matches!(captcha, Captcha::Disabled));
        assert_eq!(captcha.widget_site_key(), None);
    }

    #[tokio::test]
    async fn empty_token_is_rejected_before_any_network_call() {
        let captcha = Captcha::from_config(&config("turnstile", Some("k"), Some("s")));
        let error = captcha
            .verify("   ", None)
            .await
            .expect_err("空令牌必须失败");
        assert_eq!(error.code, ERR_CAPTCHA_INVALID);
        assert_eq!(error.status, axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn missing_secret_is_unavailable_not_pass() {
        let captcha = Captcha::from_config(&config("turnstile", Some("k"), None));
        let error = captcha
            .verify("token", Some("203.0.113.9"))
            .await
            .expect_err("缺少密钥");
        assert_eq!(error.code, ERR_CAPTCHA_UNAVAILABLE);
        assert_eq!(error.status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn disabled_verifier_always_passes() {
        assert!(Captcha::Disabled.verify("", None).await.is_ok());
    }

    #[test]
    fn turnstile_payload_parses_failure_and_success() {
        let failed: TurnstileResponse =
            serde_json::from_str(r#"{"success":false,"error-codes":["invalid-input-response"]}"#)
                .expect("解析失败响应");
        assert!(!failed.success);
        assert_eq!(
            failed.error_codes,
            vec!["invalid-input-response".to_owned()]
        );

        let passed: TurnstileResponse =
            serde_json::from_str(r#"{"success":true}"#).expect("解析成功响应");
        assert!(passed.success);
        assert!(passed.error_codes.is_empty());
    }
}
