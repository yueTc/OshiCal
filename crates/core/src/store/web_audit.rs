//! 审计事件查询、哈希链校验与检查点（多用户网页端）。
//!
//! 职责：
//! - `audit_events` 的追加（唯一合法写法，走 [`crate::store::web_tx::append_audit`]）；
//! - 审计列表的多条件检索（管理员审计页）；
//! - 哈希链校验：`prev_hash` 串联 + `audit_recompute` 重算双保险，定位首个断裂点；
//! - 检查点：把当时的链头 `(chain_seq, event_hash)` 连同调用方算好的签名一起固化，
//!   之后即使热库被归档裁剪，也能用检查点证明「某一段没有被改写」。
//!
//! 事务边界：
//! - `append_audit_event` / `create_audit_checkpoint` 各自一个 `BEGIN IMMEDIATE` 事务，
//!   「取链头 → 写入 → 记账」在同一个写锁内完成，避免并发下两条事件拿到同一个 `chain_seq`；
//! - 查询与校验只读，直接走连接池。
//!
//! 不实现删除 / 修改：
//! - `audit_events` 上挂着 `audit_events_reject_update` / `audit_events_reject_delete` 触发器，
//!   任何 UPDATE / DELETE 都会被 `RAISE(ABORT, 'audit_events 只允许追加')` 拒绝；
//! - 热库只保留最近 180 天（docs/23 §4.19），超期数据的清理必须在**离线冷归档**流程里完成：
//!   先导出并校验归档副本，再由 DBA 在维护窗口临时摘除触发器、按 `chain_seq` 区间搬走，
//!   整个过程不经过本模块，也不在服务进程内提供任何入口。
//!
//! 密钥轮换提示：`audit_recompute` 只用传入的 `AuditKey` 重算，因此校验跨越轮换点的区间时，
//! 调用方必须提供该区间实际使用的历史密钥，或按 `audit_key_id` 分段调用本模块的校验方法。

use sqlx::{QueryBuilder, Sqlite};

use crate::error::{AppError, AppResult};
use crate::store::web_tx::{append_audit, audit_head, begin_immediate};
use crate::store::SqliteStore;
use crate::web::{
    audit_recompute, json_value, now_rfc3339, AuditCheckpointRecord, AuditEventInput,
    AuditEventRecord, AuditEventView, AuditFilter, AuditKey, AUDIT_GENESIS_HASH,
};

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

/// 审计列表单页上限。
const MAX_AUDIT_LIMIT: i64 = 500;
/// 检查点自身那条审计事件的实体类型。
const ENTITY_AUDIT_CHAIN: &str = "audit_chain";
/// 检查点审计动作（白名单内的 `audit.verify`）。
const ACTION_AUDIT_VERIFY: &str = "audit.verify";
/// 系统自身发起的审计事件用这个操作者角色，没有对应的 `web_users` 行。
const ACTOR_ROLE_SYSTEM: &str = "system";

/// 审计视图的显式列：事件本体 + 操作者邮箱。
const AUDIT_VIEW_COLUMNS: &str = "e.id, e.chain_seq, e.event_hash, e.prev_hash, e.audit_key_id, \
     e.actor_user_id, u.email AS actor_email, e.actor_role, e.action, e.entity_type, e.entity_id, \
     e.streamer_id, e.schedule_id, e.application_id, e.before_json, e.after_json, e.request_id, \
     e.created_at";

/// 审计视图的 FROM 子句：操作者可能已被匿名化 / 删除，所以用 LEFT JOIN。
const AUDIT_VIEW_FROM: &str = " FROM audit_events e \
     LEFT JOIN web_users u ON u.id = e.actor_user_id";

/// 审计记录的显式列（校验链时用，必须覆盖 `audit_recompute` 依赖的全部字段）。
const AUDIT_RECORD_COLUMNS: &str = "id, chain_seq, prev_hash, event_hash, audit_key_id, \
     actor_user_id, actor_device_id, actor_role, action, entity_type, entity_id, streamer_id, \
     schedule_id, application_id, before_json, after_json, request_id, ip_hash, created_at";

/// 检查点记录的显式列。
const AUDIT_CHECKPOINT_COLUMNS: &str = "id, chain_seq, event_hash, signature, key_id, created_at";

// ---------------------------------------------------------------------------
// 对外结果类型
// ---------------------------------------------------------------------------

