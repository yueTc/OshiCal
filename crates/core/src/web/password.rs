//! 口令与会话令牌的密码学原语。
//!
//! - 口令：Argon2id（PHC 字符串，含盐与参数），12–128 字符策略在 `web::validate_password`。
//! - 会话令牌：256 bit 随机值，base64url（无填充），数据库只存 HMAC-SHA256(pepper, token)。
//! - CSRF 令牌：同会话令牌，但哈希时带上用途前缀，避免两类令牌互相冒用。
//! - 邮件验证码：6 位数字，数据库只存 HMAC 值 + 过期时间 + 尝试次数。

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::error::{AppError, AppResult};
use crate::web::hex_lower;

type HmacSha256 = Hmac<Sha256>;

/// 会话令牌的 HMAC 用途前缀。
pub const TOKEN_CONTEXT_SESSION: &[u8] = b"oshical:web:session-token:v1";
/// CSRF 令牌的 HMAC 用途前缀。
pub const TOKEN_CONTEXT_CSRF: &[u8] = b"oshical:web:csrf-token:v1";
/// 邮件验证码的 HMAC 用途前缀。
pub const TOKEN_CONTEXT_CODE: &[u8] = b"oshical:web:auth-code:v1";
/// IP 哈希的 HMAC 用途前缀。
pub const TOKEN_CONTEXT_IP: &[u8] = b"oshical:web:ip:v1";
/// User-Agent 哈希的 HMAC 用途前缀。
pub const TOKEN_CONTEXT_USER_AGENT: &[u8] = b"oshical:web:user-agent:v1";

/// 生成 32 字节随机令牌（base64url，43 个字符）。
pub fn generate_token(bytes: usize) -> String {
    use rand::RngCore;
    let mut buffer = vec![0_u8; bytes.max(16)];
    rand::rng().fill_bytes(&mut buffer);
    URL_SAFE_NO_PAD.encode(&buffer)
}

/// 生成 6 位数字验证码。
pub fn generate_otp() -> String {
    use rand::Rng;
    let value: u32 = rand::rng().random_range(0..1_000_000);
    format!("{value:06}")
}

/// Argon2id 口令哈希，输出 PHC 字符串（`$argon2id$v=19$...`）。
pub fn hash_password(password: &str) -> AppResult<String> {
    let salt = SaltString::encode_b64(&random_bytes(16))
        .map_err(|error| AppError::validation(format!("口令盐生成失败: {error}")))?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|error| AppError::validation(format!("口令哈希失败: {error}")))
}

/// 校验口令；哈希串损坏时按「不匹配」处理，不泄露细节。
pub fn verify_password(password_hash: &str, password: &str) -> bool {
    match PasswordHash::new(password_hash) {
        Ok(parsed) => Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok(),
        Err(_) => false,
    }
}

/// HMAC-SHA256(pepper, context || token)，输出小写十六进制。
pub fn hash_token(pepper: &[u8], context: &[u8], token: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(pepper).expect("HMAC 接受任意长度密钥");
    mac.update(context);
    mac.update(b"\0");
    mac.update(token.as_bytes());
    hex_lower(&mac.finalize().into_bytes())
}

/// 常量时间比较：直接比较十六进制摘要；长度不同视为不匹配。
pub fn verify_token_hash(expected_hex: &str, pepper: &[u8], context: &[u8], token: &str) -> bool {
    let actual = hash_token(pepper, context, token);
    constant_time_eq(expected_hex.as_bytes(), actual.as_bytes())
}

pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    if left.len() != right.len() {
        return false;
    }
    left.ct_eq(right).into()
}

/// 计算不可逆指纹（IP、User-Agent 等），用于审计与限流，不明文。
pub fn fingerprint(pepper: &[u8], context: &[u8], value: &str) -> String {
    hash_token(pepper, context, value)
}

pub fn random_bytes(length: usize) -> Vec<u8> {
    use rand::RngCore;
    let mut buffer = vec![0_u8; length];
    rand::rng().fill_bytes(&mut buffer);
    buffer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_roundtrip() {
        let hash = hash_password("correct horse battery").expect("hash");
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify_password(&hash, "correct horse battery"));
        assert!(!verify_password(&hash, "wrong horse battery"));
        assert!(!verify_password("not-a-phc-string", "anything"));
    }

    #[test]
    fn tokens_are_unique_and_hash_is_stable() {
        let pepper = b"test-pepper".as_slice();
        let first = generate_token(32);
        let second = generate_token(32);
        assert_ne!(first, second);
        assert_eq!(first.len(), 43);
        let digest = hash_token(pepper, TOKEN_CONTEXT_SESSION, &first);
        assert_eq!(digest.len(), 64);
        assert!(verify_token_hash(
            &digest,
            pepper,
            TOKEN_CONTEXT_SESSION,
            &first
        ));
        assert!(!verify_token_hash(
            &digest,
            pepper,
            TOKEN_CONTEXT_CSRF,
            &first
        ));
    }

    #[test]
    fn otp_is_six_digits() {
        for _ in 0..32 {
            let code = generate_otp();
            assert_eq!(code.len(), 6);
            assert!(code.chars().all(|ch| ch.is_ascii_digit()));
        }
    }

    #[test]
    fn fingerprints_do_not_leak_input() {
        let pepper = b"test-pepper".as_slice();
        let digest = fingerprint(pepper, TOKEN_CONTEXT_IP, "203.0.113.9");
        assert_eq!(digest.len(), 64);
        assert!(!digest.contains("203"));
    }
}
