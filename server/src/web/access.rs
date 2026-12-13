//! 主播级授权判定：谁能看、谁能改。
//!
//! 职责：把「当前会话能不能操作某个主播 / 某个日程 / 哪些主播对它可见」的判定
//! 收敛到一处，供 A6（用户端 API）、A7（管理端 API）共用，避免各 handler 各写一套
//! 权限分支导致口径漂移。
//!
//! 依赖：`SqliteStore`（A2 的 `can_manage_streamer` / `managed_streamer_ids` /
//! `subscribed_streamer_ids` / `list_catalog`，lead 的 `schedule_streamer_id`）。
//! 事务边界：只读，不写库。
//!
//! 防枚举口径（契约 §0）：普通用户访问自己无权访问的对象一律 404，不区分
//! 「不存在」与「存在但你没权限」；只有管理员专属接口才用 403。

use oshical_core::web::ROLE_ADMIN;

use crate::web::error::WebError;
use crate::web::session::WebSessionContext;
use crate::AppState;

/// 管理员专属判定：只有 `role=admin` 通过。
pub async fn require_admin(ctx: &WebSessionContext) -> Result<(), WebError> {
    if ctx.user.role == ROLE_ADMIN {
        return Ok(());
    }
    Err(WebError::permission_denied())
}

/// 能否维护某个主播：管理员全量放行，其余按 `can_manage_streamer` 判定。
///
/// 失败统一返回 404（防枚举）：调用方不得把「主播不存在」与「无权限」区分开。
pub async fn require_manage_streamer(
    state: &AppState,
    ctx: &WebSessionContext,
    streamer_id: i64,
) -> Result<(), WebError> {
    if ctx.user.role == ROLE_ADMIN {
        return Ok(());
    }
    let allowed = state
        .service
        .store()
        .can_manage_streamer(ctx.user.id, streamer_id)
        .await?;
    if allowed {
        Ok(())
    } else {
        Err(WebError::not_found("资源不存在"))
    }
}

/// 能否编辑某个日程：先由日程反查所属主播，再走主播级判定。
pub async fn require_schedule_edit(
    state: &AppState,
    ctx: &WebSessionContext,
    schedule_id: i64,
) -> Result<(), WebError> {
    let streamer_id = state
        .service
        .store()
        .schedule_streamer_id(schedule_id)
        .await?;
    let Some(streamer_id) = streamer_id else {
        return Err(WebError::not_found("资源不存在"));
    };
    require_manage_streamer(state, ctx, streamer_id).await
}

/// 当前用户可见的主播集合：订阅的 + 有维护权的（管理员为全量可见目录）。
///
/// 结果去重并升序，便于前端与 SQL `IN (...)` 直接使用。
pub async fn visible_streamer_ids(
    state: &AppState,
    ctx: &WebSessionContext,
) -> Result<Vec<i64>, WebError> {
    let store = state.service.store();
    let mut ids = store.subscribed_streamer_ids(ctx.user.id).await?;
    ids.extend(store.managed_streamer_ids(ctx.user.id).await?);
    if ctx.user.role == ROLE_ADMIN {
        let catalog = store.list_catalog(true).await?;
        ids.extend(catalog.iter().map(|entry| entry.streamer_id));
    }
    Ok(normalize_ids(ids))
}

/// 去重 + 升序。
fn normalize_ids(mut ids: Vec<i64>) -> Vec<i64> {
    ids.sort_unstable();
    ids.dedup();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use oshical_core::web::{WebSessionRecord, WebUserRecord, ROLE_USER, USER_STATUS_ACTIVE};

    fn user(role: &str) -> WebUserRecord {
        WebUserRecord {
            id: 7,
            email: "user@example.com".to_owned(),
            email_normalized: "user@example.com".to_owned(),
            display_name: "测试用户".to_owned(),
            password_hash: "$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA".to_owned(),
            role: role.to_owned(),
            status: USER_STATUS_ACTIVE.to_owned(),
            email_verified_at: Some("2026-01-01T00:00:00+00:00".to_owned()),
            last_login_at: None,
            failed_login_count: 0,
            locked_until: None,
            disabled_at: None,
            deleted_at: None,
            anonymized_at: None,
            created_at: "2026-01-01T00:00:00+00:00".to_owned(),
            updated_at: "2026-01-01T00:00:00+00:00".to_owned(),
        }
    }

    fn session(user_id: i64) -> WebSessionRecord {
        WebSessionRecord {
            id: 11,
            user_id,
            token_hash: "token-hash".to_owned(),
            csrf_hash: "csrf-hash".to_owned(),
            created_at: "2026-01-01T00:00:00+00:00".to_owned(),
            last_seen_at: Some("2026-01-01T00:00:00+00:00".to_owned()),
            expires_at: "2026-01-31T00:00:00+00:00".to_owned(),
            revoked_at: None,
            ip_hash: None,
            user_agent_hash: None,
        }
    }

    fn ctx(role: &str) -> WebSessionContext {
        WebSessionContext {
            user: user(role),
            session: session(7),
            permission_version: 1,
            device_id: None,
            ip_hash: None,
            user_agent_hash: None,
            request_id: "test-request".to_owned(),
        }
    }

    #[tokio::test]
    async fn require_admin_allows_admin_only() {
        assert!(require_admin(&ctx(ROLE_ADMIN)).await.is_ok());

        let error = require_admin(&ctx(ROLE_USER))
            .await
            .expect_err("普通用户不能通过管理员判定");
        assert_eq!(error.code, "PERMISSION_DENIED");
        assert_eq!(error.status, axum::http::StatusCode::FORBIDDEN);
    }

    #[test]
    fn normalize_ids_sorts_and_dedups() {
        assert_eq!(normalize_ids(vec![3, 1, 3, 2, 1]), vec![1, 2, 3]);
        assert!(normalize_ids(Vec::new()).is_empty());
        assert_eq!(normalize_ids(vec![-1, 0, -1]), vec![-1, 0]);
    }
}
