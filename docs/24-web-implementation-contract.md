# OshiCal 多用户 Web 端 · 实施契约（施工图）

> 本文是 `docs/23-multiuser-web-platform-plan.md` 的施工级展开。**所有并行工作的智能体都必须以本文为准**，
> 遇到本文未覆盖的细节，先读设计文档；两者冲突时以设计文档为准，并在提交说明里标注。
>
> 版本：v1（已冻结共享层）。冻结后共享层只允许 lead 修改。

---

## 0. 硬规则（违反即返工）

1. **禁止构建**：不得执行 `cargo build/test/check/clippy/run`、`npm run build`、`npx tauri *`、`docker build`。
   本机只做源码编辑与静态阅读，验证交 CI。写完代码请自行逐行复核类型与借用。
2. **文件所有权**：只能改自己名下的文件（见 §1）。需要改别人的文件或共享层，先在交付说明里写清楚，不要直接动。
3. **不加依赖**：依赖已在根 `Cargo.toml` 加好（`argon2`、`hmac`、`rand`、`subtle`）。
   不要再往任何 `Cargo.toml` 里加东西；确实需要时在交付说明里提出。
4. **错误码固定**：只用 `oshical_core::web` 里定义的 `ERR_*` 常量。HTTP 状态映射集中在
   `server/src/web/error.rs::map_domain_code`，store 侧用
   `AppError::External { code: ERR_XXX.to_owned(), message }` 抛领域错误。
5. **时间**：数据库里一律 RFC3339 UTC 字符串，用 `oshical_core::web::now_rfc3339()` 生成。
   不要引入本地时区字符串。
6. **命名**：数据库 snake_case；对外 JSON camelCase（DTO 已带 `#[serde(rename_all = "camelCase")]`）。
7. **事务**：任何「改业务表 + 记审计/变更/通知 + 提权版本」的组合必须在一个
   `BEGIN IMMEDIATE` 事务里（用 `crate::store::web_tx::begin_immediate(&self.pool)`）。
8. **审计不可变**：`audit_events` 上有 `BEFORE UPDATE/DELETE` 触发器，任何删除/更新都会被 SQLite 拒绝。
9. **不泄漏枚举**：普通用户访问不存在的资源与无权资源，一律 `404 NOT_FOUND`；
   管理员接口才允许 `403 PERMISSION_DENIED`。
10. **中文注释**：注释、错误消息用中文；标识符用英文。

---

## 1. 文件所有权

| 归属 | 文件 | 内容 |
| --- | --- | --- |
| lead（已冻结） | `crates/core/src/web/mod.rs` | 行结构、DTO、输入结构、常量、审计哈希链 |
| lead（已冻结） | `crates/core/src/web/schema.rs` | `WEB_SCHEMA` 建表 + `initialize_web` |
| lead（已冻结） | `crates/core/src/web/password.rs` | Argon2id、HMAC 令牌、OTP |
| lead（已冻结） | `crates/core/src/store/web_tx.rs` | 事务级共享写：审计、变更、通知、权限版本 |
| lead（已冻结） | `server/src/web/{mod,config,error,cookies,session}.rs` | 路由装配、运行时、错误、Cookie、会话中间件 |
| **A1** | `crates/core/src/store/web_auth.rs` | 用户、会话、验证码、设备、幂等回执、web_settings |
| **A2** | `crates/core/src/store/web_catalog.rs` | 目录、维护员授权、订阅、变更流、权限快照 |
| **A3** | `crates/core/src/store/web_applications.rs`<br>`crates/core/src/store/web_audit.rs` | 申请与审核事务、审计查询与校验 |
| **A4** | `crates/core/src/store/web_content.rs` | 公告、已读、通知、反馈、AI 凭据、我的动态 |
| **A5** | `server/src/web/{auth,access,captcha,email}.rs` | 注册登录找回、主播级授权判定、Turnstile、发信 |
| **A6** | `server/src/web/{api_user,ws}.rs` | 用户端 HTTP 处理器 + WebSocket 推送 |
| **A7** | `server/src/web/api_admin.rs` | 管理端 HTTP 处理器 |
| **A8** | `src/web/**`、`web.html` | 网页端前端 |
| lead | `crates/core/src/store.rs`、`server/src/{api,runtime,lib,config}.rs`、`server/tests/*`、`vite.config.ts`、`docs/*` | 接线与验收 |

`crates/core/src/store.rs` 里 lead 会加：

```rust
mod web_applications;
mod web_audit;
mod web_auth;
mod web_catalog;
mod web_content;
mod web_tx;
```

并在 `initialize()` 的 `BEGIN IMMEDIATE` 事务里调用
`crate::web::schema::initialize_web(&mut *tx).await?`。
**各模块不要自己声明的 `mod`，也不要改 `store.rs`。**

---

## 2. 已冻结的共享层（只读）

### 2.1 `crates/core/src/web/mod.rs`

常量：`ROLE_USER/ROLE_ADMIN`、`USER_STATUS_*`、`CATALOG_*`、`APPLICATION_*`、`CODE_PURPOSE_*`、
`ANNOUNCEMENT_*`、`FEEDBACK_*`、`MANAGER_SOURCE_*`、`NOTIFICATION_*`、`CHANGE_*`、`OPERATION_*`、
全部 `ERR_*`、`AUDIT_ACTIONS`（白名单，`is_known_audit_action` 校验）。

工具：`now_rfc3339()`、`sha256_hex()`、`hex_lower()`、`normalize_email()`、`validate_password()`、
`is_valid_device_id()`、`redact_email()`、`mask_api_key()`、`json_value()`。

行结构（`sqlx::FromRow`，字段与列名一一对应）：
`WebUserRecord`、`WebSessionRecord`、`AuthCodeRecord`、`WebDeviceRecord`、`MutationReceiptRecord`、
`CatalogRecord`、`SubscriptionRecord`、`ManagerRecord`、`ApplicationRecord`、`AnnouncementRecord`、
`NotificationRecord`、`FeedbackTicketRecord`、`FeedbackReplyRecord`、`AiCredentialRecord`、
`AuditEventRecord`、`WebChangeRecord`、`AuditCheckpointRecord`。

DTO（camelCase，直接作为 `data` 返回）：`WebUserView`、`WebSessionView`、`CatalogEntryView`、
`SubscriptionView`、`ManagedStreamerView`、`ManagerView`、`ApplicationView`、`AnnouncementView`、
`NotificationView`、`FeedbackReplyView`、`FeedbackTicketView`、`AiCredentialView`、`AuditEventView`、
`ActivityItem`、`PermissionSnapshot`、`WebChangeEntry`、`WebChangesPage`、`WebBootstrap`、
`MutationReceipt`、`SetupStatus`、`PublicAuthConfig`。

输入结构：`NewWebUser`、`NewWebSession`、`NewAuthCode`、`NewWebDevice`、`NewApplication`、
`WebUserFilter`、`ApplicationFilter`、`AuditFilter`、`FeedbackFilter`、`NewChangeEntry`、
`NewNotification`、`WebActor`、`MutationKey`、`SubscriptionPatch`、`AuditEventInput`、`AuditKey`。

> `WebActor::audit_input(action, entity_type, entity_id)` 返回填好 actor/request_id/ip_hash/created_at 的
> `AuditEventInput`，写业务代码时用它再补 `before_json`/`after_json`/`streamer_id` 等字段。

### 2.2 `crates/core/src/store/web_tx.rs`

