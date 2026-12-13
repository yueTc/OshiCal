//! 网页端日程写入：业务写 + 变更日志 + 审计。
//!
//! 为什么单独一层
//! --------------
//! 桌面端 `/api/*` 的日程写入走 `AppService` → `SqliteStore::{upsert_schedule,
//! update_schedule, delete_schedule}`，历史上只写 `schedules` 与同步流（`sync_changes`）。
//! 网页端要求每次写操作都留痕：`web_changes`（给在线客户端增量刷新）+ `audit_events`
//! （给管理员追责）。这两个写操作依赖 `crate::store::web_tx` 里的事务级函数，
//! 而 `AppService` 无法把它们和业务写塞进同一个事务（`AppService` 拿不到连接）。
//!
//! 因此这里提供三个 `*_web_schedule` 包装：
//!
//! 1. 先调用既有 store 方法完成日程本体写入（它自己开事务、自己写 `sync_changes`）；
//! 2. 再用一个独立的 `BEGIN IMMEDIATE` 事务写入 `web_changes` 与审计事件。
//!
//! 已知取舍
//! --------
//! 两段事务之间存在极小的窗口：如果进程在第 1 步提交后、第 2 步提交前崩溃，
//! 日程改动会生效但没有对应的网页变更行与审计事件。方向是安全的 ——
//! 绝不会出现「审计声称成功、业务实际失败」的反向不一致，也不会让客户端看到
//! 尚不存在的日程。后续若要彻底闭合该窗口，需要把 `schedules` 的 INSERT/UPDATE
//! 逻辑从 `store.rs` 抽成 `pub(crate) fn *_row(conn, ..)` 形式（与
//! `web_catalog.rs` 的 `upsert_catalog_row` 同构），再由这里在单事务内调用。

use crate::error::AppResult;
use crate::models::{NewSchedule, Schedule, UpdateSchedule};
use crate::store::{web_tx, SqliteStore};
use crate::web::{AuditKey, NewChangeEntry, WebActor, CHANGE_SCHEDULE};

/// 日程实体的 `entity_type` 取值（`kind` 是变更分层，`entity_type` 是具体实体）。
const ENTITY_SCHEDULE: &str = "schedule";

impl SqliteStore {
    /// 新建日程：写库 + 变更日志 + 审计（`schedule.create`）。
    pub async fn create_web_schedule(
        &self,
        input: &NewSchedule,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<Schedule> {
        let (schedule, _created) = self.upsert_schedule(input).await?;
        self.log_schedule_write(&schedule, "schedule.create", None, actor, audit)
            .await?;
        Ok(schedule)
    }

    /// 修改日程：写库 + 变更日志 + 审计（`schedule.update`）。
    pub async fn update_web_schedule(
        &self,
        id: i64,
        update: &UpdateSchedule,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<Schedule> {
        let before = self.get_schedule(id).await.ok();
        let schedule = self.update_schedule(id, update).await?;
        let before_json = before.as_ref().and_then(value_json);
        self.log_schedule_write(&schedule, "schedule.update", before_json, actor, audit)
            .await?;
        Ok(schedule)
    }

    /// 删除日程：写库 + 变更日志 + 审计（`schedule.delete`）。
    pub async fn delete_web_schedule(
        &self,
        id: i64,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<()> {
        let before = self.get_schedule(id).await.ok();
        let streamer_id = before.as_ref().map(|value| value.streamer_id);
        self.delete_schedule(id).await?;

        let mut tx = web_tx::begin_immediate(self.pool()).await?;
        let entry = match streamer_id {
            Some(streamer_id) => {
                NewChangeEntry::delete(CHANGE_SCHEDULE, ENTITY_SCHEDULE, id.to_string())
                    .for_streamer(streamer_id)
                    .requires_subscription(true)
            }
            None => NewChangeEntry::delete(CHANGE_SCHEDULE, ENTITY_SCHEDULE, id.to_string()),
        };
        web_tx::append_web_change(&mut tx, &entry).await?;

        let mut input = actor.audit_input("schedule.delete", ENTITY_SCHEDULE, id.to_string());
        input.schedule_id = Some(id);
        input.streamer_id = streamer_id;
        input.before_json = before.as_ref().and_then(value_json);
        web_tx::append_audit(&mut tx, audit, &input).await?;
        tx.commit().await?;
        Ok(())
    }

    /// 写 `web_changes` + 审计，两件事在同一个事务里。
    async fn log_schedule_write(
        &self,
        schedule: &Schedule,
        action: &str,
        before_json: Option<String>,
        actor: &WebActor,
        audit: &AuditKey,
    ) -> AppResult<()> {
        let payload = serde_json::to_value(schedule)?;
        let entry = NewChangeEntry::upsert(
            CHANGE_SCHEDULE,
            ENTITY_SCHEDULE,
            schedule.id.to_string(),
            payload.clone(),
        )
        .for_streamer(schedule.streamer_id)
        // 日程只对「订阅了该主播」的客户端有意义，推送前服务端按订阅过滤。
        .requires_subscription(true);

        let mut tx = web_tx::begin_immediate(self.pool()).await?;
        web_tx::append_web_change(&mut tx, &entry).await?;

        let mut input = actor.audit_input(action, ENTITY_SCHEDULE, schedule.id.to_string());
        input.schedule_id = Some(schedule.id);
        input.streamer_id = Some(schedule.streamer_id);
        input.before_json = before_json;
        input.after_json = value_json(&payload);
        web_tx::append_audit(&mut tx, audit, &input).await?;

        tx.commit().await?;
        Ok(())
    }
}

/// 统一把 JSON 值序列化成文本；失败返回 `None`（审计字段是可选的，不能因此中断写操作）。
fn value_json<T: serde::Serialize>(value: &T) -> Option<String> {
    serde_json::to_string(value).ok()
}
