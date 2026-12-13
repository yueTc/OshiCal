//! 用户端实时推送通道：`GET /api/web/v1/ws`（契约 §4.4）。
//!
//! 设计要点：
//!
//! 1. **一条连接只做三件事**：1 秒轮询增量变更、5 秒复查会话与权限版本、处理客户端 `ack`。
//!    业务写入全部走 HTTP 接口，这里只读不写（`ack_web_device` 除外），避免双写路径。
//! 2. **store 错误只降级不断连**：数据库抖动不应当把用户踢下线，统一 `tracing::warn!` 后
//!    继续下一轮；只有「会话撤销 / 会话过期 / 账号非 active」才发 4401 关闭帧。
//! 3. **先发 `hello` 再进循环**：客户端拿到 `permissionVersion` 与 `cursor` 才能判断自己是否需要
//!    bootstrap，避免升级成功后出现一段无提示的静默期。
//!
//! 关闭码 4401 属于应用自定义段（4000–4999），与浏览器侧 `onclose` 的会话失效分支一一对应。

use std::collections::BTreeSet;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Extension;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use oshical_core::store::SqliteStore;
use oshical_core::web::{now_rfc3339, USER_STATUS_ACTIVE};

use crate::web::session::WebSessionContext;
use crate::AppState;

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

/// 变更轮询间隔：1 秒（契约 §4.4）。
const CHANGES_POLL: Duration = Duration::from_secs(1);
/// 会话与权限复查间隔：5 秒（契约 §4.4）。
const SESSION_POLL: Duration = Duration::from_secs(5);
/// 单次拉取的变更条数上限。
const CHANGES_LIMIT: i64 = 200;
/// 会话失效关闭码（应用自定义段）。
const CLOSE_SESSION_INVALID: u16 = 4401;
/// 会话失效关闭原因：前端按这个字符串切到登录页。
const REASON_SESSION_REVOKED: &str = "session_revoked";
/// 会话自然过期的关闭原因。
const REASON_SESSION_EXPIRED: &str = "session_expired";
/// 账号被停用/注销的关闭原因。
const REASON_ACCOUNT_INACTIVE: &str = "account_inactive";

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

/// 升级为 WebSocket；真正的循环在 [`run_socket`]，本函数不碰业务逻辑也不碰数据库。
///
/// 升级前必须校验 `Origin`：WebSocket 握手是 GET，浏览器会带上同站 Cookie，
/// 跨站页面因此可以发起「带凭证的」连接 —— 只靠 `require_web_session` 的
/// 不安全方法校验拦不住。这里与 HTTP 侧共用 `session::origin_allowed`。
pub async fn web_socket(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !crate::web::session::origin_allowed(&state.web, &headers) {
        return crate::web::error::WebError::origin_invalid().into_response();
    }
    ws.on_upgrade(move |socket| run_socket(state, ctx, socket))
}

// ---------------------------------------------------------------------------
// 主循环
// ---------------------------------------------------------------------------

/// `select!` 的三个唤醒源，抽成枚举是为了不在 `select!` 分支里直接 `.await`（会二次借用 socket）。
enum Wake {
    /// 客户端帧；`None` 表示对端已关闭。
    Frame(Option<Result<Message, axum::Error>>),
    /// 变更轮询到期。
    Changes,
    /// 会话/权限复查到期。
    Heartbeat,
}