```rust
pub(crate) async fn begin_immediate(pool: &SqlitePool) -> AppResult<Transaction<'_, Sqlite>>;
pub(crate) async fn bump_permission_version(conn: &mut SqliteConnection) -> AppResult<i64>;
pub(crate) async fn permission_version(conn: &mut SqliteConnection) -> AppResult<i64>;
pub(crate) async fn append_web_change(conn: &mut SqliteConnection, entry: &NewChangeEntry) -> AppResult<i64>;
pub(crate) async fn append_notification(conn: &mut SqliteConnection, notification: &NewNotification) -> AppResult<bool>;
pub(crate) async fn append_audit(conn: &mut SqliteConnection, key: &AuditKey, input: &AuditEventInput) -> AppResult<AuditEventRecord>;
pub(crate) async fn audit_head(conn: &mut SqliteConnection) -> AppResult<(i64, String)>;
pub(crate) fn sha256_hex(bytes: &[u8]) -> String;
pub(crate) fn random_hex(bytes: usize) -> String;
```

### 2.3 `crates/core/src/web/password.rs`

```rust
pub fn generate_token(bytes: usize) -> String;   // base64url 无填充
pub fn generate_otp() -> String;                 // 6 位数字
pub fn hash_password(password: &str) -> AppResult<String>;   // Argon2id PHC
pub fn verify_password(password_hash: &str, password: &str) -> bool;
pub fn hash_token(pepper: &[u8], context: &[u8], token: &str) -> String;  // HMAC-SHA256 hex
pub fn verify_token_hash(expected_hex: &str, pepper: &[u8], context: &[u8], token: &str) -> bool;
pub fn fingerprint(pepper: &[u8], context: &[u8], value: &str) -> String;
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool;
pub fn random_bytes(length: usize) -> Vec<u8>;
// 上下文常量：TOKEN_CONTEXT_SESSION / TOKEN_CONTEXT_CSRF / TOKEN_CONTEXT_CODE
//             TOKEN_CONTEXT_IP / TOKEN_CONTEXT_USER_AGENT
```

### 2.4 数据表（`crates/core/src/web/schema.rs`，节选列名）

`web_users(id,email,email_normalized,display_name,password_hash,role,status,email_verified_at,
last_login_at,failed_login_count,locked_until,disabled_at,deleted_at,anonymized_at,created_at,updated_at)`

`user_sessions(id,user_id,token_hash,csrf_hash,created_at,last_seen_at,expires_at,revoked_at,ip_hash,user_agent_hash)`

`auth_codes(id,email,purpose,code_hash,expires_at,attempt_count,consumed_at,request_ip_hash,created_at)`

`user_streamers(id,user_id,streamer_id,schedule_enabled,live_notify_enabled,live_stats_enabled,created_at,updated_at)`

`streamer_catalog(id,streamer_id,catalog_status,sort_order,created_by,archived_by,archived_at,created_at,updated_at)`

`streamer_managers(id,user_id,streamer_id,active,source,application_id,granted_by,granted_at,revoked_by,revoked_at,created_at,updated_at)`
（部分唯一索引：`(user_id, streamer_id) WHERE active = 1`）

`streamer_applications(id,applicant_user_id,requested_mid,requested_name,requested_avatar_url,source_url,
reason,status,canonical_streamer_id,reviewed_by,reviewed_at,review_message,created_at,updated_at)`

`ai_credentials(id,name,provider,base_url,model,encrypted_api_key,key_nonce,key_version,enabled,is_default,
last_test_at,last_test_status,last_error,created_by,created_at,updated_at)`

`announcements(id,title,body,status,pinned,created_by,updated_by,published_at,created_at,updated_at)`

`announcement_reads(user_id,announcement_id,read_at)`、`feedback_tickets(id,user_id,category,subject,body,status,priority,created_at,updated_at)`、
`feedback_replies(id,ticket_id,author_id,body,is_admin,created_at)`、
`audit_events(id,chain_seq,prev_hash,event_hash,audit_key_id,actor_user_id,actor_device_id,actor_role,action,
entity_type,entity_id,streamer_id,schedule_id,application_id,before_json,after_json,request_id,ip_hash,created_at)`、
`audit_checkpoints(id,chain_seq,event_hash,signature,key_id,created_at)`、
`web_devices(id,user_id,device_id,name,platform,app_version,last_seen_at,last_ack_seq,created_at,revoked_at)`、
`web_mutation_receipts(id,user_id,device_id,mutation_id,entity_type,operation,request_hash,result_json,applied_at,created_at)`、
`web_changes(seq,kind,entity_type,entity_id,operation,streamer_id,user_id,requires_subscription,payload_json,created_at)`、
`user_notifications(id,user_id,kind,title,body,related_type,related_id,dedupe_key,read_at,created_at,expires_at)`、
`web_settings(key,value,updated_at)`（键：`permission_version`、`setup_closed`、`registration_enabled`）、
`schema_migrations(version,name,checksum,applied_at)`。

既有业务表（只读为主，用于 JOIN）：

- `streamers(id, mid UNIQUE, name, avatar_url, room_id, live_url, sort_order, revision, ...)`；
- `schedules(id, streamer_id, title, start_at, end_at, room_url, ..., revision, cancelled, ...)`；
- `weekly_schedule_rules(id, rule_key, streamer_id, title, weekdays_mask, start_time, end_time, ...)`。

---

## 3. Core store 接口（按智能体拆分）

> 所有方法都是 `impl SqliteStore` 上的 `pub async fn`（除非标注 `pub(crate) fn` 自由函数）。
> 参数里的 `actor: &WebActor`、`audit: &AuditKey` 表示该写入必须写审计；
> 返回 `AppResult<...>`；查询用 `sqlx::query_as::<_, XRecord>`。

### 3.1 A1 · `store/web_auth.rs`

```rust
pub struct WebLoginFailure { pub failed_count: i64, pub locked_until: Option<String> }
pub struct AuthCodeUsage { pub email_count: i64, pub ip_count: i64 }

// web_settings
pub async fn web_setting(&self, key: &str) -> AppResult<Option<String>>;
pub async fn set_web_setting(&self, key: &str, value: &str) -> AppResult<()>;
pub async fn web_permission_version(&self) -> AppResult<i64>;
pub async fn admin_user_count(&self) -> AppResult<i64>;
pub async fn setup_closed(&self) -> AppResult<bool>;
pub async fn close_setup(&self) -> AppResult<()>;

// 用户
pub async fn create_web_user(&self, input: &NewWebUser) -> AppResult<WebUserRecord>;
pub async fn web_user_by_id(&self, id: i64) -> AppResult<Option<WebUserRecord>>;
pub async fn web_user_by_email(&self, email_normalized: &str) -> AppResult<Option<WebUserRecord>>;
pub async fn set_web_user_password(&self, id: i64, password_hash: &str) -> AppResult<()>;
pub async fn update_web_user_display_name(&self, id: i64, display_name: &str) -> AppResult<WebUserRecord>;
pub async fn update_web_user_role(&self, id: i64, role: &str) -> AppResult<WebUserRecord>;
pub async fn record_web_login_success(&self, id: i64, ip_hash: Option<&str>) -> AppResult<()>;
pub async fn record_web_login_failure(&self, id: i64, max_attempts: i64, lock_seconds: i64) -> AppResult<WebLoginFailure>;
pub async fn reset_web_login_failures(&self, id: i64) -> AppResult<()>;
pub async fn set_web_user_status(&self, id: i64, status: &str) -> AppResult<WebUserRecord>;
pub async fn anonymize_web_user(&self, id: i64) -> AppResult<()>;
pub async fn list_web_users(&self, filter: &WebUserFilter, limit: i64, offset: i64)
    -> AppResult<(Vec<WebUserView>, i64)>;
pub async fn other_active_admin_ids(&self, exclude: i64) -> AppResult<Vec<i64>>;

// 会话
pub async fn create_web_session(&self, input: &NewWebSession) -> AppResult<i64>;
pub async fn web_session_by_token(&self, token_hash: &str)
    -> AppResult<Option<(WebSessionRecord, WebUserRecord)>>;
pub async fn web_session_by_id(&self, id: i64) -> AppResult<Option<WebSessionRecord>>;
pub async fn touch_web_session_if_stale(&self, id: i64, min_interval_secs: i64) -> AppResult<()>;
pub async fn revoke_web_session(&self, id: i64) -> AppResult<bool>;
pub async fn revoke_web_user_sessions(&self, user_id: i64, except_session_id: Option<i64>) -> AppResult<u64>;
pub async fn list_web_sessions(&self, user_id: i64) -> AppResult<Vec<WebSessionRecord>>;
pub async fn prune_web_sessions(&self) -> AppResult<u64>;

// 验证码与限流
pub async fn create_auth_code(&self, input: &NewAuthCode) -> AppResult<i64>;
pub async fn latest_auth_code(&self, email: &str, purpose: &str) -> AppResult<Option<AuthCodeRecord>>;
pub async fn count_auth_codes(&self, purpose: &str, email: &str, ip_hash: Option<&str>, since: &str)
    -> AppResult<AuthCodeUsage>;
pub async fn increment_auth_code_attempt(&self, id: i64) -> AppResult<i64>;
pub async fn consume_auth_code(&self, id: i64) -> AppResult<bool>;
pub async fn invalidate_auth_codes(&self, email: &str, purpose: &str) -> AppResult<u64>;
pub async fn prune_auth_codes(&self) -> AppResult<u64>;

// 设备
pub async fn upsert_web_device(&self, input: &NewWebDevice) -> AppResult<()>;
pub async fn web_device(&self, user_id: i64, device_id: &str) -> AppResult<Option<WebDeviceRecord>>;
pub async fn list_web_devices(&self, user_id: i64) -> AppResult<Vec<WebDeviceRecord>>;
pub async fn ack_web_device(&self, user_id: i64, device_id: &str, seq: i64) -> AppResult<()>;
pub async fn revoke_web_device(&self, user_id: i64, device_id: &str) -> AppResult<bool>;

// 幂等回执
pub async fn mutation_receipt(&self, user_id: i64, mutation_id: &str) -> AppResult<Option<MutationReceiptRecord>>;
pub async fn save_mutation_receipt(&self, user_id: i64, device_id: &str, mutation_id: &str,
    entity_type: &str, operation: &str, request_hash: &str, result_json: &str) -> AppResult<()>;
pub async fn prune_mutation_receipts(&self, older_than: &str) -> AppResult<u64>;
```