/// 哈希链校验结果。
///
/// `checked` 是**通过校验**的事件条数：一旦遇到首个断裂点即停止，后面的条数不计入，
/// 这样「`ok=false` + `checked=n` + `first_bad_seq`」就能直接告诉运维人员链从哪一条开始不可信。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditVerification {
    pub ok: bool,
    pub checked: i64,
    pub from_seq: i64,
    pub to_seq: i64,
    pub first_bad_seq: Option<i64>,
}

impl AuditVerification {
    fn broken(from_seq: i64, to_seq: i64, checked: i64, bad_seq: i64) -> Self {
        Self {
            ok: false,
            checked,
            from_seq,
            to_seq,
            first_bad_seq: Some(bad_seq),
        }
    }
}

// ---------------------------------------------------------------------------
// 私有行结构
// ---------------------------------------------------------------------------

/// 一行「审计事件 + 操作者邮箱」，字段名与 `AuditEventView` 对齐。
#[derive(Debug, sqlx::FromRow)]
struct AuditEventRow {
    id: i64,
    chain_seq: i64,
    event_hash: String,
    prev_hash: String,
    audit_key_id: String,
    actor_user_id: Option<i64>,
    actor_email: Option<String>,
    actor_role: String,
    action: String,
    entity_type: String,
    entity_id: Option<String>,
    streamer_id: Option<i64>,
    schedule_id: Option<i64>,
    application_id: Option<i64>,
    before_json: Option<String>,
    after_json: Option<String>,
    request_id: Option<String>,
    created_at: String,
}

impl AuditEventRow {
    fn into_view(self) -> AuditEventView {
        AuditEventView {
            id: self.id,
            chain_seq: self.chain_seq,
            event_hash: self.event_hash,
            prev_hash: self.prev_hash,
            audit_key_id: self.audit_key_id,
            actor_user_id: self.actor_user_id,
            actor_email: self.actor_email,
            actor_role: self.actor_role,
            action: self.action,
            entity_type: self.entity_type,
            entity_id: self.entity_id,
            streamer_id: self.streamer_id,
            schedule_id: self.schedule_id,
            application_id: self.application_id,
            before_json: json_value(self.before_json.as_deref()),
            after_json: json_value(self.after_json.as_deref()),
            request_id: self.request_id,
            created_at: self.created_at,
        }
    }
}

// ---------------------------------------------------------------------------
// 内部工具
// ---------------------------------------------------------------------------

/// 按 `AuditFilter` 追加 WHERE 条件；只拼占位符，不拼用户输入。
fn push_audit_filter(qb: &mut QueryBuilder<'_, Sqlite>, filter: &AuditFilter) {
    qb.push(" WHERE 1 = 1");
    if let Some(action) = filter.action.as_deref() {
        qb.push(" AND e.action = ").push_bind(action.to_owned());
    }
    if let Some(actor_user_id) = filter.actor_user_id {
        qb.push(" AND e.actor_user_id = ").push_bind(actor_user_id);
    }
    if let Some(entity_type) = filter.entity_type.as_deref() {
        qb.push(" AND e.entity_type = ")
            .push_bind(entity_type.to_owned());
    }
    if let Some(entity_id) = filter.entity_id.as_deref() {
        qb.push(" AND e.entity_id = ")
            .push_bind(entity_id.to_owned());
    }
    if let Some(streamer_id) = filter.streamer_id {
        qb.push(" AND e.streamer_id = ").push_bind(streamer_id);
    }
    // 分页游标：只看比 before_seq 更早的事件（chain_seq 单调递增）。
    if let Some(before_seq) = filter.before_seq {
        qb.push(" AND e.chain_seq < ").push_bind(before_seq);
    }
}

/// 读出链上的指针行（`id` 依赖插入顺序，`chain_seq` 才是业务序号）。
async fn fetch_audit_record(
    conn: &mut sqlx::SqliteConnection,
    chain_seq: i64,
) -> AppResult<Option<AuditEventRecord>> {
    let sql = format!(
        "SELECT {} FROM audit_events WHERE chain_seq = ?",
        AUDIT_RECORD_COLUMNS
    );
    Ok(sqlx::query_as::<_, AuditEventRecord>(&sql)
        .bind(chain_seq)
        .fetch_optional(&mut *conn)
        .await?)
}

