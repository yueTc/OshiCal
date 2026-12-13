//! 多用户 Web 端配置（`/api/web/v1/*`）。
//!
//! 与 `ServerConfig` 分开：`ServerConfig` 保持桌面/本机既有语义，
//! `WebConfig` 只承载多用户网页端新增的部署相关开关。

use std::path::PathBuf;

use crate::web::captcha::CaptchaConfig;
use crate::web::email::EmailConfig;

pub const DEFAULT_SESSION_TTL_HOURS: i64 = 24 * 30;
pub const DEFAULT_EMAIL_DAILY_LIMIT: i64 = 40;

#[derive(Debug, Clone)]
pub struct WebConfig {
    /// 生产同源站点地址，例如 `https://oshi.example.com`。
    pub public_origin: String,
    /// 额外允许的来源（本地开发端口、预览域名）。
    pub extra_origins: Vec<String>,
    /// 是否开放注册；首个管理员创建完成后才允许改动。
    pub registration_enabled: bool,
    pub session_ttl_hours: i64,
    pub email_daily_limit: i64,
    /// 关闭时旧 `/api/*`（Bearer 令牌）整体返回 404。
    pub legacy_api_enabled: bool,
    /// 一次性首个管理员创建令牌。
    pub setup_token: Option<String>,
    pub audit_key_id: String,
    pub audit_checkpoint_path: Option<PathBuf>,
    pub captcha: CaptchaConfig,
    pub email: EmailConfig,
}

fn env_bool(name: &str, default: bool) -> bool {
    match std::env::var(name) {
        Ok(value) => matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Err(_) => default,
    }
}

fn env_i64(name: &str, default: i64) -> i64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default)
}

fn env_string(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

impl WebConfig {
    pub fn from_env(bind_is_loopback: bool) -> Self {
        let public_origin = env_string("OSHICAL_PUBLIC_ORIGIN").unwrap_or_else(|| {
            if bind_is_loopback {
                "http://127.0.0.1:8787".to_owned()
            } else {
                "http://localhost:8787".to_owned()
            }
        });

        let extra_origins = env_string("OSHICAL_EXTRA_ORIGINS")
            .map(|value| {
                value
                    .split(',')
                    .map(|item| item.trim().trim_end_matches('/').to_owned())
                    .filter(|item| !item.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| {
                vec![
                    "http://localhost:1420".to_owned(),
                    "http://127.0.0.1:1420".to_owned(),
                ]
            });

        Self {
            public_origin,
            extra_origins,
            registration_enabled: env_bool("OSHICAL_REGISTRATION_ENABLED", true),
            session_ttl_hours: env_i64("OSHICAL_SESSION_TTL_HOURS", DEFAULT_SESSION_TTL_HOURS),
            email_daily_limit: env_i64("OSHICAL_EMAIL_DAILY_LIMIT", DEFAULT_EMAIL_DAILY_LIMIT),
            legacy_api_enabled: env_bool("OSHICAL_LEGACY_API_ENABLED", false),
            setup_token: env_string("OSHICAL_ADMIN_SETUP_TOKEN"),
            audit_key_id: env_string("OSHICAL_AUDIT_KEY_ID").unwrap_or_else(|| "k1".to_owned()),
            audit_checkpoint_path: env_string("OSHICAL_AUDIT_CHECKPOINT_PATH").map(PathBuf::from),
            captcha: CaptchaConfig::from_env(),
            email: EmailConfig::from_env(),
        }
    }

    /// 生产（非回环）必须显式给出同源地址与 HTTPS。
    pub fn validate(&self, bind_is_loopback: bool) -> Result<(), String> {
        if self.public_origin.trim().is_empty() {
            return Err("OSHICAL_PUBLIC_ORIGIN 不能为空".to_owned());
        }
        if !self.public_origin.starts_with("http://") && !self.public_origin.starts_with("https://")
        {
            return Err("OSHICAL_PUBLIC_ORIGIN 必须是 http(s) URL".to_owned());
        }
        if !bind_is_loopback && !self.public_origin.starts_with("https://") {
            return Err("非回环部署必须使用 https 的 OSHICAL_PUBLIC_ORIGIN".to_owned());
        }
        if !self.captcha.is_disabled() && self.captcha.secret.is_none() {
            return Err("已启用验证码但缺少 OSHICAL_CAPTCHA_SECRET".to_owned());
        }
        if !self.email.is_disabled() && self.email.api_key.is_none() {
            return Err("已启用邮件发信但缺少 OSHICAL_RESEND_API_KEY".to_owned());
        }
        Ok(())
    }

    pub fn secure_cookies(&self, secure_override: Option<bool>) -> bool {
        secure_override.unwrap_or_else(|| self.public_origin.starts_with("https://"))
    }
}