要点：

- `create_web_user` 必须把邮箱唯一冲突转成 `AppError::External { code: ERR_EMAIL_TAKEN }`；
- `record_web_login_failure` 达到 `max_attempts` 时写 `locked_until = now + lock_seconds`，返回失败次数与锁定时间；
- `list_web_users` 的 `WebUserView` 需带上 `subscription_count` / `managed_streamer_count` /
  `open_application_count`（子查询统计）；
- `web_session_by_token` 用一条 JOIN 取会话与用户，`revoked_at IS NULL` 不必在 SQL 里过滤（中间件判断）；
- `count_auth_codes` 分别返回「同邮箱」与「同 IP」的条数，供 60s / 每日 10 次 / 每日 30 次三档限流使用；
- `upsert_web_device` 用 `ON CONFLICT(user_id, device_id) DO UPDATE SET last_seen_at=?...`。

### 3.2 A2 · `store/web_catalog.rs`

```rust
pub async fn list_catalog(&self, include_hidden: bool) -> AppResult<Vec<CatalogEntryView>>;
pub async fn catalog_record(&self, streamer_id: i64) -> AppResult<Option<CatalogRecord>>;
pub async fn catalog_view(&self, streamer_id: i64) -> AppResult<Option<CatalogEntryView>>;
pub async fn upsert_catalog_entry(&self, streamer_id: i64, status: &str, sort_order: i64,
    actor: &WebActor, audit: &AuditKey) -> AppResult<CatalogEntryView>;
pub async fn set_catalog_status(&self, streamer_id: i64, status: &str,
    actor: &WebActor, audit: &AuditKey) -> AppResult<CatalogEntryView>;

pub async fn list_managed_streamers(&self, user_id: i64, include_revoked: bool)
    -> AppResult<Vec<ManagedStreamerView>>;
pub async fn list_streamer_managers(&self, streamer_id: i64) -> AppResult<Vec<ManagerView>>;
pub async fn grant_streamer_manager(&self, user_id: i64, streamer_id: i64, source: &str,
    application_id: Option<i64>, actor: &WebActor, audit: &AuditKey) -> AppResult<()>;
pub async fn revoke_streamer_manager(&self, user_id: i64, streamer_id: i64,
    actor: &WebActor, audit: &AuditKey) -> AppResult<bool>;
pub async fn can_manage_streamer(&self, user_id: i64, streamer_id: i64) -> AppResult<bool>;
pub async fn managed_streamer_ids(&self, user_id: i64) -> AppResult<Vec<i64>>;

pub async fn list_subscriptions(&self, user_id: i64) -> AppResult<Vec<SubscriptionView>>;
pub async fn subscription_view(&self, user_id: i64, streamer_id: i64) -> AppResult<Option<SubscriptionView>>;
pub async fn add_subscription(&self, user_id: i64, streamer_id: i64, actor: &WebActor,
    audit: &AuditKey, mutation: Option<&MutationKey>) -> AppResult<(SubscriptionView, bool)>;
pub async fn update_subscription(&self, user_id: i64, streamer_id: i64, patch: &SubscriptionPatch,
    actor: &WebActor, audit: &AuditKey) -> AppResult<SubscriptionView>;
pub async fn remove_subscription(&self, user_id: i64, streamer_id: i64, actor: &WebActor,
    audit: &AuditKey) -> AppResult<bool>;
pub async fn subscribed_streamer_ids(&self, user_id: i64) -> AppResult<Vec<i64>>;
pub async fn permission_snapshot(&self, user_id: i64) -> AppResult<PermissionSnapshot>;

pub async fn latest_web_change_seq(&self) -> AppResult<i64>;
pub async fn web_changes_after(&self, user_id: i64, cursor: i64, limit: i64) -> AppResult<WebChangesPage>;
pub async fn prune_web_changes(&self, older_than: &str) -> AppResult<u64>;

// 供 A3 的审核事务复用（同 crate，直接调用，不另起事务）
pub(crate) async fn upsert_catalog_row(conn: &mut SqliteConnection, streamer_id: i64,
    status: &str, actor_id: i64) -> AppResult<()>;
pub(crate) async fn grant_manager_row(conn: &mut SqliteConnection, user_id: i64, streamer_id: i64,
    source: &str, application_id: Option<i64>, granted_by: i64) -> AppResult<()>;
pub(crate) async fn insert_subscription_row(conn: &mut SqliteConnection, user_id: i64,
    streamer_id: i64) -> AppResult<()>;
```

要点：

- 订阅视图 JOIN `streamers` 取 `mid/name/avatar_url/room_id/live_url/sort_order/revision`；
- `add_subscription` 前置校验：目录必须 `listed`（否则 `ERR_STREAMER_NOT_AVAILABLE`），
  已订阅时返回 `(view, false)` 保持幂等；成功时写 `subscription.create` 审计、`CHANGE_SUBSCRIPTION` 变更、
  提升 `permission_version`；
- `update_subscription` 的 `patch.revision` 与服务端不一致时抛 `ERR_REVISION_CONFLICT`；
- `web_changes_after` 只返回该用户可见的行：
  `user_id = ? OR user_id IS NULL`，且 `user_id IS NULL` 的行需要
  `requires_subscription = 0 OR streamer_id IN (用户有效订阅)`，另外目录类变更只输出 `listed/unlisted/archived`
  的可见性差异；`cursor` 早于最小保留 `seq` 时 `reset_required = true`；
- `payload_json` 用对应 DTO 的 `serde_json::to_string` 写入。

### 3.3 A3 · `store/web_applications.rs` + `store/web_audit.rs`

