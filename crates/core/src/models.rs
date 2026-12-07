use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// 账号、直播和日程来源所属的平台。
///
/// 数据库继续沿用 `mid` 作为平台内账号 ID，避免把现有 B 站字段整体改名。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    #[default]
    Bilibili,
    Youtube,
}

impl Platform {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bilibili => "bilibili",
            Self::Youtube => "youtube",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "bilibili" => Some(Self::Bilibili),
            "youtube" => Some(Self::Youtube),
            _ => None,
        }
    }
}

impl std::fmt::Display for Platform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AccountSearchResult {
    #[serde(default)]
    pub platform: Platform,
    pub mid: String,
    pub name: String,
    pub avatar_url: String,
    #[serde(default)]
    pub sign: String,
    #[serde(default)]
    pub handle: Option<String>,
    #[serde(default)]
    pub profile_url: Option<String>,
    pub room_id: Option<String>,
    #[serde(default)]
    pub fans: u64,
    #[serde(default)]
    pub is_live: bool,
    #[serde(default)]
    pub live_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LinkedAccount {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub streamer_id: i64,
    #[serde(default)]
    pub platform: Platform,
    pub mid: String,
    pub name: String,
    pub avatar_url: String,
    #[serde(default)]
    pub handle: Option<String>,
    #[serde(default)]
    pub profile_url: Option<String>,
    #[serde(default)]
    pub revision: i64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Streamer {
    pub id: i64,
    #[serde(default)]
    pub platform: Platform,
    pub mid: String,
    pub name: String,
    pub avatar_url: String,
    #[serde(default)]
    pub handle: Option<String>,
    #[serde(default)]
    pub profile_url: Option<String>,
    #[serde(default)]
    pub uploads_playlist_id: Option<String>,
    pub room_id: Option<String>,
    pub live_url: Option<String>,
    pub aliases: Vec<String>,
    pub schedule_enabled: bool,
    pub live_notify_enabled: bool,
    #[serde(default)]
    pub live_stats_enabled: bool,
    #[serde(default)]
    pub fans: Option<u64>,
    pub last_error: Option<String>,
    pub last_refresh_at: Option<DateTime<Utc>>,
    pub is_live: bool,
    pub live_title: Option<String>,
    pub live_cover: Option<String>,
    #[serde(default)]
    pub live_video_id: Option<String>,
    pub live_started_at: Option<DateTime<Utc>>,
    pub live_checked_at: Option<DateTime<Utc>>,
    pub linked_accounts: Vec<LinkedAccount>,
    #[serde(default)]
    pub sort_order: i64,
    #[serde(default)]
    pub revision: i64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FertilityStatus {
    pub streamer_id: i64,
    pub mid: String,
    pub streamer_name: String,
    pub streamer_avatar: String,
    /// `menstruating` / `fertile` / `ovulating` / `normal`，未知值原样透出。
    pub status: String,
    pub day_in_cycle: Option<i64>,
    pub ovulation_day: Option<i64>,
    pub next_period: Option<String>,
    pub cycle_length: Option<i64>,
    pub period_length: Option<i64>,
    pub data_points: i64,
    pub matched_mid: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FertilitySnapshot {
    /// 「寻血猎犬」开关状态；false 时不抓取也不读缓存。
    pub enabled: bool,
    pub fetched_at: DateTime<Utc>,
    pub source: String,
    pub stale: bool,
    pub warning: Option<String>,
    pub total_available: usize,
    pub matched: usize,
    pub statuses: Vec<FertilityStatus>,
}

impl FertilitySnapshot {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            fetched_at: Utc::now(),
            source: "disabled".to_owned(),
            stale: false,
            warning: None,
            total_available: 0,
            matched: 0,
            statuses: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSubscription {
    pub schedule_enabled: Option<bool>,
    pub live_notify_enabled: Option<bool>,
    pub live_stats_enabled: Option<bool>,
    pub aliases: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddSubscription {
    #[serde(default)]
    pub platform: Platform,
    pub mid: String,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub handle: Option<String>,
    #[serde(default)]
    pub profile_url: Option<String>,
    #[serde(default)]
    pub uploads_playlist_id: Option<String>,
    pub room_id: Option<String>,
    pub aliases: Option<Vec<String>>,
    #[serde(default = "default_true")]
    pub schedule_enabled: bool,
    #[serde(default = "default_true")]
    pub live_notify_enabled: bool,
    #[serde(default)]
    pub live_stats_enabled: bool,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DynamicPost {
    pub id: String,
    pub author_mid: String,
    pub author_name: String,
    pub published_at: DateTime<Utc>,
    pub text: String,
    pub images: Vec<String>,
    pub source_url: String,
    pub raw_kind: String,
    pub reserve: Option<ReserveCard>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReserveCard {
    pub title: String,
    pub description: String,
    /// 预约卡片能确认到的直播间号，只由 `jump_url` 解析得出。
    /// `additional.reserve.rid` 是预约 id，不是房间号（拼成 live.bilibili.com/{rid}
    /// 会落到别人的直播间），所以该字段忽略历史缓存里的旧值。
    #[serde(default, skip_deserializing)]
    pub room_id: Option<String>,
    pub jump_url: Option<String>,
    /// B 站预约卡片类型：1 为视频预约，2 为直播预约。
    #[serde(default)]
    pub stype: Option<i64>,
    /// B 站预约 id，用于查询卡片的真实直播计划时间。
    #[serde(default)]
    pub reserve_id: Option<String>,
    /// 从 B 站预约接口取得的实际开播时间，Unix 秒会统一转换为 UTC。
    #[serde(default)]
    pub actual_start_at: Option<DateTime<Utc>>,
}

impl ReserveCard {
    pub fn is_live(&self) -> bool {
        self.stype == Some(2)
    }

    /// 预约卡片可信的直播间号：优先用解析阶段的结果，回退到现场解析 `jump_url`。
    pub fn live_room_id(&self) -> Option<String> {
        self.room_id
            .clone()
            .or_else(|| self.jump_url.as_deref().and_then(reserve_room_id_from_url))
    }
}

/// 从直播预约卡片的跳转地址里取出房间号。
/// 支持 `https://live.bilibili.com/22625027`、`//live.bilibili.com/22625027`
/// 以及把房间号放在 query 里的 blackboard 活动页；其它形态一律返回 `None`，
/// 由调用方回退到主播自己的直播间。
pub fn reserve_room_id_from_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = if let Some(rest) = trimmed.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        trimmed.to_owned()
    };
    let parsed = url::Url::parse(&normalized).ok()?;
    if parsed.host_str() != Some("live.bilibili.com") {
        return None;
    }
    let is_room_id = |value: &str| {
        !value.is_empty() && value.chars().all(|character| character.is_ascii_digit())
    };
    if let Some(segment) = parsed
        .path_segments()
        .and_then(|mut segments| segments.next())
        .map(str::trim)
    {
        if is_room_id(segment) {
            return Some(segment.to_owned());
        }
    }
    for (key, value) in parsed.query_pairs() {
        let key = key.trim();
        let value = value.trim();
        if matches!(key, "room_id" | "roomId" | "roomid") && is_room_id(value) {
            return Some(value.to_owned());
        }
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    pub id: i64,
    pub streamer_id: i64,
    pub streamer_name: String,
    pub streamer_avatar: String,
    #[serde(default)]
    pub participants: Vec<String>,
    pub title: String,
    pub start_at: DateTime<Utc>,
    pub end_at: Option<DateTime<Utc>>,
    pub room_url: Option<String>,
    pub room_owner_mid: Option<String>,
    pub room_owner_name: Option<String>,
    pub source_kind: String,
    pub source_post_id: Option<String>,
    pub source_image_url: Option<String>,
    pub source_author_mid: Option<String>,
    pub source_fingerprint: Option<String>,
    pub source_identity: Option<String>,
    pub source_published_at: Option<DateTime<Utc>>,
    pub weekly_rule_id: Option<i64>,
    pub weekly_occurrence_date: Option<String>,
    pub confidence: f64,
    pub manual_locked: bool,
    pub source_changed: bool,
    pub cancelled: bool,
    #[serde(default)]
    pub revision: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeeklyScheduleRule {
    pub id: i64,
    pub rule_key: String,
    pub streamer_id: i64,
    pub title: String,
    pub weekdays_mask: u8,
    pub start_time: String,
    pub end_time: Option<String>,
    pub timezone: String,
    pub room_url: Option<String>,
    pub effective_from: String,
    pub effective_until: Option<String>,
    pub enabled: bool,
    #[serde(default)]
    pub revision: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewWeeklyScheduleRule {
    #[serde(default)]
    pub rule_key: Option<String>,
    pub streamer_id: i64,
    pub title: String,
    pub weekdays_mask: u8,
    pub start_time: String,
    pub end_time: Option<String>,
    #[serde(default = "default_timezone")]
    pub timezone: String,
    pub room_url: Option<String>,
    pub effective_from: String,
    pub effective_until: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateWeeklyScheduleRule {
    pub title: Option<String>,
    pub weekdays_mask: Option<u8>,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    #[serde(default)]
    pub clear_end_time: bool,
    pub room_url: Option<String>,
    #[serde(default)]
    pub clear_room_url: bool,
    pub effective_from: Option<String>,
    pub effective_until: Option<String>,
    #[serde(default)]
    pub clear_effective_until: bool,
    pub enabled: Option<bool>,
}

fn default_timezone() -> String {
    "Asia/Shanghai".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSchedule {
    pub streamer_id: i64,
    #[serde(default)]
    pub participants: Vec<String>,
    pub title: String,
    pub start_at: DateTime<Utc>,
    pub end_at: Option<DateTime<Utc>>,
    pub room_url: Option<String>,
    pub room_owner_mid: Option<String>,
    pub room_owner_name: Option<String>,
    pub source_kind: String,
    pub source_post_id: Option<String>,
    pub source_image_url: Option<String>,
    pub source_author_mid: Option<String>,
    pub source_fingerprint: Option<String>,
    pub source_identity: Option<String>,
    pub source_published_at: Option<DateTime<Utc>>,
    #[serde(default = "default_confidence")]
    pub confidence: f64,
}

const fn default_confidence() -> f64 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSchedule {
    pub title: Option<String>,
    pub start_at: Option<DateTime<Utc>>,
    pub end_at: Option<DateTime<Utc>>,
    pub room_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LiveRoomOwner {
    pub mid: String,
    pub name: String,
    pub room_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LiveSnapshot {
    #[serde(default)]
    pub platform: Platform,
    pub is_live: bool,
    pub title: String,
    pub cover_url: Option<String>,
    pub live_url: Option<String>,
    #[serde(default)]
    pub live_video_id: Option<String>,
    pub online: u64,
    pub started_at: Option<DateTime<Utc>>,
    pub checked_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceSuppression {
    pub id: i64,
    pub streamer_id: i64,
    #[serde(default)]
    pub platform: Platform,
    pub source_post_id: String,
    pub source_fingerprint: String,
    #[serde(default)]
    pub revision: i64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WeeklyScheduleException {
    pub id: i64,
    pub rule_id: i64,
    pub occurrence_date: String,
    pub exception_kind: String,
    pub schedule_id: Option<i64>,
    #[serde(default)]
    pub revision: i64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleSource {
    pub id: i64,
    pub schedule_id: i64,
    #[serde(default)]
    pub platform: Platform,
    pub source_kind: String,
    pub source_post_id: Option<String>,
    pub source_image_url: Option<String>,
    pub source_fingerprint: Option<String>,
    pub source_identity: String,
    pub confidence: f64,
    #[serde(default)]
    pub revision: i64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncMutation {
    pub mutation_id: String,
    pub operation: String,
    pub entity: String,
    pub payload: serde_json::Value,
    pub base_updated_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub base_revision: Option<i64>,
    pub status: String,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub applied_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub result_json: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LiveSession {
    #[serde(default)]
    pub schedule_id: Option<i64>,
    pub id: i64,
    pub streamer_id: i64,
    pub streamer_name: String,
    pub room_id: String,
    pub title: String,
    pub cover_url: Option<String>,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub duration_seconds: i64,
    pub peak_online: u64,
    #[serde(default)]
    pub peak_high_energy: u64,
    pub avg_online: u64,
    pub online_samples: i64,
    pub online_total: i64,
    pub revenue_cents: i64,
    pub gift_revenue_cents: i64,
    pub super_chat_revenue_cents: i64,
    pub guard_revenue_cents: i64,
    pub paid_user_count: i64,
    pub interactive_user_count: i64,
    pub danmaku_count: i64,
    pub gift_count: i64,
    pub super_chat_count: i64,
    pub guard_count: i64,
    pub reconnect_count: i64,
    /// 本场由几段拼成。主播断流重开后，同一房间、间隔在合并窗口内的场次会并回这一行，
    /// 段数递增而不是新建一条记录。
    #[serde(default = "default_segment_count")]
    pub segment_count: u64,
    /// YouTube channel-membership events. `None` means OAuth-backed collection
    /// has never been available for this session; it is never a fabricated zero.
    #[serde(default)]
    pub membership_count: Option<i64>,
    /// Whether OAuth-backed YouTube chat, Super Chat and membership collection
    /// was usable. `None` preserves older payloads that predate this field.
    #[serde(default)]
    pub youtube_stats_available: Option<bool>,
    pub data_quality: String,
    pub collector_state: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub revision: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LiveRevenueSummary {
    pub streamer_id: i64,
    pub streamer_name: String,
    pub avatar_url: String,
    pub day_cents: i64,
    pub week_cents: i64,
    pub month_cents: i64,
    pub year_cents: i64,
    pub last_updated_at: Option<DateTime<Utc>>,
}

/// 单个收入周期的半开时间区间 [from, to)。
#[derive(Debug, Clone, Copy)]
pub struct RevenueWindow {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
}

impl RevenueWindow {
    pub fn contains(self, value: DateTime<Utc>) -> bool {
        self.from <= value && value < self.to
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RevenueWindows {
    pub day: RevenueWindow,
    pub week: RevenueWindow,
    pub month: RevenueWindow,
    pub year: RevenueWindow,
}

impl RevenueWindows {
    pub fn is_valid(self) -> bool {
        [self.day, self.week, self.month, self.year]
            .into_iter()
            .all(|window| window.from < window.to)
    }

    pub fn join_bounds(self) -> (DateTime<Utc>, DateTime<Utc>) {
        let windows = [self.day, self.week, self.month, self.year];
        let from = windows
            .iter()
            .map(|window| window.from)
            .min()
            .expect("revenue windows are non-empty");
        let to = windows
            .iter()
            .map(|window| window.to)
            .max()
            .expect("revenue windows are non-empty");
        (from, to)
    }
}

/// One checkpoint of a platform viewer metric: Bilibili public high-energy
/// users or YouTube concurrent viewers. A missing observation is null, never a
/// synthetic zero.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LiveOnlineSample {
    pub id: i64,
    pub session_id: i64,
    pub sampled_at: DateTime<Utc>,
    pub observed_at: Option<DateTime<Utc>>,
    pub high_energy_count: Option<i64>,
    pub collector_state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LiveSuperChatTotal {
    pub currency: Option<String>,
    pub amount_micros: i64,
    pub event_count: i64,
}

/// Original YouTube Super Chat / Super Sticker event. Amounts are kept in the
/// provider's currency and micros; they are never converted to Bilibili CNY.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LiveSuperChatEvent {
    pub id: String,
    pub session_id: i64,
    pub kind: String,
    pub live_chat_id: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub user_channel_id: Option<String>,
    pub user_display_name: Option<String>,
    pub amount_micros: Option<i64>,
    pub currency: Option<String>,
    pub amount_display_string: Option<String>,
    pub tier: Option<i64>,
    pub captured_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SuperChatEventInput {
    pub id: String,
    pub kind: String,
    pub live_chat_id: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub user_channel_id: Option<String>,
    pub user_display_name: Option<String>,
    pub amount_micros: Option<u64>,
    pub currency: Option<String>,
    pub amount_display_string: Option<String>,
    pub tier: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveOnlineSamplesPage {
    pub session_id: i64,
    #[serde(default)]
    pub platform: Platform,
    pub metric: String,
    pub sample_interval_seconds: u64,
    pub samples: Vec<LiveOnlineSample>,
    pub next_after_id: i64,
    pub has_more: bool,
    /// YouTube channel-membership events. `None` means the collector did not
    /// have OAuth access; it is never coerced to a fabricated zero.
    #[serde(default)]
    pub membership_count: Option<i64>,
    /// Whether OAuth-backed chat/Super Chat/membership collection was usable.
    #[serde(default)]
    pub stats_available: Option<bool>,
    #[serde(default)]
    pub super_chat_totals: Vec<LiveSuperChatTotal>,
}

pub fn default_segment_count() -> u64 {
    1
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LiveSessionStats {
    #[serde(default)]
    pub peak_high_energy: i64,
    pub revenue_cents: i64,
    pub gift_revenue_cents: i64,
    pub super_chat_revenue_cents: i64,
    pub guard_revenue_cents: i64,
    pub paid_user_count: i64,
    pub interactive_user_count: i64,
    pub danmaku_count: i64,
    pub gift_count: i64,
    pub super_chat_count: i64,
    pub guard_count: i64,
    pub reconnect_count: i64,
    pub data_quality: String,
    pub collector_state: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FanSnapshot {
    pub captured_at: DateTime<Utc>,
    pub fans: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FanHistory {
    pub streamer_id: i64,
    pub current_fans: Option<u64>,
    pub checked_at: Option<DateTime<Utc>>,
    pub snapshots: Vec<FanSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FanRefreshReport {
    pub refreshed_streamers: usize,
    pub failed_streamers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LiveStatus {
    #[serde(default)]
    pub schedule_id: Option<i64>,
    /// Whether schedule_id came from a server that owns live-card matching.
    #[serde(default)]
    pub schedule_known: bool,
    pub streamer_id: i64,
    #[serde(default)]
    pub platform: Platform,
    pub mid: String,
    pub streamer_name: String,
    pub avatar_url: String,
    pub is_live: bool,
    pub title: String,
    pub cover_url: Option<String>,
    pub live_url: Option<String>,
    #[serde(default)]
    pub live_video_id: Option<String>,
    pub online: u64,
    pub started_at: Option<DateTime<Utc>>,
    pub checked_at: DateTime<Utc>,
    pub live_notify_enabled: bool,
    #[serde(default)]
    pub revision: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServerSettings {
    pub live_poll_seconds: u64,
    pub dynamic_poll_seconds: u64,
    pub auto_analyze_images: bool,
    pub live_stats_enabled: bool,
    /// YouTube 功能总开关；关闭时不发起任何 YouTube 请求。
    #[serde(default)]
    pub youtube_enabled: bool,
    /// 「寻血猎犬」开关：开启后服务端才会抓取 LAPLACE 生理期数据。
    #[serde(default)]
    pub fertility_enabled: bool,
    pub llm_base_url: String,
    pub llm_model: String,
    pub llm_prompt_version: String,
    /// 模型思考程度：auto 时不向模型发送该参数。
    #[serde(default)]
    pub llm_reasoning_effort: crate::settings::ReasoningEffort,
    /// 同时向模型端点发起的最大请求数。
    #[serde(default = "crate::settings::default_llm_parallelism")]
    pub llm_parallelism: u8,
    pub proxy_port: Option<u16>,
    #[serde(default)]
    pub revision: i64,
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            live_poll_seconds: 20,
            dynamic_poll_seconds: 300,
            auto_analyze_images: true,
            live_stats_enabled: false,
            youtube_enabled: false,
            fertility_enabled: false,
            llm_base_url: "https://api.openai.com/v1".to_owned(),
            llm_model: String::new(),
            llm_prompt_version: "schedule-v1".to_owned(),
            llm_reasoning_effort: crate::settings::ReasoningEffort::Auto,
            llm_parallelism: crate::settings::default_llm_parallelism(),
            proxy_port: None,
            revision: 1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncChange {
    pub seq: i64,
    pub entity_type: String,
    pub entity_id: String,
    pub operation: String,
    pub entity_revision: i64,
    pub payload: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncChangesPage {
    pub schema_version: u32,
    #[serde(default)]
    pub feed_id: String,
    pub from_seq: i64,
    pub to_seq: i64,
    pub latest_seq: i64,
    pub min_retained_seq: i64,
    pub has_more: bool,
    pub reset_required: bool,
    pub changes: Vec<SyncChange>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncBootstrap {
    pub schema_version: u32,
    #[serde(default)]
    pub feed_id: String,
    pub snapshot_revision: i64,
    pub min_retained_seq: i64,
    pub server_time: DateTime<Utc>,
    pub subscriptions: Vec<Streamer>,
    pub schedules: Vec<Schedule>,
    pub weekly_rules: Vec<WeeklyScheduleRule>,
    pub weekly_exceptions: Vec<WeeklyScheduleException>,
    pub schedule_sources: Vec<ScheduleSource>,
    pub source_suppressions: Vec<SourceSuppression>,
    pub server_settings: ServerSettings,
    pub live_statuses: Vec<LiveStatus>,
    pub live_sessions: Vec<LiveSession>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub app_version: String,
    pub last_seen_at: DateTime<Utc>,
    pub last_ack_seq: i64,
    pub online: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredEvent {
    pub seq: i64,
    #[serde(rename = "type")]
    pub event_type: String,
    pub payload: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthState {
    pub database_ok: bool,
    pub subscription_count: i64,
    pub schedule_count: i64,
    pub last_live_check_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshReport {
    pub refreshed_streamers: usize,
    pub failed_streamers: Vec<String>,
    pub new_schedules: usize,
    pub cancelled_schedules: usize,
    pub llm_calls: usize,
    pub llm_cache_hits: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RefreshProgress {
    pub streamer_id: i64,
    pub streamer_name: String,
    pub stage: String,
    pub completed: usize,
    pub total: usize,
    pub percent: u8,
    pub done: bool,
    pub failed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientSyncState {
    pub key: String,
    pub value: String,
    pub updated_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserve_room_id_comes_from_live_room_url_only() {
        for (raw, expected) in [
            ("https://live.bilibili.com/22625027", Some("22625027")),
            ("//live.bilibili.com/22625027?spm=1", Some("22625027")),
            (
                "https://live.bilibili.com/blackboard/activity-reserve.html?room_id=22625027",
                Some("22625027"),
            ),
            (
                "https://live.bilibili.com/blackboard/activity-reserve.html",
                None,
            ),
            ("https://www.bilibili.com/video/BV1xx", None),
            ("", None),
        ] {
            assert_eq!(reserve_room_id_from_url(raw).as_deref(), expected, "{raw}");
        }
    }

    #[test]
    fn reserve_card_ignores_legacy_rid_room_id_on_deserialize() {
        // 旧缓存把预约 id 写进 roomId，读回来必须丢掉，改由 jumpUrl 现算。
        let card: ReserveCard = serde_json::from_value(serde_json::json!({
            "title": "直播预约：周五杂谈",
            "description": "10月30日 20:00 直播",
            "roomId": "5866502",
            "jumpUrl": "https://live.bilibili.com/22625027",
            "stype": 2
        }))
        .expect("reserve card");
        assert!(card.room_id.is_none());
        assert_eq!(card.live_room_id().as_deref(), Some("22625027"));
        assert!(card.reserve_id.is_none());
        assert!(card.actual_start_at.is_none());
    }
}