/// 区间起点的前驱哈希：`from_seq <= 1` 用创世哈希；否则找 `from_seq - 1` 的 `event_hash`。
///
/// 取不到（热库已归档掉前缀）时返回 `None`，此时首条事件只能校验自身哈希，
/// `prev_hash` 串联校验从第二条开始生效。
async fn expected_prev_hash(store: &SqliteStore, from_seq: i64) -> AppResult<Option<String>> {
    if from_seq <= 1 {
        return Ok(Some(AUDIT_GENESIS_HASH.to_owned()));
    }
    Ok(
        sqlx::query_scalar::<_, String>("SELECT event_hash FROM audit_events WHERE chain_seq = ?")
            .bind(from_seq - 1)
            .fetch_optional(store.pool())
            .await?,
    )
}

// ---------------------------------------------------------------------------
// 实现
// ---------------------------------------------------------------------------

impl SqliteStore {
    /// 追加一条审计事件。
    ///
    /// `chain_seq` / `prev_hash` / `event_hash` 由 `append_audit` 在写锁内计算，
    /// 本方法只负责事务边界与回读，调用方拿到的是落库后的完整记录。
    pub async fn append_audit_event(
        &self,
        audit: &AuditKey,
        input: AuditEventInput,
    ) -> AppResult<AuditEventRecord> {
        let mut tx = begin_immediate(self.pool()).await?;
        let inserted = append_audit(&mut tx, audit, &input).await?;
        let chain_seq = inserted.chain_seq;
        // `append_audit` 返回的记录 `id` 为 0，回读一次给出可直接使用的主键。
        let record = match fetch_audit_record(&mut tx, chain_seq).await? {
            Some(record) => record,
            None => inserted,
        };
        tx.commit().await?;
        Ok(record)
    }

    /// 管理员审计列表：按 `chain_seq DESC` 分页，支持动作 / 操作者 / 实体 / 主播 / 游标过滤。
    pub async fn list_audit_events(
        &self,
        filter: &AuditFilter,
        limit: i64,
    ) -> AppResult<Vec<AuditEventView>> {
        let limit = limit.clamp(1, MAX_AUDIT_LIMIT);

        let mut builder = QueryBuilder::<Sqlite>::new("SELECT ");
        builder.push(AUDIT_VIEW_COLUMNS);
        builder.push(AUDIT_VIEW_FROM);
        push_audit_filter(&mut builder, filter);
        builder.push(" ORDER BY e.chain_seq DESC LIMIT ");
        builder.push_bind(limit);

        let rows = builder
            .build_query_as::<AuditEventRow>()
            .fetch_all(self.pool())
            .await?;
        Ok(rows.into_iter().map(AuditEventRow::into_view).collect())
    }

    /// 校验 `[from_seq, to_seq]` 区间的哈希链；`to_seq` 为 `None` 时校验到链尾。
    ///
    /// 逐条做两件事：
    /// 1. `record.prev_hash` 必须等于上一条的 `event_hash`（首条对照创世哈希或前驱行）；
    /// 2. `audit_recompute(audit, &record)` 必须等于 `record.event_hash`。
    ///
    /// 任一条不满足即返回 `ok=false` 与 `first_bad_seq`，不会继续往下走。
    pub async fn verify_audit_chain(
        &self,
        audit: &AuditKey,
        from_seq: i64,
        to_seq: Option<i64>,
    ) -> AppResult<AuditVerification> {
        let from_seq = from_seq.max(1);
        let upper = to_seq.filter(|value| *value >= from_seq);

        let records: Vec<AuditEventRecord> = match upper {
            Some(to_seq) => {
                let sql = format!(
                    "SELECT {} FROM audit_events WHERE chain_seq >= ?1 AND chain_seq <= ?2 \
                     ORDER BY chain_seq ASC",
                    AUDIT_RECORD_COLUMNS
                );
                sqlx::query_as::<_, AuditEventRecord>(&sql)
                    .bind(from_seq)
                    .bind(to_seq)
                    .fetch_all(self.pool())
                    .await?
            }
            None => {
                let sql = format!(
                    "SELECT {} FROM audit_events WHERE chain_seq >= ?1 ORDER BY chain_seq ASC",
                    AUDIT_RECORD_COLUMNS
                );
                sqlx::query_as::<_, AuditEventRecord>(&sql)
                    .bind(from_seq)
                    .fetch_all(self.pool())
                    .await?
            }
        };

        // 区间上界：未指定时以实际读到的最后一条为准。
        let resolved_to = match upper {
            Some(to_seq) => to_seq,
            None => records
                .last()
                .map(|record| record.chain_seq)
                .unwrap_or_else(|| from_seq - 1),
        };

        let mut expected_prev = expected_prev_hash(self, from_seq).await?;
        let mut checked: i64 = 0;

        for record in &records {
            // 1) 串联性：篡改 / 删除中间事件会让后一条的 prev_hash 对不上。
            if let Some(prev) = expected_prev.as_deref() {
                if record.prev_hash != prev {
                    return Ok(AuditVerification::broken(
                        from_seq,
                        resolved_to,
                        checked,
                        record.chain_seq,
                    ));
                }
            }
            // 2) 自洽性：重算哈希（chain_seq 与 created_at 都参与 canonical，改号同样会失败）。
            if audit_recompute(audit, record) != record.event_hash {
                return Ok(AuditVerification::broken(
                    from_seq,
                    resolved_to,
                    checked,
                    record.chain_seq,
                ));
            }
            expected_prev = Some(record.event_hash.clone());
            checked += 1;
        }

        Ok(AuditVerification {
            ok: true,
            checked,
            from_seq,
            to_seq: resolved_to,
            first_bad_seq: None,
        })
    }