```rust
// 申请
pub async fn create_application(&self, input: &NewApplication, actor: &WebActor,
    audit: &AuditKey) -> AppResult<ApplicationView>;
pub async fn list_applications(&self, filter: &ApplicationFilter, limit: i64, offset: i64)
    -> AppResult<(Vec<ApplicationView>, i64)>;
pub async fn application_record(&self, id: i64) -> AppResult<Option<ApplicationRecord>>;
pub async fn application_view(&self, id: i64) -> AppResult<Option<ApplicationView>>;
pub async fn supplement_application(&self, id: i64, applicant_user_id: i64, reason: &str,
    source_url: Option<&str>, actor: &WebActor, audit: &AuditKey) -> AppResult<ApplicationView>;
pub async fn cancel_application(&self, id: i64, applicant_user_id: i64, actor: &WebActor,
    audit: &AuditKey) -> AppResult<ApplicationView>;
pub async fn reject_application(&self, id: i64, message: &str, actor: &WebActor,
    audit: &AuditKey) -> AppResult<ApplicationView>;
pub async fn request_application_info(&self, id: i64, message: &str, actor: &WebActor,
    audit: &AuditKey) -> AppResult<ApplicationView>;
pub async fn approve_application(&self, id: i64, streamer_id: i64, message: Option<&str>,
    actor: &WebActor, audit: &AuditKey) -> AppResult<ApplicationView>;

// 审计
pub struct AuditVerification {
    pub ok: bool,
    pub checked: i64,
    pub from_seq: i64,
    pub to_seq: i64,
    pub first_bad_seq: Option<i64>,
}
pub async fn append_audit_event(&self, audit: &AuditKey, input: AuditEventInput)
    -> AppResult<AuditEventRecord>;
pub async fn list_audit_events(&self, filter: &AuditFilter, limit: i64)
    -> AppResult<Vec<AuditEventView>>;
pub async fn verify_audit_chain(&self, audit: &AuditKey, from_seq: i64, to_seq: Option<i64>)
    -> AppResult<AuditVerification>;
pub async fn latest_audit_checkpoint(&self) -> AppResult<Option<AuditCheckpointRecord>>;
pub async fn create_audit_checkpoint(&self, audit: &AuditKey, signature: &str)
    -> AppResult<AuditCheckpointRecord>;
```

要点：

- `create_application` 在事务里完成：唯一性检查（同用户同 mid 已有 pending/need_info → `ERR_APPLICATION_DUPLICATE`）、
  插入申请、写 `CHANGE_APPLICATION`（带 `user_id`）、写审计 `streamer_application.create`；
- `approve_application` 单一事务依次执行：
  1. 读申请并校验状态属于 `pending|need_info`（否则 `ERR_APPLICATION_INVALID_STATE`）；
  2. `upsert_catalog_row(tx, streamer_id, "listed", actor.user_id)`；
  3. `grant_manager_row(tx, applicant, streamer_id, "application_approval", Some(id), actor.user_id)`；
  4. `insert_subscription_row(tx, applicant, streamer_id)`；
  5. 更新申请 `status='approved'`、`canonical_streamer_id`、`reviewed_by/at/message`；
  6. `append_notification`（`kind=application_update`，`dedupe_key=format!("app:{}:approved", id)`）；
  7. `append_web_change`（目录 + 订阅 + 申请三条）；
  8. `bump_permission_version(tx)`；
  9. 审计 `streamer_application.approve`（`after_json` 包含 streamer_id / user_id）。
- `reject_application` / `request_application_info` 同样走事务并写通知与审计；
- `verify_audit_chain` 从 `from_seq` 起按 `chain_seq` 升序重算 `event_hash`，与 `prev_hash` 串联比对，
  首个不匹配返回 `ok=false` 与该 `chain_seq`；
- `create_audit_checkpoint` 生成 `{chain_seq, event_hash, key_id, created_at}` 的 HMAC 签名（用 `AuditKey` 对
  `chain_seq|event_hash|created_at` 做 `hash(prev = AUDIT_GENESIS_HASH, canonical)` 复用现有能力即可），
  写 `audit_checkpoints` 并写审计 `audit.verify`；
- `list_audit_events` 支持 `action/actor_user_id/entity_type/entity_id/streamer_id/before_seq` 过滤，
  按 `chain_seq DESC`，`actor_email` 用 LEFT JOIN `web_users` 填充。

### 3.4 A4 · `store/web_content.rs`

```rust
pub struct NewAiCredential {
    pub name: String, pub provider: String, pub base_url: String, pub model: String,
    pub encrypted_api_key: String, pub key_nonce: String, pub created_by: i64,
}
pub struct AiCredentialPatch {
    pub name: Option<String>, pub provider: Option<String>, pub base_url: Option<String>,
    pub model: Option<String>, pub encrypted_api_key: Option<String>, pub key_nonce: Option<String>,
    pub enabled: Option<bool>, pub is_default: Option<bool>,
}

// 公告
pub async fn list_announcements(&self, user_id: Option<i64>, include_unpublished: bool,
    limit: i64, offset: i64) -> AppResult<(Vec<AnnouncementView>, i64)>;
pub async fn announcement_record(&self, id: i64) -> AppResult<Option<AnnouncementRecord>>;
pub async fn create_announcement(&self, title: &str, body: &str, pinned: bool,
    actor: &WebActor, audit: &AuditKey) -> AppResult<AnnouncementView>;
pub async fn update_announcement(&self, id: i64, title: Option<&str>, body: Option<&str>,
    pinned: Option<bool>, actor: &WebActor, audit: &AuditKey) -> AppResult<AnnouncementView>;
pub async fn set_announcement_status(&self, id: i64, status: &str, actor: &WebActor,
    audit: &AuditKey) -> AppResult<AnnouncementView>;
pub async fn delete_announcement(&self, id: i64, actor: &WebActor, audit: &AuditKey) -> AppResult<bool>;
pub async fn mark_announcement_read(&self, user_id: i64, announcement_id: i64) -> AppResult<()>;
pub async fn mark_all_announcements_read(&self, user_id: i64) -> AppResult<u64>;
pub async fn unread_announcement_count(&self, user_id: i64) -> AppResult<i64>;

// 通知
pub async fn list_notifications(&self, user_id: i64, limit: i64, offset: i64)
    -> AppResult<(Vec<NotificationView>, i64)>;
pub async fn mark_notification_read(&self, user_id: i64, notification_id: i64) -> AppResult<bool>;
pub async fn mark_all_notifications_read(&self, user_id: i64) -> AppResult<u64>;
pub async fn unread_notification_count(&self, user_id: i64) -> AppResult<i64>;

// 反馈
pub async fn create_feedback_ticket(&self, user_id: i64, category: &str, subject: &str, body: &str,
    actor: &WebActor, audit: &AuditKey) -> AppResult<FeedbackTicketView>;
pub async fn list_feedback_tickets(&self, filter: &FeedbackFilter, limit: i64, offset: i64)
    -> AppResult<(Vec<FeedbackTicketView>, i64)>;
pub async fn feedback_ticket_record(&self, id: i64) -> AppResult<Option<FeedbackTicketRecord>>;
pub async fn feedback_ticket_view(&self, id: i64) -> AppResult<Option<FeedbackTicketView>>;
pub async fn add_feedback_reply(&self, ticket_id: i64, author_id: i64, body: &str, is_admin: bool,
    actor: &WebActor, audit: &AuditKey) -> AppResult<FeedbackReplyView>;
pub async fn set_feedback_status(&self, id: i64, status: &str, actor: &WebActor,
    audit: &AuditKey) -> AppResult<FeedbackTicketView>;
pub async fn count_feedback_since(&self, user_id: i64, since: &str) -> AppResult<i64>;

// AI 凭据（密文由 server 侧 SecretVault 生成，store 只存）
pub async fn list_ai_credentials(&self) -> AppResult<Vec<AiCredentialRecord>>;
pub async fn ai_credential(&self, id: i64) -> AppResult<Option<AiCredentialRecord>>;
pub async fn create_ai_credential(&self, input: &NewAiCredential, actor: &WebActor,
    audit: &AuditKey) -> AppResult<AiCredentialRecord>;
pub async fn update_ai_credential(&self, id: i64, patch: &AiCredentialPatch, actor: &WebActor,
    audit: &AuditKey) -> AppResult<AiCredentialRecord>;
pub async fn delete_ai_credential(&self, id: i64, actor: &WebActor, audit: &AuditKey) -> AppResult<bool>;
pub async fn record_ai_credential_test(&self, id: i64, status: &str, error: Option<&str>) -> AppResult<()>;

// 我的动态
pub async fn user_activity(&self, user_id: i64, limit: i64) -> AppResult<Vec<ActivityItem>>;
```