/// 会话复查结论。
enum SessionState {
    /// 会话与账号都正常。
    Alive,
    /// 需要断开，附带关闭原因。
    Gone(&'static str),
    /// 读库失败：无法判定，按「继续」处理，下一轮再查。
    Unknown,
}

async fn run_socket(state: AppState, ctx: WebSessionContext, mut socket: WebSocket) {
    let store = state.service.store();
    let user_id = ctx.user.id;
    let session_id = ctx.session.id;
    let device_id = ctx.device_id.clone();
    let mut permission_version = ctx.permission_version;

    // 游标取升级瞬间的最新变更号：客户端从 hello 拿到它，之后的每一帧都只推增量。
    // 读不到就给 0，第一次轮询会因 `reset_required` 通知客户端重新 bootstrap。
    let mut cursor = match store.latest_web_change_seq().await {
        Ok(seq) => seq,
        Err(err) => {
            tracing::warn!(error = %err, user_id, "web ws 初始变更游标读取失败");
            0
        }
    };

    // 维护授权快照：只用于判断「本次权限版本变化是否收走了某个主播」，收走即推 access_revoked。
    let mut managed: BTreeSet<i64> = match store.permission_snapshot(user_id).await {
        Ok(snapshot) => snapshot.managed_streamer_ids.into_iter().collect(),
        Err(err) => {
            tracing::warn!(error = %err, user_id, "web ws 初始权限快照读取失败");
            BTreeSet::new()
        }
    };

    let hello = json!({
        "type": "hello",
        "permissionVersion": permission_version,
        "cursor": cursor,
        "serverTime": now_rfc3339(),
    });
    if send_json(&mut socket, &hello).await.is_err() {
        return;
    }

    let mut changes_tick = tokio::time::interval(CHANGES_POLL);
    changes_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // interval 的第一次 tick 立即返回，握手阶段已经发过 hello，这里先吃掉一次。
    changes_tick.tick().await;

    let mut session_tick = tokio::time::interval(SESSION_POLL);
    session_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    session_tick.tick().await;

    loop {
        let wake = tokio::select! {
            incoming = socket.recv() => Wake::Frame(incoming),
            _ = changes_tick.tick() => Wake::Changes,
            _ = session_tick.tick() => Wake::Heartbeat,
        };

        match wake {
            // 对端主动断开或读取出错：安静退出，不发关闭帧。
            Wake::Frame(None) => break,
            Wake::Frame(Some(Err(err))) => {
                tracing::debug!(error = %err, user_id, "web ws 读取客户端帧失败");
                break;
            }
            Wake::Frame(Some(Ok(Message::Close(_)))) => break,
            Wake::Frame(Some(Ok(Message::Ping(payload)))) => {
                if socket.send(Message::Pong(payload)).await.is_err() {
                    break;
                }
            }
            Wake::Frame(Some(Ok(Message::Pong(_)))) => {}
            // 协议层只走 JSON 文本帧；二进制帧一律忽略，不报错也不断连。
            Wake::Frame(Some(Ok(Message::Binary(_)))) => {
                tracing::debug!(user_id, "web ws 忽略二进制帧");
            }
            Wake::Frame(Some(Ok(Message::Text(text)))) => {
                if let Some(reply) =
                    handle_client_text(store, user_id, device_id.as_deref(), text.as_str()).await
                {
                    if send_json(&mut socket, &reply).await.is_err() {
                        break;
                    }
                }
            }
            Wake::Changes => {
                if !push_changes(&mut socket, store, user_id, &mut cursor).await {
                    break;
                }
            }
            Wake::Heartbeat => {
                match session_state(store, session_id, user_id).await {
                    SessionState::Alive => {}
                    SessionState::Unknown => {}
                    SessionState::Gone(reason) => {
                        tracing::info!(user_id, session_id, reason, "web ws 会话失效，关闭连接");
                        send_close(&mut socket, reason).await;
                        break;
                    }
                }

                match store.web_permission_version().await {
                    Ok(version) if version != permission_version => {
                        permission_version = version;
                        let payload = json!({
                            "type": "auth_context_changed",
                            "permissionVersion": version,
                        });
                        if send_json(&mut socket, &payload).await.is_err() {
                            break;
                        }
                        match store.permission_snapshot(user_id).await {
                            Ok(snapshot) => {
                                let current: BTreeSet<i64> =
                                    snapshot.managed_streamer_ids.into_iter().collect();
                                let revoked: Vec<i64> =
                                    managed.difference(&current).copied().collect();
                                managed = current;
                                if !revoked.is_empty() {
                                    let payload = json!({
                                        "type": "access_revoked",
                                        "streamerIds": revoked,
                                    });
                                    if send_json(&mut socket, &payload).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, user_id, "web ws 权限快照读取失败");
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::warn!(error = %err, user_id, "web ws 权限版本读取失败");
                    }
                }
            }
        }
    }
}

/// 拉一次增量变更并推送；返回 `false` 表示连接已坏，主循环应当退出。
async fn push_changes(
    socket: &mut WebSocket,
    store: &SqliteStore,
    user_id: i64,
    cursor: &mut i64,
) -> bool {
    let page = match store
        .web_changes_after(user_id, *cursor, CHANGES_LIMIT)
        .await
    {
        Ok(page) => page,
        Err(err) => {
            tracing::warn!(error = %err, user_id, cursor = *cursor, "web ws 变更轮询失败");
            return true;
        }
    };

    if page.reset_required {
        // 游标落在保留窗口之外：让客户端整包重拉 bootstrap，而不是给一份有洞的增量。
        let payload = json!({
            "type": "reset_required",
            "latestSeq": page.latest_seq,
        });
        if send_json(socket, &payload).await.is_err() {
            return false;
        }
        *cursor = page.latest_seq;
        return true;
    }

    if page.changes.is_empty() {
        // 没有可见变更，但一轮扫过之后可以直接跳到最新号：seq 单调，未来可见的变更一定更大。
        if !page.has_more && page.latest_seq > *cursor {
            *cursor = page.latest_seq;
        }
        return true;
    }

    // 还有下一页就停在 store 给的 cursor，否则直接推到最新号，省掉对不可见尾部的重复扫描。
    let next = if page.has_more {
        page.cursor
    } else {
        page.latest_seq.max(page.cursor)
    };
    let payload = json!({
        "type": "changes",
        "changes": page.changes,
        "cursor": next,
    });
    if send_json(socket, &payload).await.is_err() {
        return false;
    }
    *cursor = next;
    true
}

/// 处理客户端文本帧：`ack` 落库，`ping` 回 `pong`，其余忽略。
async fn handle_client_text(
    store: &SqliteStore,
    user_id: i64,
    device_id: Option<&str>,
    text: &str,
) -> Option<Value> {
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(err) => {
            tracing::debug!(error = %err, user_id, "web ws 收到非 JSON 文本帧");
            return None;
        }
    };

    match value.get("type").and_then(Value::as_str) {
        Some("ack") => {
            let seq = value.get("seq").and_then(Value::as_i64);
            let (Some(seq), Some(device)) = (seq, device_id) else {
                tracing::debug!(user_id, "web ws ack 缺少 seq 或设备标识，忽略");
                return None;
            };
            if let Err(err) = store.ack_web_device(user_id, device, seq).await {
                tracing::warn!(error = %err, user_id, "web ws 记录 ack 失败");
            }
            None
        }
        // 应用层心跳：浏览器拿不到 ws 控制帧，前端用这条消息探活。
        Some("ping") => Some(json!({
            "type": "pong",
            "serverTime": now_rfc3339(),
        })),
        Some(other) => {
            tracing::debug!(user_id, kind = other, "web ws 忽略未知消息");
            None
        }
        None => None,
    }
}

// ---------------------------------------------------------------------------
// 会话复查
// ---------------------------------------------------------------------------

/// 复查会话是否仍然有效：撤销、过期、账号非 active 都算失效。
async fn session_state(store: &SqliteStore, session_id: i64, user_id: i64) -> SessionState {
    let record = match store.web_session_by_id(session_id).await {
        Ok(Some(record)) => record,
        // 会话行没了（清理任务或删号）：等同于撤销。
        Ok(None) => return SessionState::Gone(REASON_SESSION_REVOKED),
        Err(err) => {
            tracing::warn!(error = %err, user_id, session_id, "web ws 会话复查失败");
            return SessionState::Unknown;
        }
    };

    if record.revoked_at.is_some() {
        return SessionState::Gone(REASON_SESSION_REVOKED);
    }
    if record.user_id != user_id {
        return SessionState::Gone(REASON_SESSION_REVOKED);
    }
    if is_expired(&record.expires_at) {
        return SessionState::Gone(REASON_SESSION_EXPIRED);
    }

    match store.web_user_by_id(user_id).await {
        Ok(Some(user)) if user.status == USER_STATUS_ACTIVE => SessionState::Alive,
        Ok(_) => SessionState::Gone(REASON_ACCOUNT_INACTIVE),
        Err(err) => {
            tracing::warn!(error = %err, user_id, "web ws 账号状态复查失败");
            SessionState::Unknown
        }
    }
}

/// 解析 RFC3339 过期时间并判断是否已过期；解析失败按「未过期」处理，避免误踢。
fn is_expired(raw: &str) -> bool {
    match DateTime::parse_from_rfc3339(raw) {
        Ok(at) => at.with_timezone(&Utc) <= Utc::now(),
        Err(err) => {
            tracing::warn!(error = %err, expires_at = raw, "web ws 会话过期时间解析失败");
            false
        }
    }
}

// ---------------------------------------------------------------------------
// 发送helper
// ---------------------------------------------------------------------------

/// 发一个 JSON 文本帧；返回 `Err` 表示连接已不可用。
async fn send_json(socket: &mut WebSocket, payload: &Value) -> Result<(), axum::Error> {
    socket.send(payload.to_string().into()).await
}

/// 发 4401 关闭帧；发送本身失败也不再处理（连接已经坏了）。
async fn send_close(socket: &mut WebSocket, reason: &'static str) {
    let frame = CloseFrame {
        code: CLOSE_SESSION_INVALID,
        reason: reason.into(),
    };
    if let Err(err) = socket.send(Message::Close(Some(frame))).await {
        tracing::debug!(error = %err, "web ws 发送关闭帧失败");
    }
}