    /// 最近一个检查点（按 `chain_seq` 倒序，同日多次取最后写入的那条）。
    pub async fn latest_audit_checkpoint(&self) -> AppResult<Option<AuditCheckpointRecord>> {
        let sql = format!(
            "SELECT {} FROM audit_checkpoints ORDER BY chain_seq DESC, id DESC LIMIT 1",
            AUDIT_CHECKPOINT_COLUMNS
        );
        Ok(sqlx::query_as::<_, AuditCheckpointRecord>(&sql)
            .fetch_optional(self.pool())
            .await?)
    }

    /// 固化一个检查点：读链头 → 写 `audit_checkpoints` → 记一条 `audit.verify` 审计。
    ///
    /// `signature` 由 server 侧用外部密钥（`OSHICAL_AUDIT_CHECKPOINT_*`）算好再传进来，
    /// store 层只负责存储，不持有检查点私钥。
    pub async fn create_audit_checkpoint(
        &self,
        audit: &AuditKey,
        signature: &str,
    ) -> AppResult<AuditCheckpointRecord> {
        let signature = signature.trim().to_owned();
        if signature.is_empty() {
            return Err(AppError::validation("检查点签名不能为空"));
        }

        let mut tx = begin_immediate(self.pool()).await?;
        // 链头与检查点写入同一写锁内，保证签名指向的确实是写锁内那一瞬间的链头。
        let (chain_seq, event_hash) = audit_head(&mut tx).await?;
        let created_at = now_rfc3339();

        let inserted = sqlx::query(
            "INSERT INTO audit_checkpoints (chain_seq, event_hash, signature, key_id, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .bind(chain_seq)
        .bind(&event_hash)
        .bind(&signature)
        .bind(&audit.key_id)
        .bind(&created_at)
        .execute(&mut *tx)
        .await?;
        let id = inserted.last_insert_rowid();

        // 检查点本身也是一次审计留痕：事后能证明「这个检查点是什么时候、对哪条链头写的」。
        let input = AuditEventInput {
            actor_user_id: None,
            actor_device_id: None,
            actor_role: ACTOR_ROLE_SYSTEM.to_owned(),
            action: ACTION_AUDIT_VERIFY.to_owned(),
            entity_type: ENTITY_AUDIT_CHAIN.to_owned(),
            entity_id: Some(chain_seq.to_string()),
            streamer_id: None,
            schedule_id: None,
            application_id: None,
            before_json: None,
            after_json: Some(
                serde_json::json!({
                    "chainSeq": chain_seq,
                    "eventHash": event_hash.clone(),
                    "keyId": audit.key_id.clone(),
                })
                .to_string(),
            ),
            request_id: None,
            ip_hash: None,
            created_at: now_rfc3339(),
        };
        append_audit(&mut tx, audit, &input).await?;

        tx.commit().await?;
        Ok(AuditCheckpointRecord {
            id,
            chain_seq,
            event_hash,
            signature,
            key_id: audit.key_id.clone(),
            created_at,
        })
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::ROLE_ADMIN;

    /// 内存库：显式跑一次 Web schema 初始化，避免依赖 `store::initialize` 的调用顺序。
    async fn test_store() -> SqliteStore {
        let store = SqliteStore::in_memory().await.expect("初始化内存库");
        {
            let mut conn = store.pool().acquire().await.expect("取连接");
            crate::web::schema::initialize_web(&mut conn)
                .await
                .expect("初始化 Web schema");
        }
        store
    }

    fn test_audit_key() -> AuditKey {
        AuditKey::new("test-audit-key", b"test-audit-secret".to_vec())
    }

    /// 链头断言视图（显式列，避免在测试里依赖元组 `FromRow`）。
    #[derive(Debug, sqlx::FromRow)]
    struct ChainHeadRow {
        chain_seq: i64,
        event_hash: String,
    }

    async fn seed_admin(store: &SqliteStore, id: i64, email: &str) {
        let now = now_rfc3339();
        let display_name = format!("管理员{id}");
        sqlx::query(
            "INSERT INTO web_users (id, email, email_normalized, display_name, password_hash, \
             role, status, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'active', ?7, ?8)",
        )
        .bind(id)
        .bind(email)
        .bind(email)
        .bind(&display_name)
        .bind("test-password-hash")
        .bind(ROLE_ADMIN)
        .bind(&now)
        .bind(&now)
        .execute(store.pool())
        .await
        .expect("插入 web_users");
    }

    fn login_input(actor_user_id: i64) -> AuditEventInput {
        AuditEventInput {
            actor_user_id: Some(actor_user_id),
            actor_role: ROLE_ADMIN.to_owned(),
            action: "auth.login".to_owned(),
            entity_type: "user".to_owned(),
            entity_id: Some(actor_user_id.to_string()),
            created_at: now_rfc3339(),
            ..AuditEventInput::default()
        }
    }

    #[tokio::test]
    async fn verify_passes_for_three_chained_events() {
        let store = test_store().await;
        let audit = test_audit_key();
        seed_admin(&store, 1, "admin@example.com").await;

        for _ in 0..3 {
            store
                .append_audit_event(&audit, login_input(1))
                .await
                .expect("追加审计");
        }

        let verification = store
            .verify_audit_chain(&audit, 1, None)
            .await
            .expect("校验链");
        assert!(verification.ok);
        assert_eq!(verification.checked, 3);
        assert_eq!(verification.from_seq, 1);
        assert_eq!(verification.to_seq, 3);
        assert_eq!(verification.first_bad_seq, None);

        // 区间校验：只校验第 2 条时，锚点取第 1 条的 event_hash。
        let middle = store
            .verify_audit_chain(&audit, 2, Some(2))
            .await
            .expect("区间校验");
        assert!(middle.ok);
        assert_eq!(middle.checked, 1);
        assert_eq!(middle.from_seq, 2);
        assert_eq!(middle.to_seq, 2);
    }

    #[tokio::test]
    async fn forged_event_breaks_the_chain() {
        let store = test_store().await;
        let audit = test_audit_key();
        seed_admin(&store, 1, "admin@example.com").await;

        for _ in 0..2 {
            store
                .append_audit_event(&audit, login_input(1))
                .await
                .expect("追加审计");
        }

        // 触发器禁止 UPDATE / DELETE，所以伪造方式只能是「直接插一条假事件」。
        let head: ChainHeadRow = sqlx::query_as(
            "SELECT chain_seq, event_hash FROM audit_events ORDER BY chain_seq DESC LIMIT 1",
        )
        .fetch_one(store.pool())
        .await
        .expect("读链头");
        let forged_seq = head.chain_seq + 1;
        sqlx::query(
            "INSERT INTO audit_events (chain_seq, prev_hash, event_hash, audit_key_id, \
             actor_user_id, actor_role, action, entity_type, entity_id, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(forged_seq)
        .bind(&head.event_hash)
        .bind("ff".repeat(32))
        .bind(audit.key_id.clone())
        .bind(Some(1_i64))
        .bind(ROLE_ADMIN)
        .bind("auth.login")
        .bind("user")
        .bind(Some("1".to_owned()))
        .bind(now_rfc3339())
        .execute(store.pool())
        .await
        .expect("插入伪造事件");

        let verification = store
            .verify_audit_chain(&audit, 1, None)
            .await
            .expect("校验链");
        assert!(!verification.ok);
        assert_eq!(verification.checked, 2);
        assert_eq!(verification.first_bad_seq, Some(forged_seq));
    }

    #[tokio::test]
    async fn wrong_key_fails_at_first_event() {
        let store = test_store().await;
        let audit = test_audit_key();
        seed_admin(&store, 1, "admin@example.com").await;
        for _ in 0..2 {
            store
                .append_audit_event(&audit, login_input(1))
                .await
                .expect("追加审计");
        }

        let other_key = AuditKey::new("test-audit-key", b"another-secret".to_vec());
        let verification = store
            .verify_audit_chain(&other_key, 1, None)
            .await
            .expect("校验链");
        assert!(!verification.ok);
        assert_eq!(verification.checked, 0);
        assert_eq!(verification.first_bad_seq, Some(1));
    }

    #[tokio::test]
    async fn audit_rows_reject_update_and_delete() {
        let store = test_store().await;
        let audit = test_audit_key();
        seed_admin(&store, 1, "admin@example.com").await;
        store
            .append_audit_event(&audit, login_input(1))
            .await
            .expect("追加审计");

        let update = sqlx::query("UPDATE audit_events SET actor_role = 'tampered'")
            .execute(store.pool())
            .await;
        assert!(update.is_err(), "触发器必须拒绝 UPDATE");

        let delete = sqlx::query("DELETE FROM audit_events")
            .execute(store.pool())
            .await;
        assert!(delete.is_err(), "触发器必须拒绝 DELETE");
    }

    #[tokio::test]
    async fn checkpoint_records_head_and_is_readable_back() {
        let store = test_store().await;
        let audit = test_audit_key();
        seed_admin(&store, 1, "admin@example.com").await;
        for _ in 0..2 {
            store
                .append_audit_event(&audit, login_input(1))
                .await
                .expect("追加审计");
        }

        let checkpoint = store
            .create_audit_checkpoint(&audit, "fixture-signature")
            .await
            .expect("写检查点");
        assert_eq!(checkpoint.chain_seq, 2);
        assert_eq!(checkpoint.key_id, "test-audit-key");
        assert_eq!(checkpoint.signature, "fixture-signature");

        let latest = store
            .latest_audit_checkpoint()
            .await
            .expect("读检查点")
            .expect("必须存在检查点");
        assert_eq!(latest.id, checkpoint.id);
        assert_eq!(latest.event_hash, checkpoint.event_hash);

        // 检查点自身写了一条 audit.verify，链仍然完整（3 条）。
        let verification = store
            .verify_audit_chain(&audit, 1, None)
            .await
            .expect("校验链");
        assert!(verification.ok);
        assert_eq!(verification.checked, 3);

        let verify_events: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action = ?1")
                .bind(ACTION_AUDIT_VERIFY)
                .fetch_one(store.pool())
                .await
                .expect("查询检查点审计");
        assert_eq!(verify_events, 1);
    }

    #[tokio::test]
    async fn list_audit_events_filters_and_orders() {
        let store = test_store().await;
        let audit = test_audit_key();
        seed_admin(&store, 1, "admin@example.com").await;
        store
            .append_audit_event(&audit, login_input(1))
            .await
            .expect("追加 auth.login");
        store
            .append_audit_event(&audit, login_input(1))
            .await
            .expect("追加 auth.login");

        let filter = AuditFilter {
            action: Some("auth.login".to_owned()),
            actor_user_id: Some(1),
            ..AuditFilter::default()
        };
        let rows = store
            .list_audit_events(&filter, 10)
            .await
            .expect("审计列表");
        assert_eq!(rows.len(), 2);
        // chain_seq DESC：最新的排在前面。
        assert!(rows[0].chain_seq > rows[1].chain_seq);
        // LEFT JOIN web_users 填充操作者邮箱。
        assert_eq!(rows[0].actor_email.as_deref(), Some("admin@example.com"));

        let paged = store
            .list_audit_events(
                &AuditFilter {
                    before_seq: Some(rows[0].chain_seq),
                    ..AuditFilter::default()
                },
                10,
            )
            .await
            .expect("游标分页");
        assert_eq!(paged.len(), 1);
        assert_eq!(paged[0].chain_seq, rows[1].chain_seq);

        let empty = store
            .list_audit_events(
                &AuditFilter {
                    action: Some("streamer_application.approve".to_owned()),
                    ..AuditFilter::default()
                },
                10,
            )
            .await
            .expect("空结果");
        assert!(empty.is_empty());
    }
}