要点：

- 公告列表对普通用户只返回 `status='published'`，并在 `read_at` 上 LEFT JOIN `announcement_reads`；
- `mark_all_announcements_read` 用 `INSERT ... SELECT ... ON CONFLICT DO NOTHING` 批量写入；
- `add_feedback_reply`：管理员回复时写通知（`kind=feedback_reply`，`dedupe_key=format!("fb:{}:{}", ticket_id, reply_id)`）
  并把工单状态从 `new` 提升为 `in_progress`；
- `create_feedback_ticket` 校验 24 小时内最多 5 条（`ERR_FEEDBACK_RATE_LIMITED` 由 server 侧判定，这里提供计数）；
- `is_default = 1` 时把其它凭据置 0（同一事务）；
- `user_activity` 合并：知（最近 N）+ 本人审计事件（`actor_user_id = user_id` 的 `action/created_at`）
  + 本人申请状态，按 `created_at` 倒序取前 `limit` 条。

---

## 4. Server 侧

### 4.1 已冻结：`server/src/web/{mod,config,error,cookies,session}.rs`

```rust
pub struct WebRuntime {
    pub config: Arc<WebConfig>,
    pub cookies: CookieSettings,
    pub audit: Arc<AuditKey>,
    pub pepper: Arc<Vec<u8>>,
    pub captcha: captcha::Captcha,
    pub mailer: email::Mailer,
}

pub struct WebSessionContext {
    pub user: WebUserRecord,
    pub session: WebSessionRecord,
    pub permission_version: i64,
    pub device_id: Option<String>,
    pub ip_hash: Option<String>,
    pub user_agent_hash: Option<String>,
    pub request_id: String,
}
impl WebSessionContext {
    pub fn actor(&self) -> WebActor;
    pub fn is_admin(&self) -> bool;
    pub fn require_admin(&self) -> Result<(), WebError>;
    pub fn device_id(&self) -> Result<&str, WebError>;
}

pub type WebResult = Result<Json<Value>, WebError>;
pub fn web_ok<T: Serialize>(data: T) -> WebResult;
pub fn web_page<T: Serialize>(items: T, total: i64, limit: i64, offset: i64) -> WebResult;
pub fn page_params(limit: Option<i64>, offset: Option<i64>) -> (i64, i64);
pub fn hash_request(parts: &[&str]) -> String;   // session.rs
```

`AppState` 新增 `pub web: Arc<WebRuntime>`（lead 负责加）。

### 4.2 路由表（`server/src/web/mod.rs::router(state)` 已冻结）

见该文件 `router()`：公共认证 8 条 + 已登录 84 条。**handler 名称不可改**，签名统一为：

```rust
pub async fn handler(
    State(state): State<AppState>,
    Extension(ctx): Extension<WebSessionContext>,
    // 选：Path(params): Path<...>, Query(q): Query<...>, Json(body): Json<...>
) -> WebResult
```

公共认证 handler 不带 `Extension`，改用 `HeaderMap` 或自定义参数。

### 4.3 A5 · `server/src/web/{auth,access,captcha,email}.rs`

#### captcha.rs

```rust
#[derive(Debug, Clone)]
pub struct CaptchaConfig {
    pub provider: String,          // "turnstile" | "none"
    pub site_key: Option<String>,
    pub secret: Option<String>,
    pub verify_url: String,        // 默认 https://challenges.cloudflare.com/turnstile/v0/siteverify
}
impl CaptchaConfig { pub fn from_env() -> Self; pub fn is_disabled(&self) -> bool; }

#[derive(Clone)]
pub enum Captcha { Disabled, Turnstile(TurnstileVerifier) }
impl Captcha {
    pub fn from_config(config: &CaptchaConfig) -> Self;
    pub fn widget_site_key(&self) -> Option<String>;
    pub async fn verify(&self, token: &str, remote_ip: Option<&str>) -> Result<(), WebError>;
}
```

- `Disabled` 直接 `Ok(())`；
- `Turnstile` POST `secret/response/remoteip`，`success != true` → `WebError::bad_request(ERR_CAPTCHA_INVALID, ...)`；
  网络错误/5xx → `WebError::unavailable(ERR_CAPTCHA_UNAVAILABLE, "验证码服务暂不可用")`（**不得静默放行**）；
- 令牌为空 → `ERR_CAPTCHA_INVALID`。

#### email.rs

```rust
#[derive(Debug, Clone)]
pub struct EmailConfig {
    pub provider: String,          // "resend" | "none"
    pub api_key: Option<String>,
    pub from_name: String,
    pub from_address: String,
    pub api_url: String,           // 默认 https://api.resend.com/emails
}
impl EmailConfig { pub fn from_env() -> Self; pub fn is_disabled(&self) -> bool; }

#[derive(Debug, Clone)]
pub struct EmailMessage { pub to: String, pub subject: String, pub text: String, pub html: Option<String> }

#[derive(Clone)]
pub enum Mailer { Disabled, Resend(ResendMailer) }
impl Mailer {
    pub fn from_config(config: &EmailConfig) -> Self;
    pub async fn send(&self, message: EmailMessage) -> Result<(), WebError>;
    pub fn is_disabled(&self) -> bool;
}
```

- 发送失败 → `WebError::unavailable(ERR_EMAIL_UNAVAILABLE, "邮件发送失败，请稍后重试")`；
- `Disabled` 时 `tracing::warn!` 打印收件人与主题（本地调试用），返回 `Ok(())`；
- 邮件正文模板（验证码 / 口令重置 / 账号停用）写在 `email.rs` 的 `pub fn code_mail(...) -> EmailMessage` 里，
  纯文本 + 简单 HTML。

#### access.rs

```rust
pub async fn require_admin(ctx: &WebSessionContext) -> Result<(), WebError>;
pub async fn require_manage_streamer(state: &AppState, ctx: &WebSessionContext, streamer_id: i64)
    -> Result<(), WebError>;
pub async fn require_schedule_edit(state: &AppState, ctx: &WebSessionContext, schedule_id: i64)
    -> Result<(), WebError>;
pub async fn visible_streamer_ids(state: &AppState, ctx: &WebSessionContext) -> Result<Vec<i64>, WebError>;
```

- `require_manage_streamer`：管理员直接通过；否则查 `can_manage_streamer`，不通过返回 `WebError::not_found`（防枚举）；
- `require_schedule_edit`：先 `store.schedule_streamer_id(schedule_id)`（**lead 会在 `store.rs` 加这个方法**，
  签名 `pub async fn schedule_streamer_id(&self, schedule_id: i64) -> AppResult<Option<i64>>`），再走上面的主播判定；
- `visible_streamer_ids`：订阅的 + 有授权的。

#### auth.rs（身份与账号）

请求/响应形状（前端按此实现）：

