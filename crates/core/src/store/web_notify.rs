//! 站内通知的公开写入口。
//!
//! `web_tx::append_notification` 是 `pub(crate)`，只给 `crate::store::web_*` 内部复用
//! （它要求调用方持有已开启的连接）。服务端在少数场景需要独立发一条通知——
//! 例如改口令后的账号安全提醒、管理员停用账号提醒——这些场景没有别的业务写要
//! 和它共事务，因此这里提供一个自带事务的公开封装。

use crate::error::AppResult;
use crate::store::{web_tx, SqliteStore};
use crate::web::NewNotification;

impl SqliteStore {
    /// 追加一条站内通知；`(user_id, dedupe_key)` 命中时静默跳过并返回 `false`。
    pub async fn append_user_notification(
        &self,
        notification: &NewNotification,
    ) -> AppResult<bool> {
        let mut tx = web_tx::begin_immediate(self.pool()).await?;
        let inserted = web_tx::append_notification(&mut tx, notification).await?;
        tx.commit().await?;
        Ok(inserted)
    }

    /// 批量追加（同一事务）：任一去重命中都跳过，返回实际写入的条数。
    pub async fn append_user_notifications(
        &self,
        notifications: &[NewNotification],
    ) -> AppResult<u64> {
        if notifications.is_empty() {
            return Ok(0);
        }
        let mut tx = web_tx::begin_immediate(self.pool()).await?;
        let mut written = 0_u64;
        for notification in notifications {
            if web_tx::append_notification(&mut tx, notification).await? {
                written += 1;
            }
        }
        tx.commit().await?;
        Ok(written)
    }
}
