//! 会话 Cookie 的读写与属性。
//!
//! 设计约定：
//! - 会话令牌只放在 HttpOnly + Secure + SameSite=Lax 的 Cookie 里，前端不接触；
//! - 生产（HTTPS 同源部署）使用 `__Host-` 前缀，浏览器会强制要求
//!   Secure、Path=/、且不带 Domain；
//! - 本地开发（http://127.0.0.1）允许关闭 Secure，此时使用无前缀名，
//!   否则浏览器会拒绝写入 `__Host-` Cookie。

use axum::http::header::COOKIE;
use axum::http::HeaderMap;

pub const COOKIE_HOST_PREFIXED: &str = "__Host-oshical_sid";
pub const COOKIE_PLAIN: &str = "oshical_sid";

/// 会话 Cookie 名称与属性。
#[derive(Debug, Clone)]
pub struct CookieSettings {
    name: String,
    secure: bool,
    max_age_secs: i64,
}

impl CookieSettings {
    /// `public_origin` 为 `http://` 的站点默认关闭 Secure（仅本地开发）。
    pub fn new(public_origin: &str, secure_override: Option<bool>, max_age_secs: i64) -> Self {
        let https = public_origin.starts_with("https://");
        let secure = secure_override.unwrap_or(https);
        let name = if secure {
            COOKIE_HOST_PREFIXED
        } else {
            COOKIE_PLAIN
        };
        Self {
            name: name.to_owned(),
            secure,
            max_age_secs,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn secure(&self) -> bool {
        self.secure
    }

    pub fn max_age_secs(&self) -> i64 {
        self.max_age_secs
    }

    fn attributes(&self) -> String {
        let mut value = String::from("Path=/; HttpOnly; SameSite=Lax");
        if self.secure {
            value.push_str("; Secure");
        }
        value
    }

    /// 下发会话 Cookie。
    pub fn session_header(&self, token: &str) -> String {
        format!(
            "{}={}; {}; Max-Age={}",
            self.name,
            token,
            self.attributes(),
            self.max_age_secs
        )
    }

    /// 清除会话 Cookie。
    pub fn clear_header(&self) -> String {
        format!(
            "{}=; {}; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
            self.name,
            self.attributes()
        )
    }

    /// 从请求头解析会话令牌。
    pub fn session_token(&self, headers: &HeaderMap) -> Option<String> {
        let raw = headers.get(COOKIE)?.to_str().ok()?;
        for pair in raw.split(';') {
            let pair = pair.trim();
            let (name, value) = pair.split_once('=')?;
            if name.trim() == self.name && !value.trim().is_empty() {
                return Some(value.trim().to_owned());
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn host_prefix_requires_secure() {
        let prod = CookieSettings::new("https://oshi.example.com", None, 3600);
        assert_eq!(prod.name(), COOKIE_HOST_PREFIXED);
        let header = prod.session_header("abc");
        assert!(header.contains("Secure"));
        assert!(header.contains("HttpOnly"));
        assert!(header.contains("SameSite=Lax"));
    }

    #[test]
    fn local_http_uses_plain_name() {
        let dev = CookieSettings::new("http://127.0.0.1:8787", None, 3600);
        assert_eq!(dev.name(), COOKIE_PLAIN);
        assert!(!dev.session_header("abc").contains("Secure"));
    }

    #[test]
    fn reads_first_matching_cookie() {
        let settings = CookieSettings::new("http://127.0.0.1:8787", None, 3600);
        let mut headers = HeaderMap::new();
        headers.insert(
            COOKIE,
            HeaderValue::from_static("other=1; oshical_sid=token-value; tail=2"),
        );
        assert_eq!(
            settings.session_token(&headers).as_deref(),
            Some("token-value")
        );
    }
}