| 路由 | 请求体 | 返回 `data` |
| --- | --- | --- |
| `GET /auth-config` | – | `PublicAuthConfig` |
| `POST /register/request-code` | `{email, captchaToken}` | `{sent: true, retryAfterSeconds}` |
| `POST /register/complete` | `{email, code, password, displayName, captchaToken?}` | `WebSessionView` |
| `POST /login` | `{email, password, captchaToken?, deviceId?}` | `WebSessionView` |
| `POST /password/forgot` | `{email, captchaToken}` | `{sent: true, retryAfterSeconds}` |
| `POST /password/reset` | `{email, code, password}` | `{reset: true}` |
| `GET /setup/status` | – | `SetupStatus` |
| `POST /setup/admin` | `{token, email, password, displayName}` | `WebSessionView` |
| `POST /logout` | – | `{loggedOut: true}` |
| `GET /auth/me` | – | `WebSessionView` |
| `PATCH /auth/me` | `{displayName}` | `WebUserView` |
| `POST /auth/password` | `{currentPassword, newPassword}` | `{changed: true}` |
| `GET /auth/sessions` | – | `Vec<WebSessionView>`（`csrfToken` 为空串，`sessionId`/`expiresAt` 有效） |
| `DELETE /auth/sessions/{session_id}` | – | `{revoked: true}` |
| `GET /me/devices` | – | `Vec<{deviceId,name,platform,appVersion,lastSeenAt,lastAckSeq,revokedAt}>` |
| `DELETE /me/devices/{device_id}` | – | `{revoked: true}` |

实现要点：

- 登录：`web_user_by_email` → 账号不存在时也执行一次 `hash_password` 等价的假校验（防时序枚举）→
  `verify_password` 失败 `record_web_login_failure` 并返回 `AUTH_INVALID_CREDENTIALS`；
  `locked_until > now` 时返回 `AUTH_RATE_LIMITED`；
- 会话：`generate_token(32)` 作 Cookie 值，库里存 `hash_token(pepper, TOKEN_CONTEXT_SESSION, token)`；
  CSRF 令牌同样随机生成，库里存 `hash_token(pepper, TOKEN_CONTEXT_CSRF, csrf)`，明文只在本响应返回一次；
- 验证码：`generate_otp()`，库里存 `hash_token(pepper, TOKEN_CONTEXT_CODE, code)`；有效期 10 分钟，
  最多 5 次尝试；请求限流 60 秒/同邮箱、每日 10 次/同邮箱、每日 30 次/同 IP（`count_auth_codes`）；
- 注册完成：校验码 → `validate_password` → 创建用户（`role=user`、`status=active`、`email_verified_at=now`）→
  开会话 → 审计 `auth.register`；
- 首个管理员：`setup_closed` 为真 → `ERR_SETUP_CLOSED`；`setup_token` 缺失 → 503 `NOT_CONFIGURED`；
  校验 `constant_time_eq` 后在同一事务里创建 `role=admin` 用户 + 关闭 setup + 审计 `admin.setup`；
- 停用账号的会话：`set_web_user_status` 后 `revoke_web_user_sessions`，并写通知 `account_security`。

### 4.4 A6 · `server/src/web/{api_user,ws}.rs`

请求/响应形状：

| 路由 | 请求体 | 返回 `data` |
| --- | --- | --- |
| `GET /catalog` | – | `Vec<CatalogEntryView>` |
| `GET /subscriptions` | – | `Vec<SubscriptionView>` |
| `POST /subscriptions` | `{streamerId, mutationId?}` | `SubscriptionView` |
| `PATCH /subscriptions/{streamer_id}` | `{scheduleEnabled?, liveNotifyEnabled?, liveStatsEnabled?, sortOrder?, revision?, mutationId?}` | `SubscriptionView` |
| `DELETE /subscriptions/{streamer_id}` | – | `{removed: true}` |
| `GET /schedules?from&to` | – | `Vec<Schedule>`（共享日程，按订阅+授权过滤可见主播） |
| `POST /schedules` | `NewSchedule` 同构 + `{streamerId, mutationId?}` | `Schedule` |
| `PATCH /schedules/{schedule_id}` | `UpdateSchedule` 同构 | `Schedule` |
| `DELETE /schedules/{schedule_id}` | – | `{deleted: true}` |
| `GET /streamer-applications` | – | `Vec<ApplicationView>`（仅本人） |
| `POST /streamer-applications` | `{requestedMid, requestedName, requestedAvatarUrl?, sourceUrl?, reason}` | `ApplicationView` |
| `GET /streamer-applications/{id}` | – | `ApplicationView` |
| `POST /streamer-applications/{id}/supplement` | `{reason, sourceUrl?}` | `ApplicationView` |
| `POST /streamer-applications/{id}/cancel` | – | `ApplicationView` |
| `GET /announcements?limit&offset` | – | `{items,total,limit,offset}` |
| `POST /announcements/{id}/read` | – | `{read: true}` |
| `POST /announcements/read-all` | – | `{read: n}` |
| `GET /me/notifications?limit&offset` | – | `{items,total,limit,offset}` |
| `POST /me/notifications/{id}/read` | – | `{read: true}` |
| `POST /me/notifications/read-all` | – | `{read: n}` |
| `GET /feedback` | – | `{items,total,limit,offset}` |
| `POST /feedback` | `{category, subject, body}` | `FeedbackTicketView` |
| `GET /feedback/{id}` | – | `FeedbackTicketView` |
| `POST /feedback/{id}/replies` | `{body}` | `FeedbackReplyView` |
| `GET /me/activity` | – | `Vec<ActivityItem>` |
| `GET /me/managed-streamers` | – | `Vec<ManagedStreamerView>` |
| `GET /sync/bootstrap` | – | `WebBootstrap` |
| `GET /sync/changes?cursor&limit` | – | `WebChangesPage` |
| `POST /sync/mutations` | `{deviceId, mutations:[{mutationId, entity, operation, payload, baseRevision?}]}` | `[{mutationId, status, result?, error?}]` |
| `POST /sync/ack` | `{deviceId, seq}` | `{acked: true}` |
| `GET /ws` | – | WebSocket 升级 |

实现要点：

- 写操作统一走「幂等 + 事务」：`mutationId` 存在时先 `mutation_receipt` 查重，
  同 `request_hash` 直接返回原结果，不同则 `ERR_MUTATION_CONFLICT`；
- 日程可见性：用户能看到「已订阅主播」与「有维护授权主播」的日程；无订阅时目录页仍能看主播信息但不返回日程；
- `POST/PATCH /schedules` 需要 `require_manage_streamer`；
- `sync/mutations` 逐条处理，单条失败不影响其它条，错误码放进 `error.code`；
- `sync/bootstrap` 组装：`WebUserView` + `catalog`（listed）+ `subscriptions` + `managed_streamers` +
  `schedules`（未来 8 周）+ `weekly_rules` + `announcements`（已发布）+ `notifications`（最近 50）+
  未读数 + `cursor = latest_web_change_seq()`。

#### ws.rs

```rust
pub async fn web_socket(State(state): State<AppState>, Extension(ctx): Extension<WebSessionContext>,
    ws: WebSocketUpgrade) -> Response;
```

- 升级后立即下发 `{"type":"hello","permissionVersion","cursor","serverTime"}`；
- 每 1 秒查 `web_changes_after(user_id, cursor, 200)` 推送 `{"type":"changes","changes":[...],"cursor":n}`；
- 每 5 秒复查会话：`web_session_by_id` 已撤销/过期 → 关闭码 `4401`；
  用户被停用 → `4401`；`permission_version` 变化 → 推送 `{"type":"auth_context_changed","permissionVersion":n}`，
  若用户失去某主播授权，随后推送 `{"type":"access_revoked","streamerIds":[...]}`；
- 客户端每条 `{"type":"ack","seq":n}` → `ack_web_device`；
- 发送前重新校验订阅/授权：变更行里的 `requires_subscription = 1` 且用户已退订则跳过。

### 4.5 A7 · `server/src/web/api_admin.rs`

