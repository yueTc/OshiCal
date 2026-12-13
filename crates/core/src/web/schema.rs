//! 多用户 Web 端建表脚本。
//!
//! 与 `crate::store` 的既有做法保持一致：内嵌 `const WEB_SCHEMA: &str`，
//! 全部使用 `CREATE TABLE IF NOT EXISTS` / `CREATE INDEX IF NOT EXISTS`，
//! 这样重复初始化是幂等的。SQLite 不支持 `ALTER TABLE ... ADD CONSTRAINT`，
//! 因此本模块新增列一律显式写进建表语句，另由 `store::initialize` 做增量列补齐。

use crate::error::AppResult;

/// 当前 Web schema 版本，写入 `schema_migrations`。
pub const WEB_SCHEMA_VERSION: i64 = 1;
pub const WEB_SCHEMA_NAME: &str = "web_multiuser_v1";

/// `web_settings` 的键名常量。
pub const SETTING_PERMISSION_VERSION: &str = "permission_version";
pub const SETTING_SETUP_CLOSED: &str = "setup_closed";
pub const SETTING_REGISTRATION_ENABLED: &str = "registration_enabled";
pub const SETTING_ANNOUNCEMENT_SEQ: &str = "announcement_seq";

pub const WEB_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS schema_migrations (
    version     INTEGER PRIMARY KEY,
    name        TEXT NOT NULL,
    checksum    TEXT NOT NULL,
    applied_at  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS web_users (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    email               TEXT NOT NULL,
    email_normalized    TEXT NOT NULL UNIQUE,
    display_name        TEXT NOT NULL,
    password_hash       TEXT NOT NULL,
    role                TEXT NOT NULL DEFAULT 'user',
    status              TEXT NOT NULL DEFAULT 'active',
    email_verified_at   TEXT,
    last_login_at       TEXT,
    failed_login_count  INTEGER NOT NULL DEFAULT 0,
    locked_until        TEXT,
    disabled_at         TEXT,
    deleted_at          TEXT,
    anonymized_at       TEXT,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_web_users_role_status ON web_users(role, status);
CREATE INDEX IF NOT EXISTS idx_web_users_created_at ON web_users(created_at);

CREATE TABLE IF NOT EXISTS user_sessions (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id         INTEGER NOT NULL REFERENCES web_users(id) ON DELETE CASCADE,
    token_hash      TEXT NOT NULL UNIQUE,
    csrf_hash       TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    last_seen_at    TEXT,
    expires_at      TEXT NOT NULL,
    revoked_at      TEXT,
    ip_hash         TEXT,
    user_agent_hash TEXT
);
CREATE INDEX IF NOT EXISTS idx_user_sessions_user ON user_sessions(user_id, revoked_at);
CREATE INDEX IF NOT EXISTS idx_user_sessions_expires ON user_sessions(expires_at);

CREATE TABLE IF NOT EXISTS auth_codes (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    email           TEXT NOT NULL,
    purpose         TEXT NOT NULL,
    code_hash       TEXT NOT NULL,
    expires_at      TEXT NOT NULL,
    attempt_count   INTEGER NOT NULL DEFAULT 0,
    consumed_at     TEXT,
    request_ip_hash TEXT,
    created_at      TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_auth_codes_lookup ON auth_codes(email, purpose, created_at);
CREATE INDEX IF NOT EXISTS idx_auth_codes_ip ON auth_codes(request_ip_hash, created_at);

CREATE TABLE IF NOT EXISTS user_streamers (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id             INTEGER NOT NULL REFERENCES web_users(id) ON DELETE CASCADE,
    streamer_id         INTEGER NOT NULL,
    schedule_enabled    INTEGER NOT NULL DEFAULT 1,
    live_notify_enabled INTEGER NOT NULL DEFAULT 1,
    live_stats_enabled  INTEGER NOT NULL DEFAULT 1,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL,
    UNIQUE(user_id, streamer_id)
);
CREATE INDEX IF NOT EXISTS idx_user_streamers_streamer ON user_streamers(streamer_id);

CREATE TABLE IF NOT EXISTS streamer_catalog (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    streamer_id     INTEGER NOT NULL UNIQUE,
    catalog_status  TEXT NOT NULL DEFAULT 'draft',
    sort_order      INTEGER NOT NULL DEFAULT 0,
    created_by      INTEGER,
    archived_by     INTEGER,
    archived_at     TEXT,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_streamer_catalog_status ON streamer_catalog(catalog_status, sort_order);

CREATE TABLE IF NOT EXISTS streamer_managers (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id         INTEGER NOT NULL REFERENCES web_users(id) ON DELETE CASCADE,
    streamer_id     INTEGER NOT NULL,
    active          INTEGER NOT NULL DEFAULT 1,
    source          TEXT NOT NULL DEFAULT 'manual',
    application_id  INTEGER,
    granted_by      INTEGER NOT NULL,
    granted_at      TEXT NOT NULL,
    revoked_by      INTEGER,
    revoked_at      TEXT,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_streamer_managers_active
    ON streamer_managers(user_id, streamer_id) WHERE active = 1;
CREATE INDEX IF NOT EXISTS idx_streamer_managers_streamer
    ON streamer_managers(streamer_id, active);
CREATE INDEX IF NOT EXISTS idx_streamer_managers_user
    ON streamer_managers(user_id, active);

CREATE TABLE IF NOT EXISTS streamer_applications (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    applicant_user_id   INTEGER NOT NULL REFERENCES web_users(id) ON DELETE CASCADE,
    requested_mid       TEXT NOT NULL,
    requested_name      TEXT NOT NULL,
    requested_avatar_url TEXT,
    source_url          TEXT,
    reason              TEXT NOT NULL,
    status              TEXT NOT NULL DEFAULT 'pending',
    canonical_streamer_id INTEGER,
    reviewed_by         INTEGER,
    reviewed_at         TEXT,
    review_message      TEXT,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_streamer_applications_status
    ON streamer_applications(status, created_at);
CREATE INDEX IF NOT EXISTS idx_streamer_applications_applicant
    ON streamer_applications(applicant_user_id, status);
CREATE UNIQUE INDEX IF NOT EXISTS idx_streamer_applications_open_mid
    ON streamer_applications(applicant_user_id, requested_mid)
    WHERE status IN ('pending', 'need_info');

CREATE TABLE IF NOT EXISTS ai_credentials (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    name              TEXT NOT NULL,
    provider          TEXT NOT NULL DEFAULT 'openai',
    base_url          TEXT NOT NULL,
    model             TEXT NOT NULL,
    encrypted_api_key TEXT NOT NULL,
    key_nonce         TEXT NOT NULL,
    key_version       INTEGER NOT NULL DEFAULT 1,
    enabled           INTEGER NOT NULL DEFAULT 1,
    is_default        INTEGER NOT NULL DEFAULT 0,
    last_test_at      TEXT,
    last_test_status  TEXT,
    last_error        TEXT,
    created_by        INTEGER NOT NULL,
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_ai_credentials_default
    ON ai_credentials(is_default) WHERE is_default = 1;

CREATE TABLE IF NOT EXISTS announcements (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    title        TEXT NOT NULL,
    body         TEXT NOT NULL,
    status       TEXT NOT NULL DEFAULT 'draft',
    pinned       INTEGER NOT NULL DEFAULT 0,
    created_by   INTEGER NOT NULL,
    updated_by   INTEGER,
    published_at TEXT,
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_announcements_status ON announcements(status, published_at);

CREATE TABLE IF NOT EXISTS announcement_reads (
    user_id         INTEGER NOT NULL REFERENCES web_users(id) ON DELETE CASCADE,
    announcement_id INTEGER NOT NULL REFERENCES announcements(id) ON DELETE CASCADE,
    read_at         TEXT NOT NULL,
    PRIMARY KEY (user_id, announcement_id)
);

CREATE TABLE IF NOT EXISTS feedback_tickets (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id     INTEGER NOT NULL REFERENCES web_users(id) ON DELETE CASCADE,
    category    TEXT NOT NULL,
    subject     TEXT NOT NULL,
    body        TEXT NOT NULL,
    status      TEXT NOT NULL DEFAULT 'new',
    priority    INTEGER NOT NULL DEFAULT 0,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_feedback_tickets_user ON feedback_tickets(user_id, created_at);
CREATE INDEX IF NOT EXISTS idx_feedback_tickets_status ON feedback_tickets(status, created_at);

CREATE TABLE IF NOT EXISTS feedback_replies (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    ticket_id   INTEGER NOT NULL REFERENCES feedback_tickets(id) ON DELETE CASCADE,
    author_id   INTEGER NOT NULL,
    body        TEXT NOT NULL,
    is_admin    INTEGER NOT NULL DEFAULT 0,
    created_at  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_feedback_replies_ticket ON feedback_replies(ticket_id, created_at);

CREATE TABLE IF NOT EXISTS audit_events (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    chain_seq       INTEGER NOT NULL UNIQUE,
    prev_hash       TEXT NOT NULL,
    event_hash      TEXT NOT NULL UNIQUE,
    audit_key_id    TEXT NOT NULL,
    actor_user_id   INTEGER,
    actor_device_id TEXT,
    actor_role      TEXT NOT NULL,
    action          TEXT NOT NULL,
    entity_type     TEXT NOT NULL,
    entity_id       TEXT,
    streamer_id     INTEGER,
    schedule_id     INTEGER,
    application_id  INTEGER,
    before_json     TEXT,
    after_json      TEXT,
    request_id      TEXT,
    ip_hash         TEXT,
    created_at      TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_audit_events_action ON audit_events(action, chain_seq);
CREATE INDEX IF NOT EXISTS idx_audit_events_actor ON audit_events(actor_user_id, chain_seq);
CREATE INDEX IF NOT EXISTS idx_audit_events_entity ON audit_events(entity_type, entity_id);
CREATE INDEX IF NOT EXISTS idx_audit_events_created ON audit_events(created_at);

CREATE TRIGGER IF NOT EXISTS audit_events_reject_update
BEFORE UPDATE ON audit_events
BEGIN
    SELECT RAISE(ABORT, 'audit_events 只允许追加');
END;

CREATE TRIGGER IF NOT EXISTS audit_events_reject_delete
BEFORE DELETE ON audit_events
BEGIN
    SELECT RAISE(ABORT, 'audit_events 只允许追加');
END;

CREATE TABLE IF NOT EXISTS audit_checkpoints (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    chain_seq  INTEGER NOT NULL,
    event_hash TEXT NOT NULL,
    signature  TEXT NOT NULL,
    key_id     TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_audit_checkpoints_seq ON audit_checkpoints(chain_seq);

CREATE TABLE IF NOT EXISTS web_devices (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id      INTEGER NOT NULL REFERENCES web_users(id) ON DELETE CASCADE,
    device_id    TEXT NOT NULL,
    name         TEXT NOT NULL,
    platform     TEXT NOT NULL,
    app_version  TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    last_ack_seq INTEGER NOT NULL DEFAULT 0,
    created_at   TEXT NOT NULL,
    revoked_at   TEXT,
    UNIQUE(user_id, device_id)
);
CREATE INDEX IF NOT EXISTS idx_web_devices_user ON web_devices(user_id, revoked_at);

CREATE TABLE IF NOT EXISTS web_mutation_receipts (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id      INTEGER NOT NULL REFERENCES web_users(id) ON DELETE CASCADE,
    device_id    TEXT NOT NULL,
    mutation_id  TEXT NOT NULL,
    entity_type  TEXT NOT NULL,
    operation    TEXT NOT NULL,
    request_hash TEXT NOT NULL,
    result_json  TEXT NOT NULL,
    applied_at   TEXT NOT NULL,
    created_at   TEXT NOT NULL,
    UNIQUE(user_id, mutation_id)
);
CREATE INDEX IF NOT EXISTS idx_web_mutation_receipts_user ON web_mutation_receipts(user_id, created_at);

CREATE TABLE IF NOT EXISTS web_changes (
    seq                   INTEGER PRIMARY KEY AUTOINCREMENT,
    kind                  TEXT NOT NULL,
    entity_type           TEXT NOT NULL,
    entity_id             TEXT NOT NULL,
    operation             TEXT NOT NULL,
    streamer_id           INTEGER,
    user_id               INTEGER,
    requires_subscription INTEGER NOT NULL DEFAULT 0,
    payload_json          TEXT,
    created_at            TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_web_changes_kind ON web_changes(kind, seq);
CREATE INDEX IF NOT EXISTS idx_web_changes_user ON web_changes(user_id, seq);
CREATE INDEX IF NOT EXISTS idx_web_changes_streamer ON web_changes(streamer_id, seq);

CREATE TABLE IF NOT EXISTS user_notifications (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id      INTEGER NOT NULL REFERENCES web_users(id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,
    title        TEXT NOT NULL,
    body         TEXT NOT NULL,
    related_type TEXT,
    related_id   INTEGER,
    dedupe_key   TEXT NOT NULL,
    read_at      TEXT,
    created_at   TEXT NOT NULL,
    expires_at   TEXT,
    UNIQUE(user_id, dedupe_key)
);
CREATE INDEX IF NOT EXISTS idx_user_notifications_unread ON user_notifications(user_id, read_at);

CREATE TABLE IF NOT EXISTS web_settings (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
"#;

/// 初始化 Web schema。
///
/// 由 `store::initialize` 里的 `BEGIN IMMEDIATE` 事务调用，因此这里不再自己开事务。
pub async fn initialize_web(conn: &mut sqlx::SqliteConnection) -> AppResult<()> {
    sqlx::raw_sql(WEB_SCHEMA).execute(&mut *conn).await?;

    let checksum = crate::web::sha256_hex(WEB_SCHEMA.as_bytes());
    let now = crate::web::now_rfc3339();
    sqlx::query(
        "INSERT INTO schema_migrations (version, name, checksum, applied_at) \
         VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(version) DO UPDATE SET checksum = excluded.checksum, \
             applied_at = excluded.applied_at",
    )
    .bind(WEB_SCHEMA_VERSION)
    .bind(WEB_SCHEMA_NAME)
    .bind(checksum)
    .bind(&now)
    .execute(&mut *conn)
    .await?;

    for (key, value) in [
        (SETTING_PERMISSION_VERSION, "1"),
        (SETTING_SETUP_CLOSED, "0"),
        (SETTING_REGISTRATION_ENABLED, "1"),
        (SETTING_ANNOUNCEMENT_SEQ, "0"),
    ] {
        sqlx::query(
            "INSERT INTO web_settings (key, value, updated_at) VALUES (?1, ?2, ?3) \
             ON CONFLICT(key) DO NOTHING",
        )
        .bind(key)
        .bind(value)
        .bind(&now)
        .execute(&mut *conn)
        .await?;
    }

    Ok(())
}