| 路由 | 请求体 | 返回 `data` |
| --- | --- | --- |
| `GET /admin/users?query&role&status&limit&offset` | – | `{items:[WebUserView],total,limit,offset}` |
| `GET /admin/users/{id}` | – | `WebUserView` |
| `POST /admin/users/{id}/disable` | `{reason?}` | `WebUserView` |
| `POST /admin/users/{id}/restore` | – | `WebUserView` |
| `POST /admin/users/{id}/delete` | `{reason?}` | `WebUserView` |
| `POST /admin/users/{id}/role` | `{role}` | `WebUserView` |
| `POST /admin/users/{id}/sessions/revoke` | – | `{revoked: n}` |
| `GET /admin/catalog?includeHidden` | – | `Vec<CatalogEntryView>` |
| `POST /admin/catalog` | `{streamerId?, mid?, name?, avatarUrl?, roomId?, status, sortOrder?}` | `CatalogEntryView` |
| `PATCH /admin/catalog/{streamer_id}` | `{status?, sortOrder?}` | `CatalogEntryView` |
| `GET /admin/streamers/{id}/managers` | – | `Vec<ManagerView>` |
| `POST /admin/streamers/{id}/managers` | `{userId}` | `{granted: true}` |
| `DELETE /admin/streamers/{id}/managers/{user_id}` | – | `{revoked: true}` |
| `GET /admin/streamer-applications?status&query&limit&offset` | – | `{items:[ApplicationView],total,limit,offset}` |
| `POST /admin/streamer-applications/{id}/approve` | `{streamerId?, mid?, message?}` | `ApplicationView` |
| `POST /admin/streamer-applications/{id}/reject` | `{message}` | `ApplicationView` |
| `POST /admin/streamer-applications/{id}/request-info` | `{message}` | `ApplicationView` |
| `GET /admin/ai-credentials` | – | `Vec<AiCredentialView>` |
| `POST /admin/ai-credentials` | `{name, provider, baseUrl, model, apiKey, enabled?, isDefault?}` | `AiCredentialView` |
| `PATCH /admin/ai-credentials/{id}` | 同上任意字段 | `AiCredentialView` |
| `DELETE /admin/ai-credentials/{id}` | – | `{deleted: true}` |
| `POST /admin/ai-credentials/{id}/test` | – | `{ok: bool, message}` |
| `GET /admin/integrations/bilibili` | – | `{configured, updatedAt, accountName?}` |
| `POST /admin/integrations/bilibili/qr` | – | `{qrcodeKey, url, expiresAt}` |
| `GET /admin/integrations/bilibili/qr/{key}` | – | `{status, message, accountName?}` |
| `POST /admin/integrations/bilibili/logout` | – | `{loggedOut: true}` |

**主播起行规则**：`POST /admin/catalog` 与 `.../approve` 的 `streamerId` / `mid` 二选一。
网页端没有桌面端「先搜索再加订阅」的入口，所以只给 `mid` 时服务端先按该 MID 确保
`streamers` 行存在（`get_streamer_by_mid` 命中则复用，否则以 `mid`/`name`/`avatarUrl`/
`roomId` 建最小行），再在**同一请求内**落目录项或执行审核通过事务。`mid` 必须是 1–20 位
纯数字，否则 `400` + `VALIDATION_ERROR`；两者都缺同样 `400`。`approve` 在两者都缺时
退化为使用申请自带的 `requested_mid`，因此管理员只点「通过」也能走通。
| `GET /admin/announcements` | – | `{items,total,limit,offset}` |
| `POST /admin/announcements` | `{title, body, pinned?}` | `AnnouncementView` |
| `PATCH /admin/announcements/{id}` | `{title?, body?, pinned?}` | `AnnouncementView` |
| `POST /admin/announcements/{id}/publish` | – | `AnnouncementView` |
| `POST /admin/announcements/{id}/withdraw` | – | `AnnouncementView` |
| `DELETE /admin/announcements/{id}` | – | `{deleted: true}` |
| `GET /admin/feedback?status&limit&offset` | – | `{items,total,limit,offset}` |
| `GET /admin/feedback/{id}` | – | `FeedbackTicketView` |
| `POST /admin/feedback/{id}/replies` | `{body}` | `FeedbackReplyView` |
| `POST /admin/feedback/{id}/status` | `{status}` | `FeedbackTicketView` |
| `GET /admin/audit?action&actorUserId&entityType&entityId&streamerId&beforeSeq&limit` | – | `Vec<AuditEventView>` |
| `GET /admin/audit/verify?fromSeq&toSeq?` | – | `{ok, checked, fromSeq, toSeq, firstBadSeq}` |
| `POST /admin/audit/checkpoint` | – | `{chainSeq, eventHash, keyId, createdAt}` |

实现要点：

- 每个 handler 第一行 `ctx.require_admin()?;`；
- 用户停用/删除/改角色必须校验「不能操作自己」「不能删除/停用最后一个管理员」（`other_active_admin_ids`），
  失败返回 `ERR_SELF_PROTECTED` / `ERR_LAST_ADMIN`（409）；
- 删除用户 = 软删除 + 匿名化（`anonymize_web_user`）+ 撤销全部会话 + 审计 `user.anonymize`；
- AI 凭据的 `apiKey` 用 `state.secret_vault.encrypt_with_aad`（AAD 常量
  `b"oshical:server-secret:ai-credential:v1"`）加密后传 `encrypted_api_key`，`key_nonce` 存
  `Uuid::new_v4().to_string()`；返回只给 `mask_api_key` 后的掩码；
- AI 测试：用解密后的 key 调 `state.service.test_llm(LlmConfig {...})`，结果写
  `record_ai_credential_test` 并按成功/失败返回 `{ok, message}`；
- B 站集成复用 `state.service.create_bili_qr_login / poll_bili_qr_login / update_bili_cookie`，
  成功后 `state.service.update_bili_cookie` 持久化并写审计 `bilibili.login`；
- 审计动作名严格取 §8.11 白名单（store 的 `append_audit` 会校验）。

---

## 5. 前端（A8）

入口与构建：

- `web.html`（根目录）：`<script type="module" src="/src/web/main.tsx">`；
- lead 会在 `vite.config.ts` 的 `build.rollupOptions.input` 里加 `{ main: "index.html", web: "web.html" }`；
- 只在 `src/web/**` 下写代码，**不要动** `src/App.tsx`、`src/components/**`、`src/lib/**`（桌面端复用那套）。

技术约束：

- React 19 + TypeScript，函数组件 + hooks，不引入新依赖（不用 react-router）；
  路由用 `window.location.hash` 手写（`#/login`、`#/catalog`、`#/schedules`、`#/applications`、`#/announcements`、
  `#/notifications`、`#/feedback`、`#/profile`、`#/admin/users` …）；
- 样式：`src/web/web.css`（单文件，CSS 变量），不引用桌面端 `styles.css`；深浅与主色由 `src/web/lib/theme.tsx` 写到 `<html>` 的 `data-theme` / `data-accent`，CSS 只认属性（首帧无属性时用 `prefers-color-scheme` 兜底）；
- TypeScript 严格模式（`tsconfig.app.json` 已开 `strict`），所有接口返回类型手写在 `src/web/lib/types.ts`。

必须实现：

1. `src/web/lib/api.ts`
   - `request<T>(method, path, body?)`：`credentials: "include"`，自动带 `X-CSRF-Token`（来自内存中的会话）、
     `X-Device-Id`（`localStorage` 持久化，`crypto.randomUUID()` 生成 32 位十六进制串）、`X-Request-Id`；
   - 统一解析 `{ok, data}` / `{ok:false, error:{code,message}}`，`AUTH_SESSION_EXPIRED` 时清会话并跳 `#/login`；
   - 每个接口一个具名函数（`login`、`listCatalog`、`addSubscription`…）。
2. `src/web/lib/session.ts`：`SessionProvider` 上下文，启动时 `GET /auth/me`，暴露 `user / csrfToken / login / logout`。
3. `src/web/lib/useSync.ts`：WebSocket 连接 `/api/web/v1/ws`，收到 `changes` 后把变更合并进本地 store
   （`useReducer` + 按 `entityType` 分桶），`permissionVersion` 变化时重新拉 `bootstrap`。
4. 页面（每页一个文件，均在 `src/web/pages/`）：
   - `LoginPage`、`RegisterPage`、`SetupPage`（仅 `setupOpen` 时可用）；
   - `CatalogPage`（目录 + 订阅开关）、`SchedulesPage`（周视图 + 新建/编辑日程，仅对有授权的主播可写）、
     `SubscriptionsPage`（订阅偏好、排序）；
   - `ApplicationsPage`（提交/补充/撤回申请 + 状态时间线）；
   - `AnnouncementsPage`（列表 + 已读）、`NotificationsPage`（列表 + 已读）、`FeedbackPage`（工单 + 回复）；
   - `ProfilePage`（改名、改口令、会话/设备管理、退出）；
   - 管理端：`AdminUsersPage`、`AdminCatalogPage`、`AdminApplicationsPage`（审核）、`AdminAiPage`、
     `AdminAnnouncementsPage`、`AdminFeedbackPage`、`AdminAuditPage`（含链校验按钮）。
5. CAPTCHA：`auth-config` 返回 `captchaProvider === "turnstile"` 时，在登录/注册/找回表单注入
   `https://challenges.cloudflare.com/turnstile/v0/api.js` 脚本并渲染 widget，把 token 随请求提交；
   未配置时不渲染、不阻塞。
6. 可访问性：表单 `label` 关联、错误信息 `role="alert"`、焦点可见、键盘可达。

### 5.1 落地页与主题

- **登录后落地页是日程**：`src/web/App.tsx` 的 `HOME_PATH = "/schedules"`；`LoginPage` / `RegisterPage` 成功后同样跳 `#/schedules`；
  根路径 `#/`、未知路径、权限不足（非管理员进 `#/admin/*`）统一回落到 `HOME_PATH`；侧边栏「使用」分组第一项也是日程。
- **主题可改**：`src/web/lib/theme.tsx` 提供 `ThemeProvider` / `useTheme()`：
  - `mode: "system" | "light" | "dark"`，`system` 由 `matchMedia("(prefers-color-scheme: dark)")` 实时解析；
  - `accent: "sakura" | "ocean" | "violet" | "forest" | "amber" | "custom"`，`custom` 走内联 `--custom-accent`，
    由 CSS `color-mix(in oklab, …)` 派生 `--primary-strong` / `--primary-soft`（深色侧另有一套混合目标）；
  - 持久化只用 `localStorage["oshical.web.theme"]`，**不经服务端、不进审计**（纯展示偏好）；
  - UI 入口在「账号 → 外观」卡片（深浅三态分段控件 + 5 个主色色块 + 自定义取色器 + 恢复默认）。

### 5.2 日程页的两种视图款式

对齐桌面客户端的 `timeline` / `grid` 两态（`src/web/pages/SchedulesPage.tsx`）：

- **时间线（timeline，默认）**：纵向 24 小时刻度（`HOUR_HEIGHT = 54`）+ 每天一列；日程按 `startAt`/`endAt` 换算成当天分钟数后绝对定位；
  同一天内先按开始时间排序，再贪心分配「泳道」（`laneEnds` 数组记录每道的最早空闲时刻），
  最多显示 3 道，超出按 `lane % 3` 叠放；无 `endAt` 的日程按 60 分钟计，跨天日程按当天边界裁剪。
  首屏自动滚到「当前时刻上方 90 分钟」，不在本周时滚到本周第一场日程。
- **网格（grid）**：每天一列，日程以卡片纵向堆叠；卡片三段式（时间 → 标题/主播 → 链接 + 操作），
  跨天日程在结束时间后标「次日」。
- 视图选择存 `localStorage["oshical.web.scheduleView"]`（`"timeline" | "grid"`），与主题一样纯前端偏好、不进库。
- 两套视图共用一周 7 天的窗口与「上一周 / 回到本周 / 下一周」翻页（`dayOffset` 步长 `VIEW_DAYS = 7`）；
  写权限判定（`sourceKind === "manual"` + `writableIds`）对两种视图完全一致。

---

## 6. 事务与审计口径（所有人必须一致）

| 动作 | 业务写 | 变更日志 | 通知 | 审计 | 提权版本 |
| --- | --- | --- | --- | --- | --- |
| 注册 | `web_users` + `user_sessions` | – | – | `auth.register` | – |
| 登录 | `web_sessions`、`last_login_at` | – | – | `auth.login` | – |
| 改口令 | `password_hash` + 撤销其它会话 | – | `account_security` | `auth.password_reset` | – |
| 订阅新增/更新/删除 | `user_streamers` | `subscription` | – | `subscription.*` | ✔ |
| 目录上架/下架/归档 | `streamer_catalog` | `catalog` | – | `streamer_catalog.*` | ✔ |
| 授权授予/撤销 | `streamer_managers` | `manager` | `manager_assignment` | `streamer_manager.*` | ✔ |
| 申请提交/补充/撤回 | `streamer_applications` | `application` | – | `streamer_application.create/cancel` | – |
| 审核通过 | 申请 + 目录 + 授权 + 默认订阅 | `catalog`+`subscription`+`application`+`manager` | `application_update` | `streamer_application.approve` | ✔ |
| 审核拒绝/补充资料 | 申请 | `application` | `application_update` | `streamer_application.reject/request_info` | – |
| 公告发布/撤回 | `announcements` | `announcement` | – | `announcement.publish/withdraw` | – |
| 反馈回复 | `feedback_replies` + 工单状态 | `feedback` | `feedback_reply` | `feedback.reply/status` | – |
| 账号停用/删除 | `web_users` + 会话撤销 | `account` | `account_security` | `user.disable/delete/anonymize` | ✔ |
| AI 凭据写入/测试 | `ai_credentials` | – | – | `ai_credential.*` | – |

`permission_version` 只在「可见集合变化」时提升：订阅、授权、目录状态、账号状态。

---

## 7. 并行纪律

1. 只写自己的文件；跨模块调用只调用 §3 列出的 `pub` / `pub(crate)` 函数。
2. 需要共享类型时，**不要**改 `web/mod.rs`，在交付说明里列出「需要的字段 + 原因」。
3. 每个模块顶部写模块级文档注释（职责 + 事务边界 + 依赖），与既有文件风格一致。
4. 每个模块至少带 2 个 `#[cfg(test)] mod tests`（纯逻辑或 `SqliteStore::in_memory()` 上的集成断言）。
   **不要**在本地跑测试，写好即可。
5. 交付说明固定格式：
   - 新建/修改的文件清单；
   - 实现的接口（贴签名）；
   - 未覆盖或存疑的点；
   - 需要 lead 改动的地方（如果有）。

---

## 8. 验收清单（lead 汇总）

- [ ] 首次启动自动建表，`schema_migrations` 有 v1 记录，重复启动幂等；
- [ ] `setup/status` → `setup/admin` → 再访问 `/setup` 返回 `SETUP_CLOSED`；
- [ ] 注册 → 登录 → `/auth/me` 返回用户与 `csrfToken`；未带 CSRF 的 POST 被 403；
- [ ] 管理员上架主播 → 用户订阅 → 用户可见该主播日程；撤权后不可见；
- [ ] 申请 → 审核通过 → 同事务内出现目录行、授权行、默认订阅、通知、审计；
- [ ] `audit/verify` 通过；手动 UPDATE 审计行被 SQLite 拒绝；
- [ ] `sync/changes` 游标推进；`sync/mutations` 幂等：同 `mutationId` 重放返回原结果；
- [ ] WebSocket 在会话撤销后 5 秒内以 4401 关闭；
- [ ] `OSHICAL_LEGACY_API_ENABLED=false` 时旧 `/api/*` 返回 404；
- [ ] CI：`cargo fmt --check`、`clippy -D warnings`、`cargo test --workspace`、`tsc -b`、`npm run build:web` 全绿。
