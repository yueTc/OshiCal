use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock as StdRwLock};

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, Timelike, Utc};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, RwLock};

use crate::bilibili::{BilibiliClient, FetchedDynamic, QrLoginPoll, QrLoginStart};
use crate::error::{AppError, AppResult};
use crate::fertility::{
    parse_fertility_payload, FertilityClient, FertilityResponse, FERTILITY_CACHE_TTL_HOURS,
};
use crate::live_stats::LiveStatsManager;
use crate::llm::{
    analysis_cache_key, events_from_raw, llm_base_urls_match, ContentAnalyzer, LlmClient,
    LlmConfig, LlmDiscoveryConfig, LlmEvent, LlmEventAction, LlmTestReport,
};
use crate::models::{
    AddSubscription, DynamicPost, FanHistory, FanRefreshReport, FertilitySnapshot, FertilityStatus,
    LiveRevenueSummary, LiveStatus, NewSchedule, NewWeeklyScheduleRule, RefreshProgress,
    RefreshReport, RevenueWindows, Schedule, Streamer, UpdateSchedule, UpdateSubscription,
    UpdateWeeklyScheduleRule, WeeklyScheduleRule,
};
use crate::network::{test_google, ProxyTestReport};
use crate::schedule::{parse_reserve_schedule, parse_text_schedule, ParsedSchedule};
use crate::settings::{load_settings, AppSettings, RuntimeSecrets};
use crate::store::{FertilityCache, SqliteStore};

const A_SOUL_OFFICIAL_MID: &str = "703007996";
const A_SOUL_MEMBER_MIDS: &[&str] = &["672342685", "672328094", "672353429"];
pub const FAN_POLL_INTERVAL_SECONDS: u64 = 60 * 60;
const TITLE_REUSE_LOOKBACK_DAYS: i64 = 56;
const TITLE_REUSE_SLOT_TOLERANCE_MINUTES: i64 = 30;
/// 预约卡片与正文文字指向同一场直播时允许的时间差（分钟）。
/// 超过这个差值就当成两场不同的日程：预约只管卡片那一场，
/// 正文里另写的时间点（例如预约 06:00 的比赛、正文另说“今晚20:00来杂谈”）仍要入库。
const RESERVE_DUPLICATE_TOLERANCE_MINUTES: i64 = 10;
const FAN_SNAPSHOT_RETENTION_DAYS: i64 = 90;
/// 「立即刷新」最多等待的秒数：超过就回落到缓存，避免界面长时间停在「读取中」。
const FERTILITY_FORCE_REFRESH_TIMEOUT_SECONDS: u64 = 15;

/// LAPLACE 抓取单飞标记：同一进程内只允许一个抓取在跑，避免重复请求把上游刷成风控。
static FERTILITY_REFRESH_RUNNING: AtomicBool = AtomicBool::new(false);

/// 单飞标记的 RAII 释放器：正常返回、提前 return 或 panic 都会释放。
struct FertilityRefreshGuard;

impl Drop for FertilityRefreshGuard {
    fn drop(&mut self) {
        FERTILITY_REFRESH_RUNNING.store(false, Ordering::SeqCst);
    }
}

/// 抢到抓取权时返回守卫，已有抓取在跑时返回 `None`。
fn begin_fertility_refresh() -> Option<FertilityRefreshGuard> {
    if FERTILITY_REFRESH_RUNNING.swap(true, Ordering::SeqCst) {
        return None;
    }
    Some(FertilityRefreshGuard)
}

#[derive(Clone)]
pub struct AppService {
    store: SqliteStore,
    bili: Arc<StdRwLock<Arc<BilibiliClient>>>,
    llm: Arc<StdRwLock<Arc<dyn ContentAnalyzer>>>,
    fertility: Arc<StdRwLock<Arc<FertilityClient>>>,
    secrets: Arc<RwLock<RuntimeSecrets>>,
    llm_key_binding: Arc<RwLock<Option<(String, String)>>>,
    live_stats: LiveStatsManager,
    refresh_lock: Arc<Mutex<()>>,
    live_check_locks: Arc<Mutex<HashMap<i64, Arc<Mutex<()>>>>>,
}

impl AppService {
    pub fn new(store: SqliteStore, secrets: RuntimeSecrets) -> AppResult<Self> {
        Self::new_with_proxy(store, secrets, None)
    }

    pub fn new_with_proxy(
        store: SqliteStore,
        secrets: RuntimeSecrets,
        proxy_port: Option<u16>,
    ) -> AppResult<Self> {
        let bili = Arc::new(BilibiliClient::new_with_proxy(
            secrets.bili_cookie.clone(),
            proxy_port,
        )?);
        let llm = Arc::new(LlmClient::new_with_proxy(proxy_port)?);
        Ok(Self {
            store,
            bili: Arc::new(StdRwLock::new(bili)),
            llm: Arc::new(StdRwLock::new(llm)),
            fertility: Arc::new(StdRwLock::new(Arc::new(FertilityClient::new_with_proxy(
                proxy_port,
            )?))),
            secrets: Arc::new(RwLock::new(secrets)),
            llm_key_binding: Arc::new(RwLock::new(None)),
            live_stats: LiveStatsManager::default(),
            refresh_lock: Arc::new(Mutex::new(())),
            live_check_locks: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn with_analyzer(
        store: SqliteStore,
        secrets: RuntimeSecrets,
        analyzer: Arc<dyn ContentAnalyzer>,
    ) -> AppResult<Self> {
        let bili = Arc::new(BilibiliClient::new(secrets.bili_cookie.clone())?);
        Ok(Self {
            store,
            bili: Arc::new(StdRwLock::new(bili)),
            llm: Arc::new(StdRwLock::new(analyzer)),
            fertility: Arc::new(StdRwLock::new(Arc::new(FertilityClient::new()?))),
            secrets: Arc::new(RwLock::new(secrets)),
            llm_key_binding: Arc::new(RwLock::new(None)),
            live_stats: LiveStatsManager::default(),
            refresh_lock: Arc::new(Mutex::new(())),
            live_check_locks: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn store(&self) -> &SqliteStore {
        &self.store
    }

    fn bili_client(&self) -> Arc<BilibiliClient> {
        self.bili
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn llm_analyzer(&self) -> Arc<dyn ContentAnalyzer> {
        self.llm
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn fertility_client(&self) -> Arc<FertilityClient> {
        self.fertility
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub async fn update_proxy_port(&self, proxy_port: Option<u16>) -> AppResult<()> {
        let bili_cookie = self.secrets.read().await.bili_cookie.clone();
        let bili = Arc::new(BilibiliClient::new_with_proxy(bili_cookie, proxy_port)?);
        let llm: Arc<dyn ContentAnalyzer> = Arc::new(LlmClient::new_with_proxy(proxy_port)?);
        let fertility = Arc::new(FertilityClient::new_with_proxy(proxy_port)?);
        *self
            .bili
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = bili;
        *self
            .llm
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = llm;
        *self
            .fertility
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = fertility;
        Ok(())
    }

    pub async fn test_proxy(&self, proxy_port: u16) -> AppResult<ProxyTestReport> {
        test_google(proxy_port).await
    }

    async fn acquire_refresh_lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.refresh_lock.lock().await
    }

    async fn live_check_lock(&self, streamer_id: i64) -> Arc<Mutex<()>> {
        self.live_check_locks
            .lock()
            .await
            .entry(streamer_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    async fn capture_avatar_data(&self, avatar_url: &str) -> Option<String> {
        let avatar_url = avatar_url.trim();
        if avatar_url.is_empty() || avatar_url.starts_with("data:image/") {
            return None;
        }
        match self.bili_client().fetch_avatar_data_url(avatar_url).await {
            Ok(value) => Some(value),
            Err(error) => {
                tracing::warn!(%error, "capture streamer avatar failed");
                None
            }
        }
    }

    async fn backfill_avatar_captures(&self, streamers: &[Streamer]) {
        let mut seen = HashSet::new();
        for streamer in streamers {
            if !seen.insert(streamer.id) || streamer.avatar_url.starts_with("data:image/") {
                continue;
            }
            let Some(avatar) = self.capture_avatar_data(&streamer.avatar_url).await else {
                continue;
            };
            if let Err(error) = self
                .store
                .update_streamer_avatar(streamer.id, &avatar)
                .await
            {
                tracing::warn!(%error, streamer_id = streamer.id, "store captured avatar failed");
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
    }

    pub async fn update_secrets(&self, secrets: RuntimeSecrets) -> AppResult<()> {
        self.bili_client()
            .set_cookie(secrets.bili_cookie.clone())
            .await;
        *self.secrets.write().await = secrets;
        Ok(())
    }

    pub async fn update_bili_cookie(&self, cookie: Option<String>) -> AppResult<()> {
        let cookie = cookie
            .map(|value| value.replace(['\r', '\n'], "").trim().to_owned())
            .filter(|value| !value.is_empty());
        self.bili_client().set_cookie(cookie.clone()).await;
        self.secrets.write().await.bili_cookie = cookie;
        Ok(())
    }

    pub async fn bili_cookie_configured(&self) -> bool {
        self.secrets.read().await.bili_cookie.is_some()
    }

    pub async fn llm_api_key(&self) -> Option<String> {
        self.secrets.read().await.llm_api_key.clone()
    }

    pub async fn update_llm_api_key(&self, api_key: String) -> AppResult<()> {
        *self.llm_key_binding.write().await = None;
        self.secrets.write().await.llm_api_key = Some(api_key);
        Ok(())
    }

    pub async fn update_bound_llm_api_key(
        &self,
        api_key: String,
        base_url: Option<String>,
    ) -> AppResult<()> {
        // Install the scope first: a concurrent reader can only withhold a key,
        // never send a new key to the previous endpoint during a two-step save.
        *self.llm_key_binding.write().await = Some((api_key.clone(), base_url.unwrap_or_default()));
        self.secrets.write().await.llm_api_key = Some(api_key);
        Ok(())
    }

    async fn llm_key_for_base_url(&self, base_url: &str) -> Option<String> {
        let key = self.secrets.read().await.llm_api_key.clone()?;
        if let Some((bound_key, bound_url)) = self.llm_key_binding.read().await.as_ref() {
            if bound_key != &key
                || bound_url.is_empty()
                || !llm_base_urls_match(base_url, bound_url).unwrap_or(false)
            {
                return None;
            }
        }
        Some(key)
    }

    pub async fn test_llm(&self, mut config: LlmConfig) -> AppResult<LlmTestReport> {
        if config.api_key.trim().is_empty() {
            let settings = load_settings(&self.store).await?;
            if !settings.llm_base_url.trim().is_empty()
                && llm_base_urls_match(&config.base_url, &settings.llm_base_url)?
            {
                config.api_key = self
                    .llm_key_for_base_url(&config.base_url)
                    .await
                    .unwrap_or_default();
            }
        }
        self.llm_analyzer().test_calendar_image(&config).await
    }

    pub async fn list_llm_models(&self, mut config: LlmDiscoveryConfig) -> AppResult<Vec<String>> {
        if config.api_key.trim().is_empty() {
            let settings = load_settings(&self.store).await?;
            if !settings.llm_base_url.trim().is_empty()
                && llm_base_urls_match(&config.base_url, &settings.llm_base_url)?
            {
                config.api_key = self
                    .llm_key_for_base_url(&config.base_url)
                    .await
                    .unwrap_or_default();
            }
        }
        self.llm_analyzer().list_models(&config).await
    }

    pub async fn search_accounts(
        &self,
        keyword: &str,
    ) -> AppResult<Vec<crate::models::AccountSearchResult>> {
        let keyword = keyword.trim();
        if keyword.is_empty() || keyword.chars().count() > 100 {
            return Err(crate::error::AppError::validation(
                "搜索关键词长度必须为 1 到 100 字",
            ));
        }
        let subscriptions = self.store.list_streamers().await?;
        let local_matches: Vec<crate::models::AccountSearchResult> = subscriptions
            .iter()
            .filter(|streamer| search_matches_subscription(keyword, streamer))
            .map(account_from_streamer)
            .collect();
        let mut results = match self.bili_client().search_accounts(keyword).await {
            Ok(results) => results,
            Err(error) if !local_matches.is_empty() => {
                tracing::warn!(%error, "Bilibili account search failed; using local exact matches");
                Vec::new()
            }
            Err(error) => return Err(error),
        };
        results.extend(local_matches);
        dedupe_and_rank_search_results(&mut results, keyword, &subscriptions);
        Ok(results)
    }

    pub async fn create_bili_qr_login(&self) -> AppResult<QrLoginStart> {
        self.bili_client().create_qr_login().await
    }

    pub async fn poll_bili_qr_login(&self, qrcode_key: &str) -> AppResult<QrLoginPoll> {
        self.bili_client().poll_qr_login(qrcode_key).await
    }

    pub async fn add_subscription(&self, mut input: AddSubscription) -> AppResult<Streamer> {
        if input.name.as_deref().unwrap_or_default().trim().is_empty()
            || input
                .avatar_url
                .as_deref()
                .unwrap_or_default()
                .trim()
                .is_empty()
            || input.room_id.is_none()
        {
            let account = self.bili_client().fetch_account(&input.mid).await?;
            input.name = input.name.or(Some(account.name));
            input.avatar_url = input.avatar_url.or(Some(account.avatar_url));
            input.room_id = input.room_id.or(account.room_id);
        }
        if let Some(avatar) = self
            .capture_avatar_data(input.avatar_url.as_deref().unwrap_or_default())
            .await
        {
            input.avatar_url = Some(avatar);
        }
        self.store.add_streamer_subscription(&input).await
    }

    pub async fn add_linked_account(
        &self,
        streamer_id: i64,
        mid: &str,
    ) -> AppResult<crate::models::LinkedAccount> {
        let account = self.bili_client().fetch_account(mid).await?;
        let avatar_url = self
            .capture_avatar_data(&account.avatar_url)
            .await
            .unwrap_or(account.avatar_url);
        self.store
            .add_linked_account(streamer_id, mid, &account.name, &avatar_url)
            .await
    }

    pub async fn update_subscription(
        &self,
        id: i64,
        update: &UpdateSubscription,
    ) -> AppResult<Streamer> {
        let lock = self.live_check_lock(id).await;
        let _guard = lock.lock().await;
        let updated = self.store.update_streamer_subscription(id, update).await?;
        if update.live_stats_enabled == Some(false) {
            self.live_stats.stop(id, Utc::now()).await;
        }
        Ok(updated)
    }

    pub async fn reorder_subscriptions(&self, ids: &[i64]) -> AppResult<Vec<Streamer>> {
        self.store.reorder_subscriptions(ids).await
    }

    pub async fn delete_subscription(&self, id: i64) -> AppResult<()> {
        let lock = self.live_check_lock(id).await;
        let _guard = lock.lock().await;
        self.live_stats.stop(id, Utc::now()).await;
        self.store.delete_subscription(id).await?;
        if let Err(error) = self
            .store
            .append_event(
                "schedule_changed",
                &json!({"action": "subscription_deleted", "streamerId": id}),
            )
            .await
        {
            tracing::warn!(%error, streamer_id = id, "append subscription deletion event failed");
        }
        Ok(())
    }

    pub async fn list_subscriptions(&self) -> AppResult<Vec<Streamer>> {
        self.store.list_streamers().await
    }

    pub async fn list_schedules(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> AppResult<Vec<Schedule>> {
        self.materialize_weekly_rules(from, to).await?;
        self.store.list_schedules(from, to, false).await
    }

    pub async fn create_schedule(&self, schedule: &NewSchedule) -> AppResult<Schedule> {
        let (schedule, _) = self.store.upsert_schedule(schedule).await?;
        if let Err(error) = self
            .store
            .append_event(
                "schedule_changed",
                &json!({"action": "created", "scheduleId": schedule.id}),
            )
            .await
        {
            tracing::warn!(%error, "append schedule event failed");
        }
        Ok(schedule)
    }

    pub async fn update_schedule(&self, id: i64, update: &UpdateSchedule) -> AppResult<Schedule> {
        let schedule = self.store.update_schedule(id, update).await?;
        if let Err(error) = self
            .store
            .append_event(
                "schedule_changed",
                &json!({"action": "updated", "scheduleId": id}),
            )
            .await
        {
            tracing::warn!(%error, "append schedule event failed");
        }
        Ok(schedule)
    }

    pub async fn delete_schedule(&self, id: i64) -> AppResult<()> {
        self.store.delete_schedule(id).await?;
        if let Err(error) = self
            .store
            .append_event(
                "schedule_changed",
                &json!({"action": "deleted", "scheduleId": id}),
            )
            .await
        {
            tracing::warn!(%error, "append schedule event failed");
        }
        Ok(())
    }

    pub async fn list_weekly_rules(
        &self,
        streamer_id: Option<i64>,
    ) -> AppResult<Vec<WeeklyScheduleRule>> {
        self.store.list_weekly_rules(streamer_id).await
    }

    pub async fn create_weekly_rule(
        &self,
        input: &NewWeeklyScheduleRule,
    ) -> AppResult<WeeklyScheduleRule> {
        let (rule, created) = self.store.add_weekly_rule_idempotent(input).await?;
        let now = Utc::now();
        self.materialize_weekly_rules(now, now + Duration::days(84))
            .await?;
        if created {
            let _ = self
                .store
                .append_event(
                    "weekly_rule_changed",
                    &json!({"action": "created", "ruleId": rule.id, "streamerId": rule.streamer_id}),
                )
                .await;
        }
        Ok(rule)
    }

    pub async fn update_weekly_rule(
        &self,
        id: i64,
        update: &UpdateWeeklyScheduleRule,
    ) -> AppResult<WeeklyScheduleRule> {
        let rule = self.store.update_weekly_rule(id, update).await?;
        self.store
            .delete_future_weekly_occurrences(id, true)
            .await?;
        let now = Utc::now();
        self.materialize_weekly_rules(now, now + Duration::days(84))
            .await?;
        let _ = self
            .store
            .append_event(
                "weekly_rule_changed",
                &json!({"action": "updated", "ruleId": id, "streamerId": rule.streamer_id}),
            )
            .await;
        Ok(rule)
    }

    pub async fn delete_weekly_rule(&self, id: i64) -> AppResult<()> {
        let rule = self.store.get_weekly_rule(id).await?;
        self.store.delete_weekly_rule(id).await?;
        let _ = self
            .store
            .append_event(
                "weekly_rule_changed",
                &json!({"action": "deleted", "ruleId": id, "streamerId": rule.streamer_id}),
            )
            .await;
        Ok(())
    }

    pub async fn materialize_weekly_rules(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> AppResult<usize> {
        if to <= from {
            return Ok(0);
        }
        let now = Utc::now();
        let from_date = crate::weekly::china_date(from.max(now - Duration::hours(1)));
        let requested_to = crate::weekly::china_date(to);
        let to_date = requested_to.min(from_date + Duration::days(366));
        if to_date < from_date {
            return Ok(0);
        }
        let streamers: HashMap<i64, Streamer> = self
            .store
            .list_streamers()
            .await?
            .into_iter()
            .map(|streamer| (streamer.id, streamer))
            .collect();
        let mut created = 0;
        for rule in self.store.list_weekly_rules(None).await? {
            if !rule.enabled {
                continue;
            }
            let Some(streamer) = streamers.get(&rule.streamer_id) else {
                continue;
            };
            let Ok(effective_from) = NaiveDate::parse_from_str(&rule.effective_from, "%Y-%m-%d")
            else {
                continue;
            };
            let effective_until = rule
                .effective_until
                .as_deref()
                .and_then(|value| NaiveDate::parse_from_str(value, "%Y-%m-%d").ok());
            let mut date = from_date.max(effective_from);
            let end_date = effective_until.map_or(to_date, |until| to_date.min(until));
            while date <= end_date {
                if crate::weekly::occurs_on(rule.weekdays_mask, date) {
                    let occurrence_date = date.format("%Y-%m-%d").to_string();
                    if !self
                        .store
                        .weekly_exception_exists(rule.id, &occurrence_date)
                        .await?
                    {
                        if let Some((start_at, end_at)) = crate::weekly::occurrence_bounds(
                            &rule.start_time,
                            rule.end_time.as_deref(),
                            &occurrence_date,
                        ) {
                            if start_at >= now {
                                self.store
                                    .upsert_weekly_occurrence(
                                        &rule,
                                        streamer,
                                        &occurrence_date,
                                        start_at,
                                        end_at,
                                    )
                                    .await?;
                                created += 1;
                            }
                        }
                    }
                }
                date += Duration::days(1);
            }
        }
        Ok(created)
    }

    pub async fn list_live_sessions(
        &self,
        streamer_id: Option<i64>,
        limit: i64,
    ) -> AppResult<Vec<crate::models::LiveSession>> {
        self.store.list_live_sessions(streamer_id, limit).await
    }

    pub async fn list_live_revenue_summaries(
        &self,
        windows: RevenueWindows,
        streamer_id: Option<i64>,
    ) -> AppResult<Vec<LiveRevenueSummary>> {
        if !windows.is_valid() {
            return Err(AppError::validation("收入统计区间的起点必须早于终点"));
        }
        self.store
            .list_live_revenue_summaries(windows, streamer_id)
            .await
    }

    pub async fn live_session_for_schedule(
        &self,
        schedule_id: i64,
    ) -> AppResult<Option<crate::models::LiveSession>> {
        self.store.find_live_session_for_schedule(schedule_id).await
    }
    pub async fn list_live_statuses(&self) -> AppResult<Vec<LiveStatus>> {
        self.store.list_live_statuses().await
    }

    pub async fn get_fan_history(&self, streamer_id: i64, days: i64) -> AppResult<FanHistory> {
        if !(1..=FAN_SNAPSHOT_RETENTION_DAYS).contains(&days) {
            return Err(AppError::validation("粉丝历史范围必须在 1 到 90 天之间"));
        }
        let streamer = self.store.get_streamer(streamer_id).await?;
        let snapshots = self
            .store
            .list_fan_snapshots(streamer_id, Utc::now() - Duration::days(days))
            .await?;
        let checked_at = snapshots.last().map(|snapshot| snapshot.captured_at);
        Ok(FanHistory {
            streamer_id,
            current_fans: streamer.fans,
            checked_at,
            snapshots,
        })
    }

    async fn prune_fan_snapshots(&self) -> AppResult<u64> {
        let cutoff = (Utc::now() - Duration::days(FAN_SNAPSHOT_RETENTION_DAYS)).to_rfc3339();
        let result = sqlx::query("DELETE FROM fan_snapshots WHERE captured_at < ?")
            .bind(cutoff)
            .execute(self.store.pool())
            .await?;
        Ok(result.rows_affected())
    }

    pub async fn refresh_streamer_fans(&self, streamer_id: i64) -> AppResult<FanHistory> {
        let streamer = self.store.get_streamer(streamer_id).await?;
        let fans = self.bili_client().fetch_fan_count(&streamer.mid).await?;
        self.store
            .record_fan_snapshot(streamer.id, fans, Utc::now())
            .await?;
        self.get_fan_history(streamer_id, 30).await
    }

    pub async fn refresh_all_fans(&self) -> AppResult<FanRefreshReport> {
        let streamers = self.store.list_streamers().await?;
        let mut report = FanRefreshReport {
            refreshed_streamers: 0,
            failed_streamers: Vec::new(),
        };
        let bili = self.bili_client();
        for (index, streamer) in streamers.iter().enumerate() {
            match bili.fetch_fan_count(&streamer.mid).await {
                Ok(fans) => {
                    match self
                        .store
                        .record_fan_snapshot(streamer.id, fans, Utc::now())
                        .await
                    {
                        Ok(_) => report.refreshed_streamers += 1,
                        Err(error) => report
                            .failed_streamers
                            .push(format!("{}: {error}", streamer.name)),
                    }
                }
                Err(error) => {
                    tracing::warn!(streamer_id = streamer.id, mid = %streamer.mid, %error, "粉丝数采集失败");
                    report
                        .failed_streamers
                        .push(format!("{}: {error}", streamer.name));
                }
            }
            if index % 5 == 4 && index + 1 < streamers.len() {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
        }
        if let Err(error) = self.prune_fan_snapshots().await {
            tracing::warn!(%error, "清理过期粉丝快照失败");
            report
                .failed_streamers
                .push(format!("粉丝快照清理: {error}"));
        }
        Ok(report)
    }

    /// 读取 LAPLACE 生理期数据，并与当前订阅主播匹配。
    ///
    /// 「寻血猎犬」关闭时直接返回 `enabled = false` 的空快照，**不读缓存也不发网络请求**。
    ///
    /// 命中 6 小时内的缓存时直接返回；缓存过期或为空时**不在请求路径上等网络**：立即返回
    /// 现有缓存（标记 `stale`）并触发一次后台单飞刷新，客户端不会长时间停在「读取中」。
    /// `force_refresh`（界面上的「立即刷新」）最多等待 15 秒，失败或超时同样回落到缓存。
    pub async fn list_fertility_statuses(
        &self,
        force_refresh: bool,
    ) -> AppResult<FertilitySnapshot> {
        let settings = load_settings(&self.store).await?;
        if !settings.fertility_enabled {
            return Ok(FertilitySnapshot::disabled());
        }
        let streamers = self.store.list_streamers().await?;
        if streamers.is_empty() {
            return Ok(FertilitySnapshot {
                enabled: true,
                source: "none".to_owned(),
                ..FertilitySnapshot::disabled()
            });
        }

        let forced = if force_refresh {
            self.try_force_fertility_refresh(&streamers).await
        } else {
            None
        };
        if let Some(snapshot) = forced {
            return Ok(snapshot);
        }

        let cached = self.store.get_fertility_cache().await?;
        let fresh = cached.as_ref().is_some_and(|cache| {
            Utc::now().signed_duration_since(cache.fetched_at)
                < Duration::hours(FERTILITY_CACHE_TTL_HOURS)
        });
        let reusable = if fresh && !force_refresh {
            Self::fertility_snapshot_from_cache(&streamers, cached.as_ref(), false, None)
        } else {
            None
        };
        if let Some(snapshot) = reusable {
            return Ok(snapshot);
        }

        let scheduled = self.spawn_fertility_refresh();
        let warning = if scheduled {
            "LAPLACE 数据正在后台刷新，先返回缓存数据"
        } else {
            "LAPLACE 数据刷新中，先返回缓存数据"
        };
        if let Some(snapshot) = Self::fertility_snapshot_from_cache(
            &streamers,
            cached.as_ref(),
            true,
            Some(warning.to_owned()),
        ) {
            return Ok(snapshot);
        }
        Ok(FertilitySnapshot {
            enabled: true,
            source: "none".to_owned(),
            stale: true,
            warning: Some(warning.to_owned()),
            ..FertilitySnapshot::disabled()
        })
    }

    /// 抓一次 LAPLACE 并写入缓存。只在后台任务或「立即刷新」里调用，会触网。
    async fn refresh_fertility_snapshot(
        &self,
        streamers: &[Streamer],
    ) -> AppResult<FertilitySnapshot> {
        let (payload, source, fetched_at) = self.fertility_client().fetch().await?;
        let serialized = serde_json::to_string(&payload)?;
        if let Err(error) = self
            .store
            .save_fertility_cache(&serialized, fetched_at, &source)
            .await
        {
            tracing::warn!(%error, "写入 LAPLACE 缓存失败");
        }
        Ok(Self::build_fertility_snapshot(
            streamers, &payload, fetched_at, source, false, None,
        ))
    }

    /// 「立即刷新」：抢到抓取权后同步抓一次，最多等 15 秒；抢不到或失败返回 `None`，
    /// 由调用方回落到缓存数据。
    async fn try_force_fertility_refresh(
        &self,
        streamers: &[Streamer],
    ) -> Option<FertilitySnapshot> {
        let _guard = begin_fertility_refresh()?;
        match tokio::time::timeout(
            std::time::Duration::from_secs(FERTILITY_FORCE_REFRESH_TIMEOUT_SECONDS),
            self.refresh_fertility_snapshot(streamers),
        )
        .await
        {
            Ok(Ok(snapshot)) => Some(snapshot),
            Ok(Err(error)) => {
                tracing::warn!(%error, "刷新 LAPLACE 生理期数据失败，回落到缓存数据");
                None
            }
            Err(_) => {
                tracing::warn!("刷新 LAPLACE 生理期数据超时，回落到缓存数据");
                None
            }
        }
    }

    /// 把缓存里的 LAPLACE 列表转成快照；缓存解析失败时返回 `None`。
    fn fertility_snapshot_from_cache(
        streamers: &[Streamer],
        cache: Option<&FertilityCache>,
        stale: bool,
        warning: Option<String>,
    ) -> Option<FertilitySnapshot> {
        let cache = cache?;
        let payload = match parse_fertility_payload(&cache.payload_json) {
            Ok(payload) => payload,
            Err(error) => {
                tracing::warn!(%error, "缓存的 LAPLACE 数据无法解析，忽略该缓存");
                return None;
            }
        };
        Some(Self::build_fertility_snapshot(
            streamers,
            &payload,
            cache.fetched_at,
            cache.source.clone(),
            stale,
            warning,
        ))
    }

    fn build_fertility_snapshot(
        streamers: &[Streamer],
        payload: &FertilityResponse,
        fetched_at: DateTime<Utc>,
        source: String,
        stale: bool,
        warning: Option<String>,
    ) -> FertilitySnapshot {
        let mut statuses = match_fertility_statuses(streamers, payload);
        let matched = statuses.len();
        statuses.sort_by_key(|item| {
            let rank = match item.status.as_str() {
                "menstruating" => 0,
                "fertile" => 1,
                "ovulating" => 2,
                "normal" => 3,
                _ => 4,
            };
            (rank, item.streamer_name.clone())
        });
        FertilitySnapshot {
            enabled: true,
            fetched_at,
            source,
            stale,
            warning,
            total_available: payload.total.max(payload.data.len()),
            matched,
            statuses,
        }
    }

    /// 后台单飞刷新：同一进程内只跑一个 LAPLACE 抓取。
    fn spawn_fertility_refresh(&self) -> bool {
        let Some(guard) = begin_fertility_refresh() else {
            return false;
        };
        let service = self.clone();
        tokio::spawn(async move {
            let _guard = guard;
            if let Err(error) = service.refresh_fertility_if_enabled_inner().await {
                tracing::warn!(%error, "后台刷新 LAPLACE 生理期数据失败");
            }
        });
        true
    }

    /// 采集循环入口：开关关闭时什么都不做，返回 `Ok(None)`。
    pub async fn refresh_fertility_if_enabled(&self) -> AppResult<Option<usize>> {
        let Some(_guard) = begin_fertility_refresh() else {
            return Ok(None);
        };
        self.refresh_fertility_if_enabled_inner().await
    }

    async fn refresh_fertility_if_enabled_inner(&self) -> AppResult<Option<usize>> {
        let settings = load_settings(&self.store).await?;
        if !settings.fertility_enabled {
            return Ok(None);
        }
        let streamers = self.store.list_streamers().await?;
        if streamers.is_empty() {
            return Ok(Some(0));
        }
        let snapshot = self.refresh_fertility_snapshot(&streamers).await?;
        Ok(Some(snapshot.matched))
    }

    pub async fn check_live_all(&self) -> AppResult<Vec<LiveStatus>> {
        self.check_live_all_inner(true).await
    }

    pub async fn prime_live_statuses(&self) -> AppResult<Vec<LiveStatus>> {
        let statuses = self.check_live_all_inner(false).await?;
        // Startup priming intentionally suppresses transition notifications, but
        // clients still need to replace cached live dots with the fresh state.
        self.store
            .append_event(
                "live_status_snapshot",
                &json!({
                    "checkedAt": Utc::now(),
                    "count": statuses.len()
                }),
            )
            .await?;
        Ok(statuses)
    }

    async fn check_live_all_inner(&self, emit_transitions: bool) -> AppResult<Vec<LiveStatus>> {
        let streamers = self.store.list_streamers().await?;
        let live_stats_enabled = load_settings(&self.store).await?.live_stats_enabled;
        for (index, streamer) in streamers.iter().enumerate() {
            let streamer_lock = self.live_check_lock(streamer.id).await;
            let _streamer_guard = streamer_lock.lock().await;
            let Some((room_id, streamer_stats_enabled)) =
                self.store.live_collection_settings(streamer.id).await?
            else {
                self.live_stats.stop(streamer.id, Utc::now()).await;
                continue;
            };
            let stats_enabled = live_stats_enabled && streamer_stats_enabled;
            if !stats_enabled {
                // Disabling statistics must stop an existing collector even when
                // the live-status request below fails or no room can be resolved.
                let disabled_at = Utc::now();
                let open_session = self.store.latest_open_live_session(streamer.id).await?;
                self.live_stats.stop(streamer.id, disabled_at).await;
                if let Some(session) = open_session {
                    self.store
                        .finish_open_live_session(session.id, disabled_at)
                        .await?;
                }
            }
            if index > 0 && index % 5 == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
            let room_id = match room_id {
                Some(room_id) => Some(room_id),
                None => match self.bili_client().resolve_room_id(&streamer.mid).await {
                    Ok(room_id) => {
                        if let Some(room_id) = &room_id {
                            if let Err(error) =
                                self.store.set_streamer_room(streamer.id, room_id).await
                            {
                                tracing::warn!(%error, streamer_id = streamer.id, "save room id failed");
                            }
                        }
                        room_id
                    }
                    Err(error) => {
                        tracing::warn!(%error, mid = %streamer.mid, "resolve room id failed");
                        self.store
                            .record_streamer_error(streamer.id, &error.to_string())
                            .await?;
                        continue;
                    }
                },
            };
            let Some(room_id) = room_id else {
                continue;
            };
            let snapshot = match self.bili_client().fetch_live_status(&room_id).await {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    self.store
                        .record_streamer_error(streamer.id, &error.to_string())
                        .await?;
                    continue;
                }
            };
            let previous = self.store.set_live_status(streamer.id, &snapshot).await?;
            if stats_enabled && snapshot.is_live {
                let started_at = snapshot.started_at.unwrap_or(snapshot.checked_at);
                match self
                    .store
                    .ensure_live_session(
                        streamer.id,
                        &room_id,
                        &streamer.name,
                        &snapshot.title,
                        snapshot.cover_url.as_deref(),
                        started_at,
                        snapshot.checked_at,
                    )
                    .await
                {
                    Ok(session) => {
                        if let Err(error) = self
                            .live_stats
                            .monitor(
                                self.store.clone(),
                                self.bili_client(),
                                streamer.id,
                                &room_id,
                                Some(&session),
                                snapshot.checked_at,
                            )
                            .await
                        {
                            tracing::warn!(%error, streamer_id = streamer.id, "切换直播采集场次失败");
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, streamer_id = streamer.id, "创建直播数据场次失败");
                    }
                }
            } else if stats_enabled {
                let monitored = self
                    .live_stats
                    .monitor(
                        self.store.clone(),
                        self.bili_client(),
                        streamer.id,
                        &room_id,
                        None,
                        snapshot.checked_at,
                    )
                    .await;
                if let Err(error) = monitored {
                    tracing::warn!(%error, streamer_id = streamer.id, "切换离线收入采集失败");
                } else if let Some(session) =
                    self.store.latest_open_live_session(streamer.id).await?
                {
                    self.store
                        .finish_open_live_session(session.id, snapshot.checked_at)
                        .await?;
                }
            }
            if emit_transitions
                && streamer.live_checked_at.is_some()
                && previous != snapshot.is_live
            {
                self.store
                    .append_event(
                        "live_status",
                        &json!({
                            "streamerId": streamer.id,
                            "mid": streamer.mid,
                            "streamerName": streamer.name,
                            "previousIsLive": previous,
                            "isLive": snapshot.is_live,
                            "title": snapshot.title,
                            "coverUrl": snapshot.cover_url,
                            "liveUrl": snapshot.live_url,
                            "online": snapshot.online,
                            "startedAt": snapshot.started_at,
                            "checkedAt": snapshot.checked_at,
                            "liveNotifyEnabled": streamer.live_notify_enabled
                        }),
                    )
                    .await?;
            }
        }
        self.store.list_live_statuses().await
    }

    pub async fn refresh_all(&self) -> AppResult<RefreshReport> {
        // A manual refresh may arrive while the periodic monitor is running.
        // Queue it instead of failing and discarding the caller's progress UI.
        let _guard = self.acquire_refresh_lock().await;
        self.repair_reserve_room_urls().await;
        let settings = load_settings(&self.store).await?;
        let llm_config = self.current_llm_config(&settings).await;
        let streamers = self.store.list_streamers().await?;
        self.backfill_avatar_captures(&streamers).await;
        let sources = sources_for_streamers(&streamers);
        self.refresh_sources(&sources, &settings, llm_config.as_ref(), None, &|_| {})
            .await
    }

    /// 历史数据里预约卡 `rid` 被当成房间号，地址会指向别人的直播间。
    /// 清掉这类地址后，双击卡片会回退到主播自己的直播间。
    pub async fn repair_reserve_room_urls(&self) {
        match self.store.repair_misattributed_reserve_room_urls().await {
            Ok(0) => {}
            Ok(repaired) => {
                tracing::info!(repaired, "已清空错位的预约日程直播间地址");
            }
            Err(error) => tracing::warn!(%error, "修复预约日程直播间地址失败"),
        }
    }

    pub async fn refresh_streamer(&self, streamer_id: i64) -> AppResult<RefreshReport> {
        self.refresh_streamer_with_progress(streamer_id, |_| {})
            .await
    }

    pub async fn refresh_streamer_with_progress<P>(
        &self,
        streamer_id: i64,
        on_progress: P,
    ) -> AppResult<RefreshReport>
    where
        P: Fn(RefreshProgress) + Send + Sync,
    {
        // Keep one refresh in flight, but let a requested refresh wait for the
        // current background run instead of returning an immediate validation error.
        let _guard = self.acquire_refresh_lock().await;
        let streamer = self.store.get_streamer(streamer_id).await?;
        self.backfill_avatar_captures(std::slice::from_ref(&streamer))
            .await;
        emit_progress(
            &streamer,
            "准备抓取主播与官号动态",
            0,
            0,
            3,
            false,
            false,
            &on_progress,
        );
        let result = async {
            let settings = load_settings(&self.store).await?;
            let llm_config = self.current_llm_config(&settings).await;
            let sources = sources_for_streamers(std::slice::from_ref(&streamer));
            self.refresh_sources(
                &sources,
                &settings,
                llm_config.as_ref(),
                Some(&streamer),
                &on_progress,
            )
            .await
        }
        .await;
        match &result {
            Ok(report) => {
                let failed = !report.failed_streamers.is_empty();
                emit_progress(
                    &streamer,
                    if failed {
                        "刷新完成，但部分来源失败"
                    } else {
                        "刷新完成"
                    },
                    1,
                    1,
                    100,
                    true,
                    failed,
                    &on_progress,
                );
            }
            Err(error) => {
                emit_progress(
                    &streamer,
                    &format!("刷新失败: {error}"),
                    1,
                    1,
                    100,
                    true,
                    true,
                    &on_progress,
                );
            }
        }
        result
    }

    async fn current_llm_config(&self, settings: &AppSettings) -> Option<LlmConfig> {
        let api_key = self.llm_key_for_base_url(&settings.llm_base_url).await;
        if api_key.is_none() && self.llm_key_binding.read().await.is_some() {
            return None;
        }
        (settings.auto_analyze_images && !settings.llm_model.trim().is_empty()).then(|| LlmConfig {
            base_url: settings.llm_base_url.clone(),
            api_key: api_key.unwrap_or_default(),
            model: settings.llm_model.clone(),
            prompt_version: settings.llm_prompt_version.clone(),
        })
    }

    async fn refresh_sources(
        &self,
        sources: &[(String, Vec<Streamer>)],
        settings: &AppSettings,
        llm_config: Option<&LlmConfig>,
        progress_streamer: Option<&Streamer>,
        on_progress: &(dyn Fn(RefreshProgress) + Send + Sync),
    ) -> AppResult<RefreshReport> {
        let mut report = RefreshReport {
            refreshed_streamers: 0,
            failed_streamers: Vec::new(),
            new_schedules: 0,
            cancelled_schedules: 0,
            llm_calls: 0,
            llm_cache_hits: 0,
        };
        let mut analysis_cache: HashMap<String, CachedImageAnalysis> = HashMap::new();
        let mut event_state = RefreshEventState::default();
        let mut attempted_streamer_ids = HashSet::new();
        let mut analysis_outcomes = HashMap::<i64, AnalysisOutcomes>::new();
        let mut streamer_errors: HashMap<i64, String> = HashMap::new();
        for (index, (source_mid, targets)) in sources.iter().enumerate() {
            if index > 0 && index % 5 == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(350)).await;
            }
            if let Some(streamer) = progress_streamer {
                emit_progress(
                    streamer,
                    &format!("拉取动态 {}/{}", index + 1, sources.len()),
                    index,
                    sources.len(),
                    5 + (index * 80 / sources.len().max(1)) as u8,
                    false,
                    false,
                    on_progress,
                );
            }
            match self
                .bili_client()
                .fetch_dynamics_with_times(source_mid, 20)
                .await
            {
                Ok(posts) => {
                    let stats = self
                        .process_source_posts_with_progress(
                            source_mid,
                            targets,
                            &posts,
                            settings,
                            llm_config,
                            &mut analysis_cache,
                            &mut event_state,
                            progress_streamer,
                            on_progress,
                            index,
                            sources.len(),
                        )
                        .await?;
                    report.new_schedules += stats.new_schedules;
                    report.cancelled_schedules += stats.cancelled_schedules;
                    report.llm_calls += stats.llm_calls;
                    report.llm_cache_hits += stats.llm_cache_hits;
                    attempted_streamer_ids.extend(targets.iter().map(|target| target.id));
                    for (id, outcomes) in stats.analysis_outcomes {
                        analysis_outcomes.entry(id).or_default().extend(outcomes);
                    }
                }
                Err(error) => {
                    let message = error.to_string();
                    for target in targets {
                        attempted_streamer_ids.insert(target.id);
                        streamer_errors
                            .entry(target.id)
                            .or_insert_with(|| message.clone());
                    }
                    if let Some(streamer) = progress_streamer {
                        emit_progress(
                            streamer,
                            "拉取动态失败",
                            index,
                            sources.len(),
                            5 + ((index + 1) * 80 / sources.len().max(1)) as u8,
                            false,
                            true,
                            on_progress,
                        );
                    }
                    report
                        .failed_streamers
                        .push(format!("{source_mid}: {message}"));
                }
            }
        }
        let mut refreshed_streamer_ids = HashSet::new();
        let mut recorded_streamer_ids = HashSet::new();
        for (_, targets) in sources {
            for target in targets {
                if !attempted_streamer_ids.contains(&target.id)
                    || !recorded_streamer_ids.insert(target.id)
                {
                    continue;
                }
                // 同一主播可能有多个来源，全部处理完再判断之前的错误是否已恢复。
                let state_key = format!("analysis-errors:v1:{}", target.id);
                let previous = self.store.get_client_sync_state(&state_key).await?;
                let mut unresolved: std::collections::BTreeMap<String, String> = previous
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()?
                    .unwrap_or_default();
                let outcomes = analysis_outcomes.remove(&target.id);
                let analyzed = outcomes.is_some();
                if let Some(outcomes) = outcomes {
                    for (identity, outcome) in outcomes {
                        if let Some(message) = outcome {
                            unresolved.insert(identity, message);
                        } else {
                            unresolved.remove(&identity);
                        }
                    }
                    self.store
                        .set_client_sync_state(&state_key, &serde_json::to_string(&unresolved)?)
                        .await?;
                }
                let error = streamer_errors
                    .get(&target.id)
                    .or_else(|| unresolved.values().next())
                    .map(String::as_str);
                match error {
                    Some(error) => {
                        self.store
                            .record_refresh_result(target.id, Some(error))
                            .await?;
                        report
                            .failed_streamers
                            .push(format!("{}: {error}", target.name));
                    }
                    None if analyzed => {
                        self.store.record_refresh_result(target.id, None).await?;
                        refreshed_streamer_ids.insert(target.id);
                    }
                    None => {
                        // A successful fetch with no analysable content must not erase
                        // an error from an earlier analysis attempt. Keep it visible
                        // until this streamer's content is actually analysed again.
                        self.store
                            .record_refresh_result_preserving_error(target.id)
                            .await?;
                        refreshed_streamer_ids.insert(target.id);
                    }
                }
            }
        }
        report.cancelled_schedules += self.apply_pending_cancellations(&mut event_state).await?;
        match self.dedupe_group_schedules().await {
            Ok(removed) if removed > 0 => {
                tracing::info!(removed, "merged duplicate group schedules");
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "deduplicate group schedules failed"),
        }
        report.refreshed_streamers = refreshed_streamer_ids.len();
        if report.new_schedules > 0 || report.cancelled_schedules > 0 {
            self.store
                .append_event(
                    "schedule_changed",
                    &json!({
                        "action": "refresh",
                        "newSchedules": report.new_schedules,
                        "cancelledSchedules": report.cancelled_schedules
                    }),
                )
                .await?;
        }
        Ok(report)
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    async fn process_source_posts(
        &self,
        source_mid: &str,
        targets: &[Streamer],
        posts: &[DynamicPost],
        settings: &AppSettings,
        llm_config: Option<&LlmConfig>,
        analysis_cache: &mut HashMap<String, CachedImageAnalysis>,
    ) -> AppResult<ProcessStats> {
        let posts = fetched_posts(posts, Utc::now());
        let mut event_state = RefreshEventState::default();
        let mut stats = self
            .process_source_posts_with_progress(
                source_mid,
                targets,
                &posts,
                settings,
                llm_config,
                analysis_cache,
                &mut event_state,
                None,
                &|_| {},
                0,
                1,
            )
            .await?;
        stats.cancelled_schedules += self.apply_pending_cancellations(&mut event_state).await?;
        Ok(stats)
    }

    #[allow(clippy::too_many_arguments)]
    async fn process_source_posts_with_progress(
        &self,
        source_mid: &str,
        targets: &[Streamer],
        posts: &[FetchedDynamic],
        settings: &AppSettings,
        llm_config: Option<&LlmConfig>,
        analysis_cache: &mut HashMap<String, CachedImageAnalysis>,
        event_state: &mut RefreshEventState,
        progress_streamer: Option<&Streamer>,
        on_progress: &(dyn Fn(RefreshProgress) + Send + Sync),
        source_index: usize,
        source_count: usize,
    ) -> AppResult<ProcessStats> {
        let now = Utc::now();
        let ordered_posts = ordered_posts_oldest_first(posts);
        let posts = ordered_posts.as_slice();
        let mut stats = ProcessStats::default();
        let analyze_images = llm_config.is_some() && settings.auto_analyze_images;
        let target_keys = processing_target_keys(source_mid, targets, llm_config, analyze_images)?;
        let total_steps = posts.len()
            + if analyze_images {
                posts
                    .iter()
                    .filter(|item| item.post.reserve.is_none())
                    .map(|item| item.post.images.len())
                    .sum::<usize>()
            } else {
                0
            };
        let mut completed_steps = 0;
        let source_base = 10 + (source_index * 80 / source_count.max(1)) as u8;
        let source_span = (80 / source_count.max(1)).saturating_sub(5).max(1) as u8;
        let report_step =
            |stage: &str, completed_steps: usize, total_steps: usize, failed: bool| {
                let Some(streamer) = progress_streamer else {
                    return;
                };
                let fraction = completed_steps
                    .checked_mul(60)
                    .and_then(|value| value.checked_div(total_steps))
                    .unwrap_or(60) as u8;
                emit_progress(
                    streamer,
                    stage,
                    completed_steps,
                    total_steps,
                    (source_base as usize + source_span as usize * fraction as usize / 60) as u8,
                    false,
                    failed,
                    on_progress,
                );
            };
        for &item in posts {
            let post = &item.post;
            let mut state: DynamicProcessing = self
                .store
                .dynamic_post_state(&post.id)
                .await?
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok())
                .unwrap_or_default();
            let card_changed = state.observe(item)?;
            let pending = target_keys
                .iter()
                .filter(|(id, key)| state.completed.get(id) != Some(*key))
                .map(|(&id, _)| id)
                .collect::<HashSet<_>>();
            if pending.is_empty() {
                if card_changed {
                    state.save(&self.store, item).await?;
                }
                completed_steps += 1;
                if analyze_images && post.reserve.is_none() {
                    completed_steps += post.images.len();
                }
                report_step("跳过已处理动态", completed_steps, total_steps, false);
                continue;
            }
            let mut analysis_failed = false;
            let previous_cancellations = event_state.cancellations.len();
            report_step(
                &format!("识别动态日程（{} 条）", posts.len()),
                completed_steps,
                total_steps,
                false,
            );
            let reserve_schedule = state
                .reservation
                .as_ref()
                .filter(|schedule| schedule.start_at >= item.fetched_at);
            let reserve_start = reserve_schedule.map(|schedule| schedule.start_at);
            if post.reserve.is_some() {
                stats.cancelled_schedules += self
                    .remove_stale_model_schedules_for_reserved_post(post, &pending, reserve_start)
                    .await?;
            }
            // 预约卡片只代表卡片上那一场。正文里另写了别的时间点时
            // （预约 06:00 比赛 + 正文“今晚20:00来杂谈”），文字模型仍要跑，
            // 否则这类“同一条动态里第二场直播”会整条被漏掉。
            // 卡片时间解析不出来（或本来就是视频预约）时卡片进不了日程，
            // 正文就是唯一来源，也必须跑。
            let reserved_text_needs_analysis = post.reserve.is_some()
                && match reserve_start {
                    Some(start) => post_text_has_extra_schedule_time(post, start),
                    None => true,
                };
            if let Some(schedule) = reserve_schedule {
                let context = reserve_context(post);
                if let Some(target) = choose_text_target(source_mid, targets, &context)
                    .filter(|target| pending.contains(&target.id))
                {
                    let fingerprint = source_fingerprint(post, &schedule.title, "reserve");
                    let identity = format!("reserve:{}", post.id);
                    let participants = [target.name.clone()];
                    // 预约卡的 `rid` 是预约 id，不是房间号；只有 jump_url 里能确认的
                    // 房间号才可信，否则回退到主播自己的直播间。
                    let reserve_room_url = post
                        .reserve
                        .as_ref()
                        .and_then(|reserve| reserve.live_room_id())
                        .filter(|room_id| {
                            !room_id.is_empty()
                                && room_id.chars().all(|character| character.is_ascii_digit())
                        })
                        .map(|room_id| format!("https://live.bilibili.com/{room_id}"));
                    if self
                        .upsert_candidate(
                            &target,
                            schedule,
                            "reserve",
                            post,
                            "editor",
                            &identity,
                            &fingerprint,
                            reserve_room_url.as_deref().or(target.live_url.as_deref()),
                            Some(target.mid.as_str()),
                            Some(target.name.as_str()),
                            &participants,
                        )
                        .await?
                    {
                        stats.new_schedules += 1;
                    }
                }
            } else if post
                .reserve
                .as_ref()
                .is_some_and(|reserve| !reserve.is_live())
            {
                stats.cancelled_schedules +=
                    self.remove_stale_non_live_reserve_schedule(post).await?;
            }

            self.apply_deterministic_reservation_time_change(source_mid, targets, post, &pending)
                .await?;

            let has_combined_images = post.reserve.is_none()
                && llm_config.is_some()
                && settings.auto_analyze_images
                && !post.images.is_empty();
            if let Some(config) =
                llm_config.filter(|_| post.reserve.is_none() || reserved_text_needs_analysis)
            {
                let text = post.text.trim();
                if !has_combined_images && !text.is_empty() {
                    let text_digest = text_digest(text);
                    let prompt_version = format!("{}-text-v9", config.prompt_version);
                    let cache_key =
                        analysis_cache_key(&post.id, &text_digest, &config.model, &prompt_version);
                    let cached_events = match self.store.get_text_analysis(&cache_key).await? {
                        Some(raw) => match events_from_raw(&raw, now) {
                            Ok(events) => {
                                stats.llm_cache_hits += 1;
                                Some(events)
                            }
                            Err(error) => {
                                tracing::warn!(%error, post_id = %post.id, "cached text analysis invalid");
                                None
                            }
                        },
                        None => None,
                    };
                    let events = match cached_events {
                        Some(events) => Some(events),
                        None => match self
                            .llm_analyzer()
                            .analyze_text(config, text, post.published_at, now)
                            .await
                        {
                            Ok(analysis) => {
                                stats.llm_calls += 1;
                                self.store
                                    .save_text_analysis(
                                        &cache_key,
                                        &post.id,
                                        &text_digest,
                                        &config.model,
                                        &prompt_version,
                                        &analysis.raw,
                                    )
                                    .await?;
                                Some(analysis.events)
                            }
                            Err(error) => {
                                analysis_failed = true;
                                tracing::warn!(%error, post_id = %post.id, "text analysis failed");
                                let message = format!("动态文字分析失败: {error}");
                                stats.record_analysis(
                                    &pending,
                                    format!("text:{}", post.id),
                                    Some(&message),
                                );
                                for &id in &pending {
                                    let _ = self.store.record_streamer_error(id, &message).await;
                                }
                                None
                            }
                        },
                    };
                    if events.is_some() {
                        stats.record_analysis(&pending, format!("text:{}", post.id), None);
                    }
                    for (event_index, event) in events.unwrap_or_default().iter().enumerate() {
                        let event = canonicalize_event_participants(event, targets);
                        // 取消仍走不带预约的公告，避免一句随口话把本条预约自己删掉。
                        if reserve_start.is_some() && event.action == LlmEventAction::Cancel {
                            continue;
                        }
                        if let Some(target) =
                            match_event_target_for_post(&event, targets, &post.author_mid)
                                .filter(|target| pending.contains(&target.id))
                        {
                            if event.action == LlmEventAction::Cancel {
                                event_state.cancellations.push(PendingCancellation {
                                    target,
                                    event: event.clone(),
                                    source_post_id: post.id.clone(),
                                    source_author_mid: post.author_mid.clone(),
                                    published_at: post.published_at,
                                });
                                continue;
                            }
                            let fingerprint = format!(
                                "{}:{}:{}:{}",
                                source_fingerprint(post, &event.title, "text"),
                                event_index,
                                event.performer,
                                event.participant_names().join("|")
                            );
                            let identity = format!("text:{}:{text_digest}:{event_index}", post.id);
                            let (inserted, cancelled) = self
                                .apply_llm_event(
                                    &target,
                                    targets,
                                    &event,
                                    "text",
                                    post,
                                    reserve_start,
                                    "editor",
                                    &identity,
                                    &fingerprint,
                                )
                                .await?;
                            if inserted {
                                stats.new_schedules += 1;
                            }
                            if cancelled {
                                stats.cancelled_schedules += 1;
                            }
                        }
                    }
                }
            }

            if let Some(config) = llm_config.filter(|_| post.reserve.is_none()) {
                if settings.auto_analyze_images && !post.images.is_empty() {
                    let context_digest = text_digest(post.text.trim());
                    let image_prompt_version = format!(
                        "{}-image-context-v5-{}",
                        config.prompt_version,
                        &context_digest[..12]
                    );
                    for (image_index, image_url) in post.images.iter().enumerate() {
                        let image_cache_key = format!(
                            "{}:{}:{image_url}:{image_prompt_version}",
                            post.id,
                            post.published_at.timestamp()
                        );
                        report_step(
                            &format!("识别图片日程（{}/{}）", image_index + 1, post.images.len()),
                            completed_steps,
                            total_steps,
                            false,
                        );
                        let analysis = if let Some(cached) =
                            analysis_cache.get(&image_cache_key).cloned()
                        {
                            stats.llm_cache_hits += 1;
                            Some(cached)
                        } else if let Some(cache_key) = self
                            .store
                            .get_image_analysis_cache_key(
                                &post.id,
                                image_url,
                                &config.model,
                                &image_prompt_version,
                            )
                            .await?
                        {
                            match self.store.get_image_analysis(&cache_key).await? {
                                Some(raw) => match events_from_raw(&raw, now) {
                                    Ok(events) => {
                                        stats.llm_cache_hits += 1;
                                        let _ = raw;
                                        Some(CachedImageAnalysis {
                                            events,
                                            source_digest: cache_key_digest(&cache_key),
                                        })
                                    }
                                    Err(error) => {
                                        tracing::warn!(%error, post_id = %post.id, "cached llm result invalid");
                                        None
                                    }
                                },
                                None => None,
                            }
                        } else {
                            None
                        };
                        let analysis = match analysis {
                            Some(value) => value,
                            None => {
                                match self
                                    .llm_analyzer()
                                    .analyze_image_url(
                                        config,
                                        image_url,
                                        &post.text,
                                        post.published_at,
                                        now,
                                    )
                                    .await
                                {
                                    Ok(Some(result)) => {
                                        stats.llm_calls += 1;
                                        let cache_key = analysis_cache_key(
                                            &post.id,
                                            &result.source_digest,
                                            &config.model,
                                            &image_prompt_version,
                                        );
                                        self.store
                                            .save_image_analysis(
                                                &cache_key,
                                                &post.id,
                                                image_url,
                                                &config.model,
                                                &image_prompt_version,
                                                &result.raw,
                                            )
                                            .await?;
                                        self.store
                                            .save_image_analysis_cache_key(
                                                &post.id,
                                                image_url,
                                                &config.model,
                                                &image_prompt_version,
                                                &cache_key,
                                            )
                                            .await?;
                                        CachedImageAnalysis {
                                            events: result.events,
                                            source_digest: result.source_digest,
                                        }
                                    }
                                    Ok(None) => {
                                        // 动图等不支持的图片按“跳过”处理：不报错、不落缓存，
                                        // 并清掉这张图历史上残留的失败记录，避免主播卡片长期飘红。
                                        tracing::debug!(
                                            post_id = %post.id,
                                            %image_url,
                                            "skip unsupported image"
                                        );
                                        stats.record_analysis(
                                            &pending,
                                            format!("image:{}:{image_url}", post.id),
                                            None,
                                        );
                                        completed_steps += 1;
                                        continue;
                                    }
                                    Err(error) => {
                                        analysis_failed = true;
                                        tracing::warn!(%error, post_id = %post.id, "image analysis failed");
                                        let message = format!("图片日程分析失败: {error}");
                                        stats.record_analysis(
                                            &pending,
                                            format!("image:{}:{image_url}", post.id),
                                            Some(&message),
                                        );
                                        for &id in &pending {
                                            let _ = self
                                                .store
                                                .record_streamer_error(id, &message)
                                                .await;
                                        }
                                        completed_steps += 1;
                                        continue;
                                    }
                                }
                            }
                        };
                        stats.record_analysis(
                            &pending,
                            format!("image:{}:{image_url}", post.id),
                            None,
                        );
                        let digest = analysis.source_digest.clone();
                        let events = analysis.events.clone();
                        analysis_cache.insert(image_cache_key, analysis);
                        for (event_index, event) in events.iter().enumerate() {
                            let event = canonicalize_event_participants(event, targets);
                            if let Some(target) =
                                match_event_target_for_post(&event, targets, &post.author_mid)
                                    .filter(|target| pending.contains(&target.id))
                            {
                                if event.action == LlmEventAction::Cancel {
                                    event_state.cancellations.push(PendingCancellation {
                                        target,
                                        event: event.clone(),
                                        source_post_id: post.id.clone(),
                                        source_author_mid: post.author_mid.clone(),
                                        published_at: post.published_at,
                                    });
                                    continue;
                                }
                                let fingerprint = format!(
                                    "{}:{}:{}:{}",
                                    source_fingerprint(post, &event.title, "image"),
                                    event_index,
                                    event.performer,
                                    event.participant_names().join("|")
                                );
                                let identity = format!("image:{}:{digest}:{event_index}", post.id);
                                let (inserted, cancelled) = self
                                    .apply_llm_event(
                                        &target,
                                        targets,
                                        &event,
                                        "image",
                                        post,
                                        reserve_start,
                                        image_url,
                                        &identity,
                                        &fingerprint,
                                    )
                                    .await?;
                                if inserted {
                                    stats.new_schedules += 1;
                                }
                                if cancelled {
                                    stats.cancelled_schedules += 1;
                                }
                            }
                        }
                        completed_steps += 1;
                    }
                }
            }
            if !analysis_failed {
                for id in pending {
                    state.completed.insert(id, target_keys[&id].clone());
                }
            }
            if event_state.cancellations.len() > previous_cancellations && !analysis_failed {
                // 取消公告要等其它来源的日程全部入库之后才生效。
                event_state.pending_posts.push((item.clone(), state));
            } else {
                state.save(&self.store, item).await?;
            }
            completed_steps += 1;
            report_step("写入日程结果", completed_steps, total_steps, false);
        }
        Ok(stats)
    }

    async fn dedupe_group_schedules(&self) -> AppResult<usize> {
        let mut schedules = self.store.list_all_schedules().await?;
        schedules.sort_by_key(|schedule| (!schedule.manual_locked, schedule.id));
        let mut removed_ids = HashSet::new();
        let mut removed = 0;
        for index in 0..schedules.len() {
            if removed_ids.contains(&schedules[index].id) || schedules[index].participants.len() < 2
            {
                continue;
            }
            let mut base = schedules[index].clone();
            for duplicate in schedules.iter().skip(index + 1) {
                if removed_ids.contains(&duplicate.id)
                    || duplicate.participants.len() < 2
                    || (base.manual_locked && duplicate.manual_locked)
                    || !group_schedules_equivalent(&base, duplicate)
                {
                    continue;
                }
                let duplicate_input = schedule_to_new_input(duplicate);
                let merged =
                    (!base.manual_locked).then(|| merge_group_schedule(&base, &duplicate_input));
                if self
                    .store
                    .merge_and_delete_schedule_duplicate(
                        base.id,
                        base.revision,
                        duplicate.id,
                        duplicate.revision,
                        &duplicate_input,
                        merged.as_ref(),
                    )
                    .await?
                {
                    removed_ids.insert(duplicate.id);
                    removed += 1;
                    base = self.store.get_schedule(base.id).await?;
                }
            }
        }
        Ok(removed)
    }

    async fn apply_pending_cancellations(
        &self,
        event_state: &mut RefreshEventState,
    ) -> AppResult<usize> {
        let mut cancelled = 0;
        for pending in std::mem::take(&mut event_state.cancellations) {
            cancelled += self
                .cancel_schedule_from_event(
                    &pending.target,
                    &pending.event,
                    &pending.source_post_id,
                    &pending.source_author_mid,
                    pending.published_at,
                )
                .await?;
        }
        for (item, state) in std::mem::take(&mut event_state.pending_posts) {
            state.save(&self.store, &item).await?;
        }
        Ok(cancelled)
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply_llm_event(
        &self,
        target: &Streamer,
        targets: &[Streamer],
        event: &LlmEvent,
        source_kind: &str,
        post: &DynamicPost,
        reserve_start: Option<DateTime<Utc>>,
        image_url: &str,
        source_identity: &str,
        source_fingerprint: &str,
    ) -> AppResult<(bool, bool)> {
        if event.action == LlmEventAction::Cancel {
            let cancelled = self
                .cancel_schedule_from_event(
                    target,
                    event,
                    &post.id,
                    &post.author_mid,
                    post.published_at,
                )
                .await?
                > 0;
            return Ok((false, cancelled));
        }
        let start_at = event
            .start_at
            .ok_or_else(|| AppError::validation("日程事件缺少开始时间"))?;
        // 入库和去重共用同一个预约时间。正文可以补充其它场次，不能覆盖预约那一场。
        if reserve_start.is_some_and(|start| {
            same_schedule_slot(start_at, start, RESERVE_DUPLICATE_TOLERANCE_MINUTES)
        }) {
            return Ok((false, false));
        }
        let schedule = ParsedSchedule {
            title: clean_schedule_title_value(event.title.clone(), target),
            start_at,
            end_at: event.end_at,
            confidence: event.confidence,
        };
        let participants = event.participant_names();
        let resolved_room = self
            .resolve_event_room(event, target, targets, &post.author_mid)
            .await;
        let inserted = self
            .upsert_candidate(
                target,
                &schedule,
                source_kind,
                post,
                image_url,
                source_identity,
                source_fingerprint,
                resolved_room.url.as_deref(),
                resolved_room.owner_mid.as_deref(),
                resolved_room.owner_name.as_deref(),
                &participants,
            )
            .await?;
        Ok((inserted, false))
    }

    async fn resolve_event_room(
        &self,
        event: &LlmEvent,
        target: &Streamer,
        targets: &[Streamer],
        source_mid: &str,
    ) -> ResolvedRoom {
        let participants = event.participant_names();
        let owner_hint = event
            .room_owner
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let owner_mid_hint = event
            .room_owner_mid
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());

        if let Some(owner_mid) = owner_mid_hint {
            if let Some(owner) = targets.iter().find(|candidate| candidate.mid == owner_mid) {
                if let Some(room_url) = event
                    .room_url
                    .as_deref()
                    .filter(|value| valid_live_room_url(value))
                {
                    return ResolvedRoom::from_target(room_url.to_owned(), owner.clone());
                }
                return ResolvedRoom::from_target(
                    owner.live_url.clone().unwrap_or_default(),
                    owner.clone(),
                );
            }
            if event.room_url.is_none() {
                if let Ok(Some(room_id)) = self.bili_client().resolve_room_id(owner_mid).await {
                    let url = format!("https://live.bilibili.com/{room_id}");
                    if let Ok(Some(owner)) = self.bili_client().fetch_room_owner(&room_id).await {
                        return ResolvedRoom {
                            url: Some(url),
                            owner_mid: Some(owner.mid),
                            owner_name: Some(owner.name),
                        };
                    }
                    return ResolvedRoom {
                        url: Some(url),
                        owner_mid: Some(owner_mid.to_owned()),
                        owner_name: owner_hint.map(ToOwned::to_owned),
                    };
                }
            }
        }

        if let Some(room_url) = event
            .room_url
            .as_deref()
            .filter(|value| valid_live_room_url(value))
        {
            if let Some(room_id) = live_room_id(room_url) {
                if let Some(owner) = target_for_room_id(targets, &room_id) {
                    return ResolvedRoom::from_target(room_url.to_owned(), owner.clone());
                }
                if owner_hint.is_none() {
                    if let Ok(Some(owner)) = self.bili_client().fetch_room_owner(&room_id).await {
                        return ResolvedRoom {
                            url: Some(room_url.to_owned()),
                            owner_mid: Some(owner.mid),
                            owner_name: Some(owner.name),
                        };
                    }
                }
            }
            if let Some(hint) = owner_hint {
                let owner =
                    single_matching_target(&[normalize_alias(hint)], event.confidence, targets);
                return ResolvedRoom {
                    url: Some(room_url.to_owned()),
                    owner_mid: owner.as_ref().map(|value| value.mid.clone()),
                    owner_name: Some(owner.map_or_else(|| hint.to_owned(), |value| value.name)),
                };
            }
            return ResolvedRoom {
                url: Some(room_url.to_owned()),
                owner_mid: None,
                owner_name: None,
            };
        }

        if let Some(hint) = owner_hint {
            if let Some(owner) =
                single_matching_target(&[normalize_alias(hint)], event.confidence, targets)
            {
                return ResolvedRoom::from_target(
                    owner.live_url.clone().unwrap_or_default(),
                    owner,
                );
            }
        }

        if let Some(source_target) = targets.iter().find(|candidate| candidate.mid == source_mid) {
            if participants.iter().any(|participant| {
                normalize_alias(participant) == normalize_alias(&source_target.name)
            }) {
                return ResolvedRoom::from_target(
                    source_target.live_url.clone().unwrap_or_default(),
                    source_target.clone(),
                );
            }
        }

        if !event.is_group() {
            return ResolvedRoom::from_target(
                target.live_url.clone().unwrap_or_default(),
                target.clone(),
            );
        }
        ResolvedRoom {
            url: None,
            owner_mid: None,
            owner_name: owner_hint.map(ToOwned::to_owned),
        }
    }

    /// 预约卡片出现后，清掉同一条动态此前由文字/图片得出的「同一场」重复日程。
    ///
    /// 只清理与预约时间一致的那些：正文里另写的第二场（例如预约 06:00 比赛、
    /// 正文另有“今晚20:00来杂谈”）不是重复项，必须留着。
    async fn remove_stale_model_schedules_for_reserved_post(
        &self,
        post: &DynamicPost,
        pending: &HashSet<i64>,
        reserve_start: Option<DateTime<Utc>>,
    ) -> AppResult<usize> {
        let Some(reserve_start) = reserve_start else {
            // 预约时间解析不出来时不做清理：这时正文可能是唯一来源。
            return Ok(0);
        };
        let mut removed = 0;
        for schedule in self.store.list_all_schedules().await? {
            if schedule.manual_locked
                || !pending.contains(&schedule.streamer_id)
                || schedule.source_post_id.as_deref() != Some(post.id.as_str())
                || !matches!(schedule.source_kind.as_str(), "text" | "image")
                || !same_schedule_slot(
                    schedule.start_at,
                    reserve_start,
                    RESERVE_DUPLICATE_TOLERANCE_MINUTES,
                )
            {
                continue;
            }
            self.store.delete_schedule(schedule.id).await?;
            removed += 1;
        }
        Ok(removed)
    }

    async fn remove_stale_non_live_reserve_schedule(&self, post: &DynamicPost) -> AppResult<usize> {
        let source_identity = format!("reserve:{}", post.id);
        let mut removed = 0;
        for schedule in self.store.list_all_schedules().await? {
            if schedule.manual_locked
                || schedule.source_kind != "reserve"
                || schedule.source_post_id.as_deref() != Some(post.id.as_str())
                || schedule.source_identity.as_deref() != Some(source_identity.as_str())
            {
                continue;
            }
            self.store.delete_schedule(schedule.id).await?;
            removed += 1;
        }
        Ok(removed)
    }

    async fn find_reservation_time_change_candidate(
        &self,
        target: &Streamer,
        start_at: DateTime<Utc>,
        post: &DynamicPost,
    ) -> AppResult<Option<Schedule>> {
        if !text_looks_like_schedule_time_change(&post.text) {
            return Ok(None);
        }
        let candidates: Vec<Schedule> = self
            .store
            .list_all_schedules()
            .await?
            .into_iter()
            .filter(|schedule| {
                schedule.streamer_id == target.id
                    && schedule.source_kind == "reserve"
                    && !schedule.cancelled
                    && !schedule.manual_locked
                    && schedule.source_author_mid.as_deref() == Some(post.author_mid.as_str())
                    && schedule
                        .source_published_at
                        .is_none_or(|published_at| published_at <= post.published_at)
                    && {
                        let minutes = (schedule.start_at - start_at).num_minutes().abs();
                        minutes > 0 && minutes <= 240
                    }
            })
            .collect();
        Ok((candidates.len() == 1).then(|| candidates[0].clone()))
    }

    async fn apply_deterministic_reservation_time_change(
        &self,
        source_mid: &str,
        targets: &[Streamer],
        post: &DynamicPost,
        pending: &HashSet<i64>,
    ) -> AppResult<()> {
        if post.reserve.is_some() || !text_looks_like_schedule_time_change(&post.text) {
            return Ok(());
        }
        let Some(target) = choose_text_target(source_mid, targets, &post.text)
            .filter(|target| pending.contains(&target.id))
        else {
            return Ok(());
        };
        // Relative dates such as “tomorrow” refer to the post publication date, not
        // the later refresh time. Matching still requires a unique existing reservation.
        let Some(schedule) =
            parse_text_schedule(&post.text, post.published_at, post.published_at, "直播")
        else {
            return Ok(());
        };
        let Some(existing) = self
            .find_reservation_time_change_candidate(&target, schedule.start_at, post)
            .await?
        else {
            return Ok(());
        };
        let fingerprint = source_fingerprint(post, &schedule.title, "text");
        let digest = text_digest(post.text.trim());
        let identity = format!("text:{}:{digest}:0", post.id);
        let participants = [target.name.clone()];
        self.upsert_candidate(
            &target,
            &schedule,
            "text",
            post,
            "editor",
            &identity,
            &fingerprint,
            target.live_url.as_deref().or(existing.room_url.as_deref()),
            Some(post.author_mid.as_str()),
            Some(post.author_name.as_str()),
            &participants,
        )
        .await?;
        Ok(())
    }

    async fn cancel_schedule_from_event(
        &self,
        target: &Streamer,
        event: &LlmEvent,
        source_post_id: &str,
        source_author_mid: &str,
        published_at: DateTime<Utc>,
    ) -> AppResult<usize> {
        let mut candidates = if let Some(start_at) = event.start_at {
            self.store
                .list_schedules_near(target.id, start_at, 10)
                .await?
        } else {
            self.cancellation_window_candidates(target.id, published_at)
                .await?
        };
        candidates.retain(|schedule| {
            cancellation_candidate_is_eligible(schedule, source_post_id, published_at)
        });
        let mut selected = select_cancellation_candidates(&candidates, &event.title)
            .into_iter()
            .map(|schedule| schedule.id)
            .collect::<Vec<_>>();
        if selected.is_empty() && event.start_at.is_some() {
            let mut fallback = self
                .cancellation_window_candidates(target.id, published_at)
                .await?;
            fallback.retain(|schedule| {
                cancellation_candidate_is_eligible(schedule, source_post_id, published_at)
            });
            selected = select_cancellation_candidates(&fallback, &event.title)
                .into_iter()
                .map(|schedule| schedule.id)
                .collect();
            if selected.is_empty() {
                selected =
                    select_provenance_cancellation_candidates(&fallback, event, source_author_mid)
                        .into_iter()
                        .map(|schedule| schedule.id)
                        .collect();
            }
        }
        for schedule_id in &selected {
            self.store.delete_schedule(*schedule_id).await?;
        }
        Ok(selected.len())
    }

    async fn cancellation_window_candidates(
        &self,
        streamer_id: i64,
        published_at: DateTime<Utc>,
    ) -> AppResult<Vec<Schedule>> {
        let from = published_at - Duration::hours(12);
        let to = published_at + Duration::days(14);
        Ok(self
            .store
            .list_all_schedules()
            .await?
            .into_iter()
            .filter(|schedule| {
                schedule.streamer_id == streamer_id
                    && !schedule.cancelled
                    && schedule.start_at >= from
                    && schedule.start_at <= to
            })
            .collect())
    }

    async fn resolve_auto_schedule_title(
        &self,
        streamer_id: i64,
        title: &str,
        start_at: DateTime<Utc>,
    ) -> AppResult<String> {
        if !schedule_title_is_placeholder(title) {
            return Ok(title.trim().to_owned());
        }
        Ok(self
            .previous_matching_schedule_title(streamer_id, start_at)
            .await?
            .unwrap_or_else(|| "直播".to_owned()))
    }

    async fn previous_matching_schedule_title(
        &self,
        streamer_id: i64,
        start_at: DateTime<Utc>,
    ) -> AppResult<Option<String>> {
        let earliest = start_at - Duration::days(TITLE_REUSE_LOOKBACK_DAYS);
        let schedule_title = self
            .store
            .list_all_schedules()
            .await?
            .into_iter()
            .filter(|candidate| candidate.streamer_id == streamer_id)
            .filter(|candidate| candidate.start_at >= earliest && candidate.start_at <= start_at)
            .filter(|candidate| same_recurring_slot(candidate.start_at, start_at))
            .filter(|candidate| !schedule_title_is_placeholder(&candidate.title))
            .max_by_key(|candidate| candidate.start_at)
            .map(|candidate| candidate.title.trim().to_owned());
        if schedule_title.is_some() {
            return Ok(schedule_title);
        }

        Ok(self
            .store
            .list_live_sessions(Some(streamer_id), 200)
            .await?
            .into_iter()
            .filter(|session| session.started_at >= earliest && session.started_at <= start_at)
            .filter(|session| same_recurring_slot(session.started_at, start_at))
            .filter(|session| !schedule_title_is_placeholder(&session.title))
            .max_by_key(|session| session.started_at)
            .map(|session| session.title.trim().to_owned()))
    }

    #[allow(clippy::too_many_arguments)]
    async fn upsert_candidate(
        &self,
        target: &Streamer,
        schedule: &ParsedSchedule,
        source_kind: &str,
        post: &DynamicPost,
        image_url: &str,
        source_identity: &str,
        source_fingerprint: &str,
        room_url: Option<&str>,
        room_owner_mid: Option<&str>,
        room_owner_name: Option<&str>,
        participants: &[String],
    ) -> AppResult<bool> {
        let mut schedule = schedule.clone();
        schedule.title = self
            .resolve_auto_schedule_title(target.id, &schedule.title, schedule.start_at)
            .await?;
        let schedule = &schedule;
        if self
            .store
            .is_source_suppressed(target.id, &post.id, source_fingerprint)
            .await?
        {
            return Ok(false);
        }
        let input = NewSchedule {
            streamer_id: target.id,
            participants: participants.to_vec(),
            title: schedule.title.clone(),
            start_at: schedule.start_at,
            end_at: schedule.end_at,
            room_url: room_url
                .map(ToOwned::to_owned)
                .or_else(|| target.live_url.clone()),
            room_owner_mid: room_owner_mid.map(ToOwned::to_owned),
            room_owner_name: room_owner_name.map(ToOwned::to_owned),
            source_kind: source_kind.to_owned(),
            source_post_id: Some(post.id.clone()),
            source_image_url: (source_kind == "image").then(|| image_url.to_owned()),
            source_author_mid: Some(post.author_mid.clone()),
            source_fingerprint: Some(source_fingerprint.to_owned()),
            source_identity: Some(source_identity.to_owned()),
            source_published_at: Some(post.published_at),
            confidence: schedule.confidence,
        };
        if participants.len() > 1 || source_kind == "reserve" {
            let candidates = self
                .store
                .list_schedules_near_all(schedule.start_at, 10)
                .await?;
            let mut duplicates = group_duplicates(
                &candidates,
                schedule,
                participants,
                room_owner_mid,
                room_url,
                source_kind,
            );
            if !duplicates.is_empty() {
                duplicates.sort_by_key(|schedule| (!schedule.manual_locked, schedule.id));
                let existing = duplicates.remove(0);
                let mut base = existing.clone();
                for duplicate in duplicates {
                    let duplicate_input = schedule_to_new_input(duplicate);
                    let merged = (!base.manual_locked)
                        .then(|| merge_group_schedule(&base, &duplicate_input));
                    if self
                        .store
                        .merge_and_delete_schedule_duplicate(
                            base.id,
                            base.revision,
                            duplicate.id,
                            duplicate.revision,
                            &duplicate_input,
                            merged.as_ref(),
                        )
                        .await?
                    {
                        base = self.store.get_schedule(base.id).await?;
                    }
                }
                self.store.attach_schedule_source(base.id, &input).await?;
                if !base.manual_locked {
                    let merged = merge_group_schedule(&base, &input);
                    self.store.merge_schedule_auto(base.id, &merged).await?;
                }
                return Ok(false);
            }
        }
        if source_kind == "text" && post.reserve.is_none() {
            if let Some(existing) = self
                .find_reservation_time_change_candidate(target, schedule.start_at, post)
                .await?
            {
                self.store
                    .attach_schedule_source(existing.id, &input)
                    .await?;
                let mut merged = merge_input_for_existing(&existing, &input);
                merged.source_published_at = Some(post.published_at);
                merged.confidence = existing.confidence.max(input.confidence);
                self.store.merge_schedule_auto(existing.id, &merged).await?;
                return Ok(false);
            }
        }
        if let Some(existing) = self
            .store
            .find_schedule_near(target.id, schedule.start_at, 10)
            .await?
        {
            if existing.source_identity.as_deref() != Some(source_identity) {
                let incompatible_reservation = (existing.source_kind == "reserve"
                    || input.source_kind == "reserve")
                    && !cancellation_titles_match(&existing.title, &input.title);
                if !incompatible_reservation {
                    self.store
                        .attach_schedule_source(existing.id, &input)
                        .await?;
                    if existing.weekly_rule_id.is_some()
                        && normalize_alias(&existing.title) != normalize_alias(&schedule.title)
                    {
                        self.store.mark_schedule_source_changed(existing.id).await?;
                    }
                    let incoming_wins = match existing.source_published_at {
                        Some(existing_published_at) => post.published_at >= existing_published_at,
                        None => schedule.confidence >= existing.confidence,
                    };
                    if !existing.manual_locked && incoming_wins {
                        let merged = merge_input_for_existing(&existing, &input);
                        self.store.merge_schedule_auto(existing.id, &merged).await?;
                        return Ok(false);
                    }
                    return Ok(false);
                }
            }
        }
        let (_, inserted) = self.store.upsert_schedule(&input).await?;
        Ok(inserted)
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_progress(
    streamer: &Streamer,
    stage: &str,
    completed: usize,
    total: usize,
    percent: u8,
    done: bool,
    failed: bool,
    on_progress: &(dyn Fn(RefreshProgress) + Send + Sync),
) {
    on_progress(RefreshProgress {
        streamer_id: streamer.id,
        streamer_name: streamer.name.clone(),
        stage: stage.to_owned(),
        completed,
        total,
        percent: percent.min(100),
        done,
        failed,
    });
}

#[derive(Debug, Clone)]
struct CachedImageAnalysis {
    events: Vec<LlmEvent>,
    source_digest: String,
}

#[derive(Debug, Clone)]
struct PendingCancellation {
    target: Streamer,
    event: LlmEvent,
    source_post_id: String,
    source_author_mid: String,
    published_at: DateTime<Utc>,
}

#[derive(Debug, Default)]
struct RefreshEventState {
    cancellations: Vec<PendingCancellation>,
    pending_posts: Vec<(FetchedDynamic, DynamicProcessing)>,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct DynamicProcessing {
    content_key: String,
    card_key: Option<String>,
    reservation: Option<ParsedSchedule>,
    // 单人刷新和全量刷新共享官号动态，只给实际覆盖到的主播记成功。
    completed: HashMap<i64, String>,
}

impl DynamicProcessing {
    fn observe(&mut self, item: &FetchedDynamic) -> AppResult<bool> {
        let post = &item.post;
        let card = post.reserve.as_ref();
        let card_key = card
            .map(|r| serde_json::to_string(&(r.stype, &r.title, &r.description)))
            .transpose()?
            .map(|value| text_digest(&value));
        let card_changed = self.card_key != card_key;
        if card_changed {
            // 同一份“明天”不能在下次刷新时再往后推一天。文案变化时只比较实际场次。
            self.reservation =
                card.and_then(|r| parse_reserve_schedule(r, post.published_at, item.fetched_at));
            self.card_key = card_key;
        }
        let key = text_digest(&serde_json::to_string(&(
            &post.author_mid,
            post.published_at,
            post.text.trim(),
            &post.images,
            card.map(|r| (r.stype, &r.title, r.live_room_id())),
            &self.reservation,
        ))?);
        if self.content_key != key {
            self.content_key = key;
            self.completed.clear();
        }
        Ok(card_changed)
    }

    async fn save(&self, store: &SqliteStore, item: &FetchedDynamic) -> AppResult<()> {
        let state = serde_json::to_string(self)?;
        store
            .save_dynamic_post_with_state(&item.post, item.fetched_at, Some(&state))
            .await
    }
}

fn processing_target_keys(
    source_mid: &str,
    targets: &[Streamer],
    llm_config: Option<&LlmConfig>,
    analyze_images: bool,
) -> AppResult<HashMap<i64, String>> {
    let model = llm_config.map(|config| (&config.model, &config.prompt_version));
    targets
        .iter()
        .map(|target| {
            let key = serde_json::to_string(&(
                source_mid,
                &target.mid,
                &target.name,
                &target.aliases,
                &target.live_url,
                model,
                analyze_images,
            ))?;
            Ok((target.id, text_digest(&key)))
        })
        .collect()
}

type AnalysisOutcomes = HashMap<String, Option<String>>;

#[derive(Debug, Default)]
struct ProcessStats {
    new_schedules: usize,
    cancelled_schedules: usize,
    llm_calls: usize,
    llm_cache_hits: usize,
    analysis_outcomes: HashMap<i64, AnalysisOutcomes>,
}

impl ProcessStats {
    fn record_analysis(&mut self, targets: &HashSet<i64>, identity: String, error: Option<&str>) {
        for &id in targets {
            self.analysis_outcomes
                .entry(id)
                .or_default()
                .insert(identity.clone(), error.map(str::to_owned));
        }
    }
}

fn is_asoul_member(mid: &str) -> bool {
    A_SOUL_MEMBER_MIDS.contains(&mid)
}

/// Group targets by source MID so a shared official account is fetched once per refresh.
fn sources_for_streamers(streamers: &[Streamer]) -> Vec<(String, Vec<Streamer>)> {
    let mut source_targets: HashMap<String, Vec<Streamer>> = HashMap::new();
    for streamer in streamers
        .iter()
        .filter(|streamer| streamer.schedule_enabled)
    {
        push_unique_target(&mut source_targets, &streamer.mid, streamer);
        for linked in &streamer.linked_accounts {
            push_unique_target(&mut source_targets, &linked.mid, streamer);
        }
        if is_asoul_member(&streamer.mid) {
            push_unique_target(&mut source_targets, A_SOUL_OFFICIAL_MID, streamer);
        }
    }
    let mut sources: Vec<(String, Vec<Streamer>)> = source_targets.into_iter().collect();
    sources.sort_by(|left, right| left.0.cmp(&right.0));
    sources
}

fn push_unique_target(
    map: &mut HashMap<String, Vec<Streamer>>,
    source_mid: &str,
    streamer: &Streamer,
) {
    let entry = map.entry(source_mid.to_owned()).or_default();
    if !entry.iter().any(|existing| existing.id == streamer.id) {
        entry.push(streamer.clone());
    }
}

fn choose_text_target(source_mid: &str, targets: &[Streamer], context: &str) -> Option<Streamer> {
    if let Some(primary) = targets.iter().find(|target| target.mid == source_mid) {
        return Some(primary.clone());
    }
    if targets.len() == 1 {
        return targets.first().cloned();
    }
    match_text_streamer(context, targets)
}

fn reserve_context(post: &DynamicPost) -> String {
    let mut context = post.text.clone();
    if let Some(reserve) = &post.reserve {
        context.push('\n');
        context.push_str(&reserve.title);
        context.push('\n');
        context.push_str(&reserve.description);
    }
    context
}

/// 两个开始时间是否指向同一场直播。日程合并与预约去重共用同一容差。
fn same_schedule_slot(left: DateTime<Utc>, right: DateTime<Utc>, tolerance_minutes: i64) -> bool {
    (left - right).num_minutes().abs() <= tolerance_minutes
}

/// 正文里是否还写了与预约时间不同的另一个日程时间点。
///
/// 只做“要不要继续识别”的开关，不负责产出日程：命中时放行文字模型，
/// 由模型给出结构化事件，再按预约时间去重。逐行解析是为了让
/// “明天6:00来看IG VS geng四强战”这种时间在句首、事件在句后的写法
/// 和“*今晚20:00来杂谈”这种带项目符号的行各算各的。
fn post_text_has_extra_schedule_time(post: &DynamicPost, reserve_start: DateTime<Utc>) -> bool {
    post.text.lines().any(|line| {
        parse_text_schedule(line, post.published_at, post.published_at, "直播").is_some_and(
            |schedule| {
                !same_schedule_slot(
                    schedule.start_at,
                    reserve_start,
                    RESERVE_DUPLICATE_TOLERANCE_MINUTES,
                )
            },
        )
    })
}

fn schedule_title_is_placeholder(title: &str) -> bool {
    let normalized: String = title
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|character| character.is_alphanumeric())
        .collect();
    normalized.is_empty()
        || matches!(
            normalized.as_str(),
            "直播"
                | "未提供"
                | "未提供主题"
                | "主题未提供"
                | "直播未提供主题"
                | "未提及"
                | "未说明"
                | "暂无主题"
                | "无主题"
                | "未知主题"
                | "待定"
                | "未命名"
                | "tbd"
                | "untitled"
                | "unknown"
        )
}

fn same_recurring_slot(left: DateTime<Utc>, right: DateTime<Utc>) -> bool {
    let china = FixedOffset::east_opt(8 * 3600).expect("china offset");
    let left = left.with_timezone(&china);
    let right = right.with_timezone(&china);
    if left.weekday() != right.weekday() {
        return false;
    }
    let left_minute = i64::from(left.hour()) * 60 + i64::from(left.minute());
    let right_minute = i64::from(right.hour()) * 60 + i64::from(right.minute());
    (left_minute - right_minute).abs() <= TITLE_REUSE_SLOT_TOLERANCE_MINUTES
}

fn clean_schedule_title_value(mut title: String, target: &Streamer) -> String {
    let mut names: Vec<&str> = target
        .aliases
        .iter()
        .map(String::as_str)
        .chain(std::iter::once(target.name.as_str()))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.chars().count()));
    for name in names {
        if let Some(rest) = title.trim_start().strip_prefix(name) {
            let cleaned = rest
                .trim_start_matches(|character: char| {
                    character.is_whitespace() || "：:，,、-—_/｜|".contains(character)
                })
                .trim();
            if !cleaned.is_empty() {
                title = cleaned.to_owned();
                break;
            }
        }
    }
    title.chars().take(200).collect()
}

fn normalize_search_value(value: &str) -> String {
    value
        .trim()
        .trim_start_matches('@')
        .to_lowercase()
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect()
}

fn search_matches_subscription(keyword: &str, streamer: &Streamer) -> bool {
    let query = normalize_search_value(keyword);
    if query.is_empty() {
        return false;
    }
    streamer.mid == query
        || normalize_search_value(&streamer.name) == query
        || streamer
            .aliases
            .iter()
            .any(|alias| normalize_search_value(alias) == query)
}

fn account_from_streamer(streamer: &Streamer) -> crate::models::AccountSearchResult {
    crate::models::AccountSearchResult {
        mid: streamer.mid.clone(),
        name: streamer.name.clone(),
        avatar_url: streamer.avatar_url.clone(),
        sign: String::new(),
        room_id: streamer.room_id.clone(),
        fans: 0,
        is_live: streamer.is_live,
    }
}

fn search_result_rank(
    account: &crate::models::AccountSearchResult,
    keyword: &str,
    subscriptions: &[Streamer],
) -> (u8, u8, u64) {
    let query = normalize_search_value(keyword);
    let name = normalize_search_value(&account.name);
    let subscribed = subscriptions
        .iter()
        .any(|streamer| streamer.mid == account.mid);
    let alias_exact = subscriptions
        .iter()
        .filter(|streamer| streamer.mid == account.mid)
        .flat_map(|streamer| streamer.aliases.iter())
        .any(|alias| normalize_search_value(alias) == query);
    let match_rank = if account.mid == query || name == query {
        4
    } else if alias_exact {
        3
    } else if name.starts_with(&query) {
        2
    } else if name.contains(&query) {
        1
    } else {
        0
    };
    (match_rank, u8::from(subscribed), account.fans)
}

fn dedupe_and_rank_search_results(
    results: &mut Vec<crate::models::AccountSearchResult>,
    keyword: &str,
    subscriptions: &[Streamer],
) {
    let mut seen = std::collections::HashSet::new();
    results.retain(|account| seen.insert(account.mid.clone()));
    results.sort_by(|left, right| {
        search_result_rank(right, keyword, subscriptions)
            .cmp(&search_result_rank(left, keyword, subscriptions))
            .then_with(|| right.fans.cmp(&left.fans))
            .then_with(|| left.name.cmp(&right.name))
    });
}

fn match_text_streamer(text: &str, targets: &[Streamer]) -> Option<Streamer> {
    let normalized_text = normalize_alias(text);
    let matches: Vec<&Streamer> = targets
        .iter()
        .filter(|target| {
            target
                .aliases
                .iter()
                .chain(std::iter::once(&target.name))
                .map(|alias| normalize_alias(alias))
                .filter(|alias| alias.chars().count() >= 2)
                .any(|alias| normalized_text.contains(&alias))
        })
        .collect();
    (matches.len() == 1).then(|| matches[0].clone())
}

fn canonicalize_event_participants(event: &LlmEvent, targets: &[Streamer]) -> LlmEvent {
    let mut canonical = event.clone();
    canonical.participants = event
        .participant_names()
        .into_iter()
        .map(|participant| {
            let normalized = normalize_alias(&participant);
            single_matching_target(&[normalized], event.confidence, targets)
                .map(|target| target.name)
                .unwrap_or(participant)
        })
        .fold(Vec::<String>::new(), |mut names, name| {
            let normalized = normalize_alias(&name);
            if !names
                .iter()
                .any(|existing| normalize_alias(existing) == normalized)
            {
                names.push(name);
            }
            names
        });
    canonical
}

fn match_event_target_for_post(
    event: &LlmEvent,
    targets: &[Streamer],
    author_mid: &str,
) -> Option<Streamer> {
    if let Some(target) = match_event_target(event, targets) {
        return Some(target);
    }
    if event.participant_names().len() > 1 || event.confidence < 0.6 {
        return None;
    }
    let author = targets.iter().find(|target| target.mid == author_mid)?;
    let event_names: Vec<String> = std::iter::once(&event.performer)
        .chain(event.aliases.iter())
        .map(|value| normalize_alias(value))
        .filter(|value| !value.is_empty())
        .collect();
    event_identity_matches_target(&event_names, author).then(|| author.clone())
}

fn event_identity_matches_target(event_names: &[String], target: &Streamer) -> bool {
    let target_names: Vec<String> = std::iter::once(&target.name)
        .chain(target.aliases.iter())
        .map(|value| normalize_alias(value))
        .filter(|value| !value.is_empty())
        .collect();
    event_names.iter().any(|event_name| {
        target_names.iter().any(|target_name| {
            event_name == target_name
                || (event_name.chars().count() >= 2
                    && target_name.chars().count() >= 2
                    && (event_name.contains(target_name) || target_name.contains(event_name)))
        })
    })
}

fn text_looks_like_schedule_time_change(text: &str) -> bool {
    [
        "就来", "改到", "改成", "提前", "推迟", "延后", "顺延", "调整",
    ]
    .iter()
    .any(|cue| text.contains(cue))
}

fn match_event_target(event: &LlmEvent, targets: &[Streamer]) -> Option<Streamer> {
    let participants = event.participant_names();
    if participants.len() <= 1 {
        let event_names: Vec<String> = std::iter::once(&event.performer)
            .chain(event.aliases.iter())
            .map(|value| normalize_alias(value))
            .filter(|value| !value.is_empty())
            .collect();
        return single_matching_target(&event_names, event.confidence, targets);
    }

    let mut matched = Vec::<Streamer>::new();
    for participant in participants {
        let normalized = normalize_alias(&participant);
        let Some(target) = single_matching_target(&[normalized], event.confidence, targets) else {
            continue;
        };
        if !matched.iter().any(|existing| existing.id == target.id) {
            matched.push(target);
        }
    }
    matched.sort_by_key(|target| target.id);
    matched.into_iter().next()
}

fn single_matching_target(
    event_names: &[String],
    confidence: f64,
    targets: &[Streamer],
) -> Option<Streamer> {
    let mut scores = Vec::new();
    for target in targets {
        let target_names: Vec<String> = std::iter::once(&target.name)
            .chain(target.aliases.iter())
            .map(|value| normalize_alias(value))
            .filter(|value| !value.is_empty())
            .collect();
        let lexical = event_names
            .iter()
            .flat_map(|event_name| {
                target_names.iter().map(move |target_name| {
                    if event_name == target_name {
                        1.0
                    } else if event_name.chars().count() >= 2
                        && target_name.chars().count() >= 2
                        && (event_name.contains(target_name) || target_name.contains(event_name))
                    {
                        0.85
                    } else {
                        0.0
                    }
                })
            })
            .fold(0.0_f64, f64::max);
        let score = confidence * 0.65 + lexical * 0.35;
        if score >= 0.85 {
            scores.push((target, score));
        }
    }
    scores.sort_by(|left, right| right.1.total_cmp(&left.1));
    if scores.is_empty() || (scores.len() > 1 && (scores[0].1 - scores[1].1).abs() < f64::EPSILON) {
        None
    } else {
        Some(scores[0].0.clone())
    }
}

fn valid_live_room_url(value: &str) -> bool {
    url::Url::parse(value)
        .ok()
        .is_some_and(|url| url.scheme() == "https" && url.host_str() == Some("live.bilibili.com"))
}

fn live_room_id(value: &str) -> Option<String> {
    url::Url::parse(value)
        .ok()?
        .path_segments()?
        .find(|segment| !segment.is_empty() && segment.chars().all(|ch| ch.is_ascii_digit()))
        .map(ToOwned::to_owned)
}

fn target_for_room_id<'a>(targets: &'a [Streamer], room_id: &str) -> Option<&'a Streamer> {
    targets.iter().find(|target| {
        target.room_id.as_deref() == Some(room_id)
            || target.live_url.as_deref().and_then(live_room_id).as_deref() == Some(room_id)
    })
}

#[derive(Debug, Clone)]
struct ResolvedRoom {
    url: Option<String>,
    owner_mid: Option<String>,
    owner_name: Option<String>,
}

impl ResolvedRoom {
    fn from_target(url: String, target: Streamer) -> Self {
        Self {
            url: (!url.is_empty()).then_some(url),
            owner_mid: Some(target.mid),
            owner_name: Some(target.name),
        }
    }
}

fn group_schedules_equivalent(left: &Schedule, right: &Schedule) -> bool {
    let minutes = (left.start_at - right.start_at).num_minutes().abs();
    if minutes > 10 {
        return false;
    }
    let left_names: Vec<String> = left
        .participants
        .iter()
        .map(|name| normalize_alias(name))
        .collect();
    let right_names: Vec<String> = right
        .participants
        .iter()
        .map(|name| normalize_alias(name))
        .collect();
    let shared = left_names
        .iter()
        .filter(|name| right_names.iter().any(|other| other == *name))
        .count();
    let min_participants = left_names.len().min(right_names.len());
    let strong_overlap = shared >= 2 && shared * 2 >= min_participants;
    let same_room_owner =
        left.room_owner_mid.is_some() && left.room_owner_mid == right.room_owner_mid;
    let same_room_url = left.room_url.is_some() && left.room_url == right.room_url;
    strong_overlap || ((same_room_owner || same_room_url) && shared >= 1)
}

fn group_duplicates<'a>(
    candidates: &'a [Schedule],
    incoming: &ParsedSchedule,
    participants: &[String],
    room_owner_mid: Option<&str>,
    room_url: Option<&str>,
    incoming_source_kind: &str,
) -> Vec<&'a Schedule> {
    let incoming_names: Vec<String> = participants
        .iter()
        .map(|name| normalize_alias(name))
        .collect();
    candidates
        .iter()
        .filter(|candidate| {
            let minutes = (candidate.start_at - incoming.start_at).num_minutes().abs();
            if minutes > 10 {
                return false;
            }
            let existing_names: Vec<String> = candidate
                .participants
                .iter()
                .map(|name| normalize_alias(name))
                .collect();
            let shared = incoming_names
                .iter()
                .filter(|name| existing_names.iter().any(|existing| existing == *name))
                .count();
            let min_participants = incoming_names.len().min(existing_names.len());
            let strong_overlap = shared >= 2 && shared * 2 >= min_participants;
            let same_room_owner =
                room_owner_mid.is_some_and(|mid| candidate.room_owner_mid.as_deref() == Some(mid));
            let same_room_url =
                room_url.is_some_and(|url| candidate.room_url.as_deref() == Some(url));
            let same_room = same_room_owner || same_room_url;
            // A reservation often has no participant list, while the same live can
            // later be announced as a group text by another account. Same room and
            // an almost identical start time are the strong signal in that case.
            let reservation_same_room = (candidate.source_kind == "reserve"
                || incoming_source_kind == "reserve")
                && same_room
                && minutes <= 1;
            strong_overlap || (same_room && shared >= 1) || reservation_same_room
        })
        .collect()
}

fn schedule_to_new_input(schedule: &Schedule) -> NewSchedule {
    NewSchedule {
        streamer_id: schedule.streamer_id,
        participants: schedule.participants.clone(),
        title: schedule.title.clone(),
        start_at: schedule.start_at,
        end_at: schedule.end_at,
        room_url: schedule.room_url.clone(),
        room_owner_mid: schedule.room_owner_mid.clone(),
        room_owner_name: schedule.room_owner_name.clone(),
        source_kind: schedule.source_kind.clone(),
        source_post_id: schedule.source_post_id.clone(),
        source_image_url: schedule.source_image_url.clone(),
        source_author_mid: schedule.source_author_mid.clone(),
        source_fingerprint: schedule.source_fingerprint.clone(),
        source_identity: schedule.source_identity.clone(),
        source_published_at: schedule.source_published_at,
        confidence: schedule.confidence,
    }
}

fn merge_group_schedule(existing: &Schedule, incoming: &NewSchedule) -> NewSchedule {
    let mut participants = existing.participants.clone();
    for participant in &incoming.participants {
        let normalized = normalize_alias(participant);
        if !participants
            .iter()
            .any(|current| normalize_alias(current) == normalized)
        {
            participants.push(participant.clone());
        }
    }
    let keep_existing_reserve =
        existing.source_kind == "reserve" && incoming.source_kind != "reserve";
    let incoming_reserve = incoming.source_kind == "reserve" && existing.source_kind != "reserve";
    let use_incoming_title = !keep_existing_reserve
        && !schedule_title_is_placeholder(&incoming.title)
        && (schedule_title_is_placeholder(&existing.title)
            || incoming_reserve
            || incoming.title.chars().count() > existing.title.chars().count());
    let title = if use_incoming_title {
        incoming.title.clone()
    } else {
        existing.title.clone()
    };
    let source_published_at = match (existing.source_published_at, incoming.source_published_at) {
        (Some(left), Some(right)) => Some(left.max(right)),
        (left, right) => left.or(right),
    };
    let incoming_wins = match (existing.source_published_at, incoming.source_published_at) {
        (Some(existing_at), Some(incoming_at)) => incoming_at >= existing_at,
        (None, Some(_)) => true,
        _ => false,
    };
    NewSchedule {
        streamer_id: existing.streamer_id,
        participants,
        title,
        start_at: if incoming_wins {
            incoming.start_at
        } else {
            existing.start_at
        },
        end_at: if incoming_wins {
            incoming.end_at.or(existing.end_at)
        } else {
            existing.end_at.or(incoming.end_at)
        },
        room_url: if incoming_wins {
            incoming
                .room_url
                .clone()
                .or_else(|| existing.room_url.clone())
        } else {
            existing
                .room_url
                .clone()
                .or_else(|| incoming.room_url.clone())
        },
        room_owner_mid: if incoming_wins {
            incoming
                .room_owner_mid
                .clone()
                .or_else(|| existing.room_owner_mid.clone())
        } else {
            existing
                .room_owner_mid
                .clone()
                .or_else(|| incoming.room_owner_mid.clone())
        },
        room_owner_name: if incoming_wins {
            incoming
                .room_owner_name
                .clone()
                .or_else(|| existing.room_owner_name.clone())
        } else {
            existing
                .room_owner_name
                .clone()
                .or_else(|| incoming.room_owner_name.clone())
        },
        source_kind: if keep_existing_reserve {
            existing.source_kind.clone()
        } else {
            incoming.source_kind.clone()
        },
        source_post_id: if keep_existing_reserve {
            existing.source_post_id.clone()
        } else {
            incoming.source_post_id.clone()
        },
        source_image_url: if keep_existing_reserve {
            existing.source_image_url.clone()
        } else {
            incoming.source_image_url.clone()
        },
        source_author_mid: if keep_existing_reserve {
            existing.source_author_mid.clone()
        } else {
            incoming.source_author_mid.clone()
        },
        source_fingerprint: if keep_existing_reserve {
            existing.source_fingerprint.clone()
        } else {
            incoming.source_fingerprint.clone()
        },
        source_identity: if keep_existing_reserve {
            existing.source_identity.clone()
        } else {
            incoming.source_identity.clone()
        },
        source_published_at: if keep_existing_reserve {
            existing.source_published_at
        } else {
            source_published_at
        },
        confidence: existing.confidence.max(incoming.confidence),
    }
}

fn merge_input_for_existing(existing: &Schedule, incoming: &NewSchedule) -> NewSchedule {
    let mut merged = incoming.clone();
    if existing.source_kind == "reserve" && incoming.source_kind != "reserve" {
        merged.title = existing.title.clone();
        merged.source_kind = existing.source_kind.clone();
        merged.source_post_id = existing.source_post_id.clone();
        merged.source_image_url = existing.source_image_url.clone();
        merged.source_author_mid = existing.source_author_mid.clone();
        merged.source_fingerprint = existing.source_fingerprint.clone();
        merged.source_identity = existing.source_identity.clone();
        merged.source_published_at = existing.source_published_at;
    }
    if schedule_title_is_placeholder(&merged.title)
        && !schedule_title_is_placeholder(&existing.title)
    {
        merged.title = existing.title.clone();
    }
    merged
}

fn select_cancellation_candidates<'a>(
    candidates: &'a [Schedule],
    requested_title: &str,
) -> Vec<&'a Schedule> {
    let requested_title = normalize_alias(requested_title);
    let generic = requested_title.is_empty()
        || ["直播", "取消直播", "直播取消", "原定直播"].contains(&requested_title.as_str());
    if generic {
        return if candidates.len() == 1 {
            vec![&candidates[0]]
        } else {
            Vec::new()
        };
    }
    let parts = split_cancellation_title(&requested_title);
    if parts.len() >= 2 {
        let mut selected = Vec::new();
        let mut selected_ids = HashSet::new();
        for part in parts {
            let matches: Vec<&Schedule> = candidates
                .iter()
                .filter(|schedule| !selected_ids.contains(&schedule.id))
                .filter(|schedule| cancellation_titles_match(&schedule.title, &part))
                .collect();
            if matches.len() == 1 {
                selected.push(matches[0]);
                selected_ids.insert(matches[0].id);
            }
        }
        if !selected.is_empty() {
            return selected;
        }
    }
    let matches = matching_cancellation_titles(candidates, &requested_title);
    if matches.len() == 1 {
        matches
    } else {
        Vec::new()
    }
}

fn matching_cancellation_titles<'a>(
    candidates: &'a [Schedule],
    requested_title: &str,
) -> Vec<&'a Schedule> {
    candidates
        .iter()
        .filter(|schedule| cancellation_titles_match(&schedule.title, requested_title))
        .collect()
}

fn cancellation_titles_match(actual: &str, requested: &str) -> bool {
    let actual = normalize_alias(actual);
    let requested = normalize_alias(requested);
    let shorter = actual.chars().count().min(requested.chars().count());
    shorter >= 2 && (actual.contains(&requested) || requested.contains(&actual))
}

fn split_cancellation_title(title: &str) -> Vec<String> {
    let normalized = title.replace("以及", "和");
    normalized
        .split(['和', '与', '、', ',', '，', '/'])
        .map(normalize_alias)
        .filter(|part| part.chars().count() >= 2)
        .filter(|part| !["直播", "取消直播", "直播取消", "原定直播"].contains(&part.as_str()))
        .collect()
}

fn select_provenance_cancellation_candidates<'a>(
    candidates: &'a [Schedule],
    event: &LlmEvent,
    source_author_mid: &str,
) -> Vec<&'a Schedule> {
    let Some(start_at) = event.start_at else {
        return Vec::new();
    };
    if source_author_mid.trim().is_empty() {
        return Vec::new();
    }
    let requested_participants = normalized_cancellation_participants(&event.participants);
    if requested_participants.len() < 2 {
        return Vec::new();
    }

    let matches: Vec<&Schedule> = candidates
        .iter()
        .filter(|schedule| {
            if schedule.source_author_mid.as_deref() != Some(source_author_mid)
                || !same_schedule_slot(schedule.start_at, start_at, 10)
            {
                return false;
            }
            let scheduled_participants =
                normalized_cancellation_participants(&schedule.participants);
            scheduled_participants.len() >= 2 && scheduled_participants == requested_participants
        })
        .collect();
    if matches.len() == 1 {
        matches
    } else {
        Vec::new()
    }
}

fn normalized_cancellation_participants(participants: &[String]) -> HashSet<String> {
    participants
        .iter()
        .map(|participant| normalize_alias(participant))
        .filter(|participant| !participant.is_empty())
        .collect()
}

fn cancellation_candidate_is_eligible(
    schedule: &Schedule,
    source_post_id: &str,
    published_at: DateTime<Utc>,
) -> bool {
    !schedule.manual_locked
        && schedule.source_post_id.as_deref() != Some(source_post_id)
        && schedule
            .source_published_at
            .is_none_or(|source_published_at| source_published_at <= published_at)
}

fn normalize_alias(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|ch| {
            !ch.is_whitespace() && !"[]【】()（）<>《》_-·.,，。:：!！?？/\\|｜".contains(*ch)
        })
        .collect()
}

fn cache_key_digest(cache_key: &str) -> String {
    cache_key.split(':').nth(1).unwrap_or("unknown").to_owned()
}

fn text_digest(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn ordered_posts_oldest_first(posts: &[FetchedDynamic]) -> Vec<&FetchedDynamic> {
    let mut seen = HashSet::new();
    let mut ordered: Vec<_> = posts
        .iter()
        .filter(|item| seen.insert(&item.post.id))
        .collect();
    ordered.sort_by_key(|item| (item.post.published_at, &item.post.id));
    ordered
}

#[cfg(test)]
fn fetched_posts(posts: &[DynamicPost], fetched_at: DateTime<Utc>) -> Vec<FetchedDynamic> {
    posts
        .iter()
        .cloned()
        .map(|post| FetchedDynamic { post, fetched_at })
        .collect()
}

fn source_fingerprint(post: &DynamicPost, title: &str, source_kind: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(post.id.as_bytes());
    hasher.update(post.text.as_bytes());
    hasher.update(title.as_bytes());
    hasher.update(source_kind.as_bytes());
    if let Some(reserve) = &post.reserve {
        hasher.update(reserve.title.as_bytes());
        hasher.update(reserve.description.as_bytes());
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// 用主播自己的 UID 匹配 LAPLACE 记录；未命中时再看关联官号。
fn match_fertility_statuses(
    streamers: &[Streamer],
    payload: &crate::fertility::FertilityResponse,
) -> Vec<FertilityStatus> {
    let remote_by_mid: HashMap<String, &crate::fertility::FertilityRecord> = payload
        .data
        .iter()
        .map(|record| (record.uid.to_string(), record))
        .collect();
    let mut statuses = Vec::new();
    for streamer in streamers {
        let mut hit: Option<(&crate::fertility::FertilityRecord, String)> = remote_by_mid
            .get(&streamer.mid)
            .copied()
            .map(|record| (record, streamer.mid.clone()));
        if hit.is_none() {
            for linked in &streamer.linked_accounts {
                if let Some(record) = remote_by_mid.get(&linked.mid).copied() {
                    hit = Some((record, linked.mid.clone()));
                    break;
                }
            }
        }
        let Some((record, matched_mid)) = hit else {
            continue;
        };
        statuses.push(FertilityStatus {
            streamer_id: streamer.id,
            mid: streamer.mid.clone(),
            streamer_name: streamer.name.clone(),
            streamer_avatar: if streamer.avatar_url.is_empty() {
                record.user.avatar.clone().unwrap_or_default()
            } else {
                streamer.avatar_url.clone()
            },
            status: record.status.to_ascii_lowercase(),
            day_in_cycle: record.day_in_cycle,
            ovulation_day: record.ovulation_day,
            next_period: record.next_period.clone(),
            cycle_length: record.effective_cycle_length,
            period_length: record.effective_period_length,
            data_points: record.data_points,
            matched_mid,
        });
    }
    statuses
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use chrono::{Duration, FixedOffset, TimeZone};
    use serde_json::Value;

    use crate::llm::LlmAnalysis;
    use crate::models::ReserveCard;

    struct CountingAnalyzer {
        calls: AtomicUsize,
        text_calls: AtomicUsize,
        events: Vec<LlmEvent>,
        text_events: Vec<LlmEvent>,
    }

    #[async_trait]
    impl ContentAnalyzer for CountingAnalyzer {
        async fn analyze_image_url(
            &self,
            _config: &LlmConfig,
            _image_url: &str,
            _context_text: &str,
            _published_at: DateTime<Utc>,
            _now: DateTime<Utc>,
        ) -> AppResult<Option<LlmAnalysis>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let raw = serde_json::to_value(&self.events)?;
            Ok(Some(LlmAnalysis {
                events: self.events.clone(),
                raw,
                source_digest: "mock-digest".to_owned(),
            }))
        }

        async fn analyze_text(
            &self,
            _config: &LlmConfig,
            _text: &str,
            _published_at: DateTime<Utc>,
            _now: DateTime<Utc>,
        ) -> AppResult<LlmAnalysis> {
            self.text_calls.fetch_add(1, Ordering::SeqCst);
            let raw = serde_json::to_value(&self.text_events)?;
            Ok(LlmAnalysis {
                events: self.text_events.clone(),
                raw,
                source_digest: "mock-text-digest".to_owned(),
            })
        }
    }

    fn subscription(mid: &str, name: &str) -> AddSubscription {
        AddSubscription {
            mid: mid.to_owned(),
            name: Some(name.to_owned()),
            avatar_url: None,
            room_id: Some(format!("{}01", &mid[mid.len().saturating_sub(2)..])),
            aliases: None,
            schedule_enabled: true,
            live_notify_enabled: true,
            live_stats_enabled: false,
        }
    }

    #[tokio::test]
    async fn fertility_is_disabled_by_default_and_never_touches_the_network() {
        let store = SqliteStore::in_memory().await.expect("db");
        store
            .add_streamer_subscription(&subscription("700", "丁"))
            .await
            .expect("streamer");
        let service = AppService::new(store.clone(), RuntimeSecrets::default()).expect("service");

        let snapshot = service
            .list_fertility_statuses(true)
            .await
            .expect("disabled snapshot");
        assert!(!snapshot.enabled);
        assert_eq!(snapshot.matched, 0);
        assert!(snapshot.statuses.is_empty());
        assert_eq!(snapshot.source, "disabled");

        assert_eq!(
            service
                .refresh_fertility_if_enabled()
                .await
                .expect("noop refresh"),
            None
        );
        assert!(store.get_fertility_cache().await.expect("cache").is_none());
    }

    #[tokio::test]
    async fn fertility_matches_streamers_by_mid_then_linked_account() {
        let payload = crate::fertility::parse_fertility_payload(
            r#"{"data":[{"uid":900,"user":{"username":"直连","avatar":"https://example.com/a.jpg"},"status":"Menstruating","dayInCycle":2,"nextPeriod":"2026-12-04","effectiveCycleLength":28,"effectivePeriodLength":5,"dataPoints":3},{"uid":901,"user":{"username":"官号"},"status":"fertile","dayInCycle":11,"dataPoints":1}],"total":2}"#,
        )
        .expect("payload");

        let direct = streamer_stub(1, "900", "直连主播");
        let mut linked_owner = streamer_stub(2, "950", "挂靠主播");
        linked_owner
            .linked_accounts
            .push(crate::models::LinkedAccount {
                id: 1,
                streamer_id: 2,
                mid: "901".to_owned(),
                name: "官号".to_owned(),
                avatar_url: String::new(),
                revision: 1,
                created_at: Utc::now(),
            });
        let unmatched = streamer_stub(3, "999", "未收录主播");

        let statuses = match_fertility_statuses(&[direct, linked_owner, unmatched], &payload);
        assert_eq!(statuses.len(), 2);

        let first = statuses
            .iter()
            .find(|item| item.streamer_id == 1)
            .expect("direct");
        assert_eq!(first.status, "menstruating");
        assert_eq!(first.matched_mid, "900");
        assert_eq!(first.cycle_length, Some(28));
        assert_eq!(first.period_length, Some(5));
        assert_eq!(first.day_in_cycle, Some(2));
        assert_eq!(first.next_period.as_deref(), Some("2026-12-04"));
        assert_eq!(first.streamer_avatar, "https://example.com/avatar-1.jpg");

        let second = statuses
            .iter()
            .find(|item| item.streamer_id == 2)
            .expect("linked");
        assert_eq!(second.mid, "950");
        assert_eq!(second.matched_mid, "901");
        assert_eq!(second.status, "fertile");
        assert_eq!(second.data_points, 1);
        // 官方记录没有头像时回落到空串，绝不借用其他主播的头像。
        assert_eq!(second.streamer_avatar, "https://example.com/avatar-2.jpg");
    }

    fn streamer_stub(id: i64, mid: &str, name: &str) -> Streamer {
        Streamer {
            id,
            mid: mid.to_owned(),
            name: name.to_owned(),
            avatar_url: format!("https://example.com/avatar-{id}.jpg"),
            room_id: None,
            live_url: None,
            aliases: Vec::new(),
            schedule_enabled: true,
            live_notify_enabled: true,
            live_stats_enabled: false,
            fans: None,
            last_error: None,
            last_refresh_at: None,
            is_live: false,
            live_title: None,
            live_cover: None,
            live_started_at: None,
            live_checked_at: None,
            linked_accounts: Vec::new(),
            sort_order: 0,
            revision: 1,
            created_at: Utc::now(),
        }
    }

    #[tokio::test]
    async fn priming_live_statuses_publishes_snapshot_event() {
        let store = SqliteStore::in_memory().await.expect("db");
        let service = AppService::new(store.clone(), RuntimeSecrets::default()).expect("service");

        let statuses = service.prime_live_statuses().await.expect("prime");

        assert!(statuses.is_empty());
        let events = store.events_after(0, 10).await.expect("events");
        assert!(events
            .iter()
            .any(|event| event["type"] == "live_status_snapshot"));
    }

    #[tokio::test]
    async fn refresh_requests_queue_behind_an_active_refresh() {
        let store = SqliteStore::in_memory().await.expect("db");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: Vec::new(),
        });
        let service = Arc::new(
            AppService::with_analyzer(store, RuntimeSecrets::default(), analyzer).expect("service"),
        );
        let first = service.acquire_refresh_lock().await;
        let acquired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let queued_service = service.clone();
        let queued_acquired = acquired.clone();
        let queued = tokio::spawn(async move {
            let _second = queued_service.acquire_refresh_lock().await;
            queued_acquired.store(true, Ordering::SeqCst);
        });

        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        assert!(!acquired.load(Ordering::SeqCst));
        drop(first);
        tokio::time::timeout(std::time::Duration::from_secs(1), queued)
            .await
            .expect("queued refresh should acquire the lock")
            .expect("queued task");
        assert!(acquired.load(Ordering::SeqCst));
    }

    #[test]
    fn event_matching_uses_threshold_and_requires_unique_target() {
        let now = Utc::now();
        let event = LlmEvent {
            action: LlmEventAction::Schedule,
            performer: "甲".to_owned(),
            aliases: vec!["甲酱".to_owned()],
            participants: Vec::new(),
            room_url: None,
            room_owner: None,
            room_owner_mid: None,
            title: "直播".to_owned(),
            start_at: Some(now + Duration::days(1)),
            end_at: None,
            confidence: 0.95,
        };
        let targets = vec![
            Streamer {
                id: 1,
                mid: "1".to_owned(),
                name: "甲".to_owned(),
                avatar_url: String::new(),
                room_id: None,
                live_url: None,
                aliases: vec!["甲".to_owned()],
                schedule_enabled: true,
                live_notify_enabled: true,
                live_stats_enabled: false,
                fans: None,
                last_error: None,
                last_refresh_at: None,
                is_live: false,
                live_title: None,
                live_cover: None,
                live_started_at: None,
                live_checked_at: None,
                linked_accounts: Vec::new(),
                sort_order: 0,
                revision: 1,
                created_at: now,
            },
            Streamer {
                id: 2,
                mid: "2".to_owned(),
                name: "乙".to_owned(),
                avatar_url: String::new(),
                room_id: None,
                live_url: None,
                aliases: vec!["乙".to_owned()],
                schedule_enabled: true,
                live_notify_enabled: true,
                live_stats_enabled: false,
                fans: None,
                last_error: None,
                last_refresh_at: None,
                is_live: false,
                live_title: None,
                live_cover: None,
                live_started_at: None,
                live_checked_at: None,
                linked_accounts: Vec::new(),
                sort_order: 1,
                revision: 1,
                created_at: now,
            },
        ];
        assert_eq!(match_event_target(&event, &targets).expect("target").id, 1);
        let ambiguous = LlmEvent {
            action: LlmEventAction::Schedule,
            performer: "甲乙".to_owned(),
            aliases: vec!["甲".to_owned(), "乙".to_owned()],
            ..event
        };
        assert!(match_event_target(&ambiguous, &targets).is_none());
    }

    #[tokio::test]
    async fn asoul_event_matches_all_three_subscribed_members() {
        let store = SqliteStore::in_memory().await.expect("db");
        let members = [
            store
                .add_streamer_subscription(&subscription("301", "乃琳"))
                .await
                .expect("乃琳"),
            store
                .add_streamer_subscription(&subscription("302", "嘉然"))
                .await
                .expect("嘉然"),
            store
                .add_streamer_subscription(&subscription("303", "贝拉"))
                .await
                .expect("贝拉"),
        ];
        let event = LlmEvent {
            action: LlmEventAction::Schedule,
            performer: "A-SOUL".to_owned(),
            aliases: Vec::new(),
            participants: vec!["A-SOUL".to_owned()],
            room_url: None,
            room_owner: Some("乃琳".to_owned()),
            room_owner_mid: None,
            title: "团体直播".to_owned(),
            start_at: Some(Utc::now() + Duration::days(1)),
            end_at: None,
            confidence: 0.98,
        };
        let canonical = canonicalize_event_participants(&event, &members);
        assert_eq!(canonical.participants, vec!["乃琳", "嘉然", "贝拉"]);
        let target = match_event_target(&canonical, &members).expect("A-SOUL target");
        assert_eq!(
            target.id,
            members[0].id.min(members[1].id).min(members[2].id)
        );
    }

    #[tokio::test]
    async fn image_and_text_group_events_merge_across_owner_accounts() {
        let store = SqliteStore::in_memory().await.expect("db");
        let xinyi = store
            .add_streamer_subscription(&subscription("401", "心宜不是心仪"))
            .await
            .expect("xinyi");
        let sinuo = store
            .add_streamer_subscription(&subscription("402", "思诺snow"))
            .await
            .expect("sinuo");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: Vec::new(),
        });
        let service = AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer)
            .expect("service");
        let now = Utc::now();
        let start_at = now + Duration::days(3);
        let schedule = ParsedSchedule {
            title: "心宜思诺周年纪念直播·《执笔入梦》".to_owned(),
            start_at,
            end_at: None,
            confidence: 0.96,
        };
        let image_post = DynamicPost {
            id: "group-image".to_owned(),
            author_mid: "900".to_owned(),
            author_name: "官方周表".to_owned(),
            published_at: now,
            text: "10月31日心宜和思诺在思诺直播间".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/group-image".to_owned(),
            raw_kind: "draw".to_owned(),
            reserve: None,
        };
        let mut text_post = image_post.clone();
        text_post.id = "group-text".to_owned();
        text_post.published_at = now + Duration::hours(1);
        text_post.text = "书梦之旅".to_owned();
        let participants = vec!["心宜不是心仪".to_owned(), "思诺snow".to_owned()];
        assert!(service
            .upsert_candidate(
                &xinyi,
                &schedule,
                "image",
                &image_post,
                "https://i0.hdslb.com/group.jpg",
                "image:group-image",
                "image-fingerprint",
                Some("https://live.bilibili.com/555555"),
                Some("402"),
                Some("思诺snow"),
                &participants,
            )
            .await
            .expect("upsert candidate"));
        let short = ParsedSchedule {
            title: "书梦之旅".to_owned(),
            ..schedule
        };
        assert!(!service
            .upsert_candidate(
                &sinuo,
                &short,
                "text",
                &text_post,
                "editor",
                "text:group-text",
                "text-fingerprint",
                Some("https://live.bilibili.com/444444"),
                Some("401"),
                Some("心宜不是心仪"),
                &participants,
            )
            .await
            .expect("upsert candidate"));
        let schedules = store.list_all_schedules().await.expect("schedules");
        assert_eq!(schedules.len(), 1);
        assert_eq!(schedules[0].title, "心宜思诺周年纪念直播·《执笔入梦》");
        assert_eq!(
            schedules[0].room_owner_name.as_deref(),
            Some("心宜不是心仪")
        );
        assert_eq!(schedules[0].participants, participants);
    }

    #[tokio::test]
    async fn group_text_merges_into_reservation_from_the_same_room() {
        let store = SqliteStore::in_memory().await.expect("db");
        let xinyi = store
            .add_streamer_subscription(&subscription("401", "心宜不是心仪"))
            .await
            .expect("xinyi");
        let sinuo = store
            .add_streamer_subscription(&subscription("402", "思诺snow"))
            .await
            .expect("sinuo");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: Vec::new(),
        });
        let service =
            AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer.clone())
                .expect("service");
        let now = Utc::now();
        let reserve_post = DynamicPost {
            id: "sinuo-anniversary-reserve".to_owned(),
            author_mid: sinuo.mid.clone(),
            author_name: sinuo.name.clone(),
            published_at: now,
            text: "三周年纪念直播预约".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/sinuo-anniversary-reserve".to_owned(),
            raw_kind: "DYNAMIC_TYPE_DRAW".to_owned(),
            reserve: Some(ReserveCard {
                title: "直播预约：【3D出道周年纪念】执笔入梦".to_owned(),
                description: "明天 20:00 直播".to_owned(),
                room_id: Some("555555".to_owned()),
                jump_url: None,
                stype: Some(2),
            }),
        };
        let reservation = parse_reserve_schedule(
            reserve_post.reserve.as_ref().expect("reserve"),
            reserve_post.published_at,
            now,
        )
        .expect("reservation schedule");
        let text_post = DynamicPost {
            id: "xinyi-sinuo-anniversary-text".to_owned(),
            author_mid: xinyi.mid.clone(),
            author_name: xinyi.name.clone(),
            published_at: now,
            text: "心宜和思诺三周年纪念直播".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/xinyi-sinuo-anniversary-text".to_owned(),
            raw_kind: "DYNAMIC_TYPE_WORD".to_owned(),
            reserve: None,
        };
        let text_schedule = ParsedSchedule {
            title: "心宜&思诺三周年纪念直播《执笔入梦》".to_owned(),
            start_at: reservation.start_at,
            end_at: None,
            confidence: 0.96,
        };
        let participants = vec!["心宜不是心仪".to_owned(), "思诺snow".to_owned()];
        assert!(service
            .upsert_candidate(
                &xinyi,
                &text_schedule,
                "text",
                &text_post,
                "editor",
                "text:xinyi-sinuo-anniversary-text:0",
                "text-fingerprint",
                Some("https://live.bilibili.com/555555"),
                Some("402"),
                Some("思诺snow"),
                &participants,
            )
            .await
            .expect("upsert candidate"));

        let mut cache = HashMap::new();
        let stats = service
            .process_source_posts(
                "402",
                std::slice::from_ref(&sinuo),
                std::slice::from_ref(&reserve_post),
                &AppSettings::default(),
                None,
                &mut cache,
            )
            .await
            .expect("process reservation");

        assert_eq!(stats.llm_calls, 0);
        assert_eq!(analyzer.calls.load(Ordering::SeqCst), 0);
        assert_eq!(analyzer.text_calls.load(Ordering::SeqCst), 0);
        let schedules = store.list_all_schedules().await.expect("schedules");
        assert_eq!(schedules.len(), 1);
        assert_eq!(schedules[0].source_kind, "reserve");
        assert_eq!(schedules[0].title, "【3D出道周年纪念】执笔入梦");
        assert_eq!(schedules[0].start_at, reservation.start_at);
        assert_eq!(schedules[0].participants, participants);
        assert_eq!(
            schedules[0].room_url.as_deref(),
            Some("https://live.bilibili.com/555555")
        );
    }

    #[tokio::test]
    async fn group_event_creates_one_shared_schedule_with_external_room() {
        let store = SqliteStore::in_memory().await.expect("db");
        let first = store
            .add_streamer_subscription(&subscription("100", "嘉然今天吃什么"))
            .await
            .expect("first");
        let second = store
            .add_streamer_subscription(&subscription("200", "贝拉kira"))
            .await
            .expect("second");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: Vec::new(),
        });
        let service = AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer)
            .expect("service");
        let now = Utc::now();
        let event = LlmEvent {
            action: LlmEventAction::Schedule,
            performer: "嘉然".to_owned(),
            aliases: Vec::new(),
            participants: vec!["嘉然".to_owned(), "贝拉".to_owned(), "外部嘉宾".to_owned()],
            room_url: Some("https://live.bilibili.com/987654".to_owned()),
            room_owner: Some("嘉然今天吃什么".to_owned()),
            room_owner_mid: None,
            title: "联合歌回".to_owned(),
            start_at: Some(now + Duration::days(1)),
            end_at: None,
            confidence: 0.97,
        };
        let targets = [first.clone(), second.clone()];
        let event = canonicalize_event_participants(&event, &targets);
        assert_eq!(
            event.participants,
            vec!["嘉然今天吃什么", "贝拉kira", "外部嘉宾"]
        );
        let target = match_event_target(&event, &targets).expect("group target");
        assert_eq!(target.id, first.id.min(second.id));
        let post = DynamicPost {
            id: "group-post".to_owned(),
            author_mid: "100".to_owned(),
            author_name: "嘉然今天吃什么".to_owned(),
            published_at: now,
            text: "嘉然、贝拉和外部嘉宾联合直播".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/group-post".to_owned(),
            raw_kind: "dynamic".to_owned(),
            reserve: None,
        };
        let (inserted, cancelled) = service
            .apply_llm_event(
                &target,
                &targets,
                &event,
                "text",
                &post,
                None,
                "editor",
                "text:group-post:0",
                "group-fingerprint",
            )
            .await
            .expect("apply group event");
        assert!(inserted);
        assert!(!cancelled);
        let schedules = store
            .list_schedules(now, now + Duration::days(2), false)
            .await
            .expect("schedules");
        assert_eq!(schedules.len(), 1);
        assert_eq!(
            schedules[0].participants,
            vec!["嘉然今天吃什么", "贝拉kira", "外部嘉宾"]
        );
        assert_eq!(
            schedules[0].room_url.as_deref(),
            Some("https://live.bilibili.com/987654")
        );
        assert_eq!(
            schedules[0].room_owner_name.as_deref(),
            Some("嘉然今天吃什么")
        );
        assert_eq!(schedules[0].room_owner_mid.as_deref(), Some("100"));
        assert_eq!(schedules[0].source_published_at, Some(post.published_at));
    }

    #[test]
    fn asoul_member_sources_include_personal_and_official_accounts() {
        let streamer = Streamer {
            id: 1,
            mid: "672342685".to_owned(),
            name: "乃琳Queen".to_owned(),
            avatar_url: String::new(),
            room_id: Some("22625025".to_owned()),
            live_url: Some("https://live.bilibili.com/22625025".to_owned()),
            aliases: vec!["乃琳".to_owned()],
            schedule_enabled: true,
            live_notify_enabled: true,
            live_stats_enabled: false,
            fans: None,
            last_error: None,
            last_refresh_at: None,
            is_live: false,
            live_title: None,
            live_cover: None,
            live_started_at: None,
            live_checked_at: None,
            linked_accounts: Vec::new(),
            sort_order: 0,
            revision: 1,
            created_at: Utc::now(),
        };
        let sources = sources_for_streamers(std::slice::from_ref(&streamer));
        assert_eq!(sources.len(), 2);
        let personal = sources
            .iter()
            .find(|(mid, _)| mid == &streamer.mid)
            .unwrap();
        let official = sources
            .iter()
            .find(|(mid, _)| mid == A_SOUL_OFFICIAL_MID)
            .unwrap();
        assert_eq!(personal.1[0].id, streamer.id);
        assert_eq!(official.1[0].id, streamer.id);
    }

    #[test]
    fn multiple_asoul_members_share_one_official_feed_source() {
        let now = Utc::now();
        let streamers = [
            (1, "672342685", "乃琳Queen", "乃琳"),
            (2, "672328094", "嘉然今天吃什么", "嘉然"),
            (3, "672353429", "贝拉kira", "贝拉"),
        ]
        .into_iter()
        .map(|(id, mid, name, alias)| Streamer {
            id,
            mid: mid.to_owned(),
            name: name.to_owned(),
            avatar_url: String::new(),
            room_id: None,
            live_url: None,
            aliases: vec![alias.to_owned()],
            schedule_enabled: true,
            live_notify_enabled: true,
            live_stats_enabled: false,
            fans: None,
            last_error: None,
            last_refresh_at: None,
            is_live: false,
            live_title: None,
            live_cover: None,
            live_started_at: None,
            live_checked_at: None,
            linked_accounts: Vec::new(),
            sort_order: 0,
            revision: 1,
            created_at: now,
        })
        .collect::<Vec<_>>();

        let sources = sources_for_streamers(&streamers);
        assert_eq!(sources.len(), 4);
        let (_, official_targets) = sources
            .iter()
            .find(|(mid, _)| mid == A_SOUL_OFFICIAL_MID)
            .expect("official source");
        assert_eq!(official_targets.len(), 3);
        let unique_targets = official_targets
            .iter()
            .map(|target| target.id)
            .collect::<HashSet<_>>();
        assert_eq!(unique_targets.len(), 3);
    }

    #[test]
    fn search_ranks_exact_and_subscribed_accounts_and_deduplicates() {
        let now = Utc::now();
        let streamer = Streamer {
            id: 1,
            mid: "100".to_owned(),
            name: "嘉然".to_owned(),
            avatar_url: String::new(),
            room_id: Some("123".to_owned()),
            live_url: Some("https://live.bilibili.com/123".to_owned()),
            aliases: vec!["然然".to_owned()],
            schedule_enabled: true,
            live_notify_enabled: true,
            live_stats_enabled: false,
            fans: None,
            last_error: None,
            last_refresh_at: None,
            is_live: false,
            live_title: None,
            live_cover: None,
            live_started_at: None,
            live_checked_at: None,
            linked_accounts: Vec::new(),
            sort_order: 0,
            revision: 1,
            created_at: now,
        };
        assert!(search_matches_subscription("@然然", &streamer));
        let account = |mid: &str, name: &str, fans: u64| crate::models::AccountSearchResult {
            mid: mid.to_owned(),
            name: name.to_owned(),
            avatar_url: String::new(),
            sign: String::new(),
            room_id: None,
            fans,
            is_live: false,
        };
        let mut results = vec![
            account("200", "嘉然粉丝团", 999_999),
            account("100", "嘉然", 10),
            account("100", "嘉然", 10),
        ];
        dedupe_and_rank_search_results(&mut results, "嘉然", &[streamer]);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].mid, "100");
    }

    #[test]
    fn dynamic_posts_are_ordered_oldest_first() {
        let now = Utc::now();
        let newer = DynamicPost {
            id: "newer".to_owned(),
            author_mid: "100".to_owned(),
            author_name: "甲".to_owned(),
            published_at: now + Duration::hours(1),
            text: "新".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/newer".to_owned(),
            raw_kind: "dynamic".to_owned(),
            reserve: None,
        };
        let mut older = newer.clone();
        older.id = "older".to_owned();
        older.published_at = now;
        older.text = "旧".to_owned();
        let posts = fetched_posts(&[newer, older.clone(), older], now);
        let ordered = ordered_posts_oldest_first(&posts);
        assert_eq!(
            ordered
                .iter()
                .map(|item| item.post.id.as_str())
                .collect::<Vec<_>>(),
            vec!["older", "newer"]
        );
    }

    #[tokio::test]
    async fn newer_post_updates_older_schedule_but_old_post_cannot_overwrite_it() {
        let store = SqliteStore::in_memory().await.expect("db");
        let streamer = store
            .add_streamer_subscription(&subscription("100", "甲"))
            .await
            .expect("streamer");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: Vec::new(),
        });
        let service = AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer)
            .expect("service");
        let now = Utc::now();
        let start_at = now + Duration::days(1);
        let schedule = ParsedSchedule {
            title: "联合歌回".to_owned(),
            start_at,
            end_at: None,
            confidence: 0.95,
        };
        let old_post = DynamicPost {
            id: "old-post".to_owned(),
            author_mid: "100".to_owned(),
            author_name: "甲".to_owned(),
            published_at: now,
            text: "旧公告".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/old-post".to_owned(),
            raw_kind: "dynamic".to_owned(),
            reserve: None,
        };
        let mut new_post = old_post.clone();
        new_post.id = "new-post".to_owned();
        new_post.published_at = now + Duration::hours(1);
        new_post.text = "新公告".to_owned();
        let mut even_older_post = old_post.clone();
        even_older_post.id = "even-older-post".to_owned();
        even_older_post.published_at = now - Duration::hours(1);

        assert!(service
            .upsert_candidate(
                &streamer,
                &schedule,
                "text",
                &old_post,
                "editor",
                "text:old-post",
                "old-fingerprint",
                Some("https://live.bilibili.com/111111"),
                Some("100"),
                Some("甲"),
                &["甲".to_owned(), "乙".to_owned()],
            )
            .await
            .expect("upsert candidate"));
        assert!(!service
            .upsert_candidate(
                &streamer,
                &schedule,
                "text",
                &new_post,
                "editor",
                "text:new-post",
                "new-fingerprint",
                Some("https://live.bilibili.com/222222"),
                Some("200"),
                Some("乙"),
                &["甲".to_owned(), "乙".to_owned(), "外部嘉宾".to_owned()],
            )
            .await
            .expect("upsert candidate"));
        let schedules = store
            .list_all_schedules()
            .await
            .expect("schedules after update");
        assert_eq!(schedules.len(), 1);
        assert_eq!(
            schedules[0].room_url.as_deref(),
            Some("https://live.bilibili.com/222222")
        );
        assert_eq!(schedules[0].room_owner_name.as_deref(), Some("乙"));
        assert_eq!(schedules[0].participants.len(), 3);
        assert_eq!(
            schedules[0].source_published_at,
            Some(new_post.published_at)
        );

        assert!(!service
            .upsert_candidate(
                &streamer,
                &schedule,
                "text",
                &even_older_post,
                "editor",
                "text:even-older-post",
                "even-older-fingerprint",
                Some("https://live.bilibili.com/333333"),
                Some("100"),
                Some("甲"),
                &["甲".to_owned()],
            )
            .await
            .expect("upsert candidate"));
        let schedules = store
            .list_all_schedules()
            .await
            .expect("schedules after stale update");
        assert_eq!(
            schedules[0].room_url.as_deref(),
            Some("https://live.bilibili.com/222222")
        );
        assert_eq!(
            schedules[0].source_published_at,
            Some(new_post.published_at)
        );
    }

    #[tokio::test]
    async fn authored_text_can_move_upcoming_reservation_time() {
        let store = SqliteStore::in_memory().await.expect("db");
        let streamer = store
            .add_streamer_subscription(&subscription("100", "乃琳Queen"))
            .await
            .expect("streamer");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: Vec::new(),
        });
        let service = AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer)
            .expect("service");
        let now = Utc::now();
        let old_start = now + Duration::hours(30);
        let new_start = old_start - Duration::hours(1);
        let reserve_post = DynamicPost {
            id: "reserve-post".to_owned(),
            author_mid: "100".to_owned(),
            author_name: "乃琳Queen".to_owned(),
            published_at: now - Duration::hours(2),
            text: "直播预约".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/reserve-post".to_owned(),
            raw_kind: "DYNAMIC_TYPE_DRAW".to_owned(),
            reserve: Some(ReserveCard {
                title: "直播预约：【突击】影之刃零DAY5！".to_owned(),
                description: "明天 16:00 直播".to_owned(),
                room_id: Some("5850386".to_owned()),
                jump_url: None,
                stype: Some(2),
            }),
        };
        let reserve_schedule = ParsedSchedule {
            title: "【突击】影之刃零DAY5！".to_owned(),
            start_at: old_start,
            end_at: None,
            confidence: 1.0,
        };
        assert!(service
            .upsert_candidate(
                &streamer,
                &reserve_schedule,
                "reserve",
                &reserve_post,
                "",
                "reserve:reserve-post",
                "reserve-fingerprint",
                Some("https://live.bilibili.com/5850386"),
                Some("100"),
                Some("乃琳Queen"),
                &["乃琳Queen".to_owned()],
            )
            .await
            .expect("upsert candidate"));

        let new_post = DynamicPost {
            id: "new-post".to_owned(),
            author_mid: "100".to_owned(),
            author_name: "乃琳Queen".to_owned(),
            published_at: now,
            text: "奶淇琳！明天下午3点就来！早点和奶淇琳见面捏".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/new-post".to_owned(),
            raw_kind: "DYNAMIC_TYPE_DRAW".to_owned(),
            reserve: None,
        };
        let event = LlmEvent {
            action: LlmEventAction::Schedule,
            performer: "乃琳".to_owned(),
            aliases: vec!["奶淇琳".to_owned(), "乃宝".to_owned()],
            participants: Vec::new(),
            room_url: None,
            room_owner: None,
            room_owner_mid: None,
            title: "和奶淇琳见面".to_owned(),
            start_at: Some(new_start),
            end_at: None,
            confidence: 0.7,
        };
        assert!(
            match_event_target_for_post(&event, std::slice::from_ref(&streamer), "100").is_some()
        );
        let changed = ParsedSchedule {
            title: "和奶淇琳见面".to_owned(),
            start_at: new_start,
            end_at: None,
            confidence: 0.7,
        };
        assert!(!service
            .upsert_candidate(
                &streamer,
                &changed,
                "text",
                &new_post,
                "editor",
                "text:new-post",
                "new-fingerprint",
                Some("https://live.bilibili.com/5850386"),
                Some("100"),
                Some("乃琳Queen"),
                &["乃琳".to_owned()],
            )
            .await
            .expect("upsert candidate"));
        let schedules = store.list_all_schedules().await.expect("schedules");
        assert_eq!(schedules.len(), 1);
        assert_eq!(schedules[0].title, "【突击】影之刃零DAY5！");
        assert_eq!(schedules[0].start_at, new_start);
        assert_eq!(
            schedules[0].source_published_at,
            Some(new_post.published_at)
        );
    }

    #[tokio::test]
    async fn source_processing_reports_real_stage_progress() {
        let store = SqliteStore::in_memory().await.expect("db");
        let streamer = store
            .add_streamer_subscription(&subscription("100", "甲"))
            .await
            .expect("streamer");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: Vec::new(),
        });
        let service =
            AppService::with_analyzer(store, RuntimeSecrets::default(), analyzer).expect("service");
        let post = DynamicPost {
            id: "progress-post".to_owned(),
            author_mid: "100".to_owned(),
            author_name: "甲".to_owned(),
            published_at: Utc::now(),
            text: String::new(),
            images: vec!["https://i0.hdslb.com/test-calendar.png".to_owned()],
            source_url: "https://t.bilibili.com/progress-post".to_owned(),
            raw_kind: "dynamic".to_owned(),
            reserve: None,
        };
        let reports = Arc::new(std::sync::Mutex::new(Vec::<RefreshProgress>::new()));
        let captured = reports.clone();
        let mut cache = HashMap::new();
        let mut event_state = RefreshEventState::default();
        let llm_config = LlmConfig {
            base_url: "https://fixture.invalid/v1".to_owned(),
            api_key: String::new(),
            model: "fixture-model".to_owned(),
            prompt_version: "fixture-v1".to_owned(),
        };
        service
            .process_source_posts_with_progress(
                "100",
                std::slice::from_ref(&streamer),
                &fetched_posts(&[post], Utc::now()),
                &AppSettings::default(),
                Some(&llm_config),
                &mut cache,
                &mut event_state,
                Some(&streamer),
                &move |progress| captured.lock().expect("progress").push(progress),
                0,
                1,
            )
            .await
            .expect("process");
        let reports = reports.lock().expect("reports");
        assert!(reports.len() >= 3);
        assert!(reports
            .windows(2)
            .all(|pair| pair[0].percent <= pair[1].percent));
        assert!(reports.iter().any(|report| report.stage == "写入日程结果"));
        assert!(reports
            .iter()
            .any(|report| report.stage.starts_with("识别图片日程")));
        assert!(
            reports.iter().any(|report| report.percent >= 75),
            "{reports:?}"
        );
    }

    #[tokio::test]
    async fn model_cancel_event_deletes_matching_schedule() {
        let store = SqliteStore::in_memory().await.expect("db");
        let streamer = store
            .add_streamer_subscription(&subscription("100", "甲"))
            .await
            .expect("streamer");
        let start_at = Utc::now() + Duration::days(1);
        let (schedule, _) = store
            .upsert_schedule(&NewSchedule {
                streamer_id: streamer.id,
                participants: Vec::new(),
                title: "杂谈".to_owned(),
                start_at,
                end_at: None,
                room_url: streamer.live_url.clone(),
                room_owner_mid: None,
                room_owner_name: None,
                source_kind: "text".to_owned(),
                source_post_id: Some("old-post".to_owned()),
                source_image_url: None,
                source_author_mid: Some("100".to_owned()),
                source_fingerprint: Some("old-fingerprint".to_owned()),
                source_identity: Some("text:old-post:1".to_owned()),
                source_published_at: None,
                confidence: 0.95,
            })
            .await
            .expect("schedule");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: vec![LlmEvent {
                action: LlmEventAction::Cancel,
                performer: "甲".to_owned(),
                aliases: Vec::new(),
                participants: Vec::new(),
                room_url: None,
                room_owner: None,
                room_owner_mid: None,
                title: "杂谈".to_owned(),
                start_at: Some(start_at),
                end_at: None,
                confidence: 0.97,
            }],
        });
        let service = AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer)
            .expect("service");
        let post = DynamicPost {
            id: "cancel-post".to_owned(),
            author_mid: "100".to_owned(),
            author_name: "甲".to_owned(),
            published_at: Utc::now(),
            text: "明天同一时间的杂谈取消".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/cancel-post".to_owned(),
            raw_kind: "dynamic".to_owned(),
            reserve: None,
        };
        let config = LlmConfig {
            base_url: "https://fixture.invalid/v1".to_owned(),
            api_key: String::new(),
            model: "fixture-model".to_owned(),
            prompt_version: "fixture-v1".to_owned(),
        };
        let mut cache = HashMap::new();
        let stats = service
            .process_source_posts(
                "100",
                std::slice::from_ref(&streamer),
                &[post],
                &AppSettings::default(),
                Some(&config),
                &mut cache,
            )
            .await
            .expect("process");
        assert_eq!(stats.new_schedules, 0);
        assert_eq!(stats.cancelled_schedules, 1);
        assert!(store.get_schedule(schedule.id).await.is_err());
        assert!(store
            .is_source_suppressed(streamer.id, "old-post", "old-fingerprint")
            .await
            .expect("suppression"));
    }

    #[tokio::test]
    async fn group_cancel_uses_unique_source_participant_and_time_match_when_title_changed() {
        let store = SqliteStore::in_memory().await.expect("db");
        let members = vec![
            store
                .add_streamer_subscription(&subscription("672342685", "乃琳Queen"))
                .await
                .expect("乃琳"),
            store
                .add_streamer_subscription(&subscription("672328094", "嘉然今天吃什么"))
                .await
                .expect("嘉然"),
            store
                .add_streamer_subscription(&subscription("672353429", "贝拉kira"))
                .await
                .expect("贝拉"),
        ];
        let now = Utc::now();
        let start_at = now + Duration::days(1);
        let participants = vec![
            "乃琳Queen".to_owned(),
            "嘉然今天吃什么".to_owned(),
            "贝拉kira".to_owned(),
        ];
        let (schedule, _) = store
            .upsert_schedule(&NewSchedule {
                streamer_id: members[0].id,
                participants: participants.clone(),
                title: "解密大师，Trust me!".to_owned(),
                start_at,
                end_at: None,
                room_url: None,
                room_owner_mid: None,
                room_owner_name: None,
                source_kind: "image".to_owned(),
                source_post_id: Some("old-official-post".to_owned()),
                source_image_url: None,
                source_author_mid: Some("703007996".to_owned()),
                source_fingerprint: Some("old-fingerprint".to_owned()),
                source_identity: Some("image:old-official-post:0".to_owned()),
                source_published_at: Some(now - Duration::days(1)),
                confidence: 0.95,
            })
            .await
            .expect("old group schedule");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: vec![LlmEvent {
                action: LlmEventAction::Cancel,
                performer: "A-SOUL".to_owned(),
                aliases: vec!["A-SOUL".to_owned()],
                participants,
                room_url: None,
                room_owner: None,
                room_owner_mid: None,
                title: "A-SOUL游戏室".to_owned(),
                start_at: Some(start_at),
                end_at: None,
                confidence: 0.97,
            }],
        });
        let service = AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer)
            .expect("service");
        let post = DynamicPost {
            id: "new-official-cancel-post".to_owned(),
            author_mid: "703007996".to_owned(),
            author_name: "A-SOUL_Official".to_owned(),
            published_at: now,
            text: "原定20:00的团播改为电台".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/new-official-cancel-post".to_owned(),
            raw_kind: "dynamic".to_owned(),
            reserve: None,
        };
        let config = LlmConfig {
            base_url: "https://fixture.invalid/v1".to_owned(),
            api_key: String::new(),
            model: "fixture-model".to_owned(),
            prompt_version: "fixture-v1".to_owned(),
        };
        let mut cache = HashMap::new();
        let stats = service
            .process_source_posts(
                "703007996",
                &members,
                &[post],
                &AppSettings::default(),
                Some(&config),
                &mut cache,
            )
            .await
            .expect("process cancellation post");

        assert_eq!(stats.cancelled_schedules, 1);
        assert!(store.get_schedule(schedule.id).await.is_err());
    }

    #[tokio::test]
    async fn reserved_post_does_not_run_model_for_cancellation_text() {
        let store = SqliteStore::in_memory().await.expect("db");
        let streamer = store
            .add_streamer_subscription(&subscription("100", "甲"))
            .await
            .expect("streamer");
        let published_at = Utc::now();
        let (old_schedule, _) = store
            .upsert_schedule(&NewSchedule {
                streamer_id: streamer.id,
                participants: Vec::new(),
                title: "【突击】旧场".to_owned(),
                start_at: published_at + Duration::days(1),
                end_at: None,
                room_url: streamer.live_url.clone(),
                room_owner_mid: Some(streamer.mid.clone()),
                room_owner_name: Some(streamer.name.clone()),
                source_kind: "reserve".to_owned(),
                source_post_id: Some("old-surprise-post".to_owned()),
                source_image_url: None,
                source_author_mid: Some("100".to_owned()),
                source_fingerprint: Some("old-surprise-fingerprint".to_owned()),
                source_identity: Some("reserve:old-surprise-post".to_owned()),
                source_published_at: None,
                confidence: 1.0,
            })
            .await
            .expect("old schedule");
        let (old_song, _) = store
            .upsert_schedule(&NewSchedule {
                streamer_id: streamer.id,
                participants: Vec::new(),
                title: "歌回".to_owned(),
                start_at: published_at + Duration::days(1) + Duration::hours(1),
                end_at: None,
                room_url: streamer.live_url.clone(),
                room_owner_mid: Some(streamer.mid.clone()),
                room_owner_name: Some(streamer.name.clone()),
                source_kind: "text".to_owned(),
                source_post_id: Some("old-song-post".to_owned()),
                source_image_url: None,
                source_author_mid: Some("100".to_owned()),
                source_fingerprint: Some("old-song-fingerprint".to_owned()),
                source_identity: Some("text:old-song-post:1".to_owned()),
                source_published_at: None,
                confidence: 0.95,
            })
            .await
            .expect("old song");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: vec![LlmEvent {
                action: LlmEventAction::Cancel,
                performer: "甲".to_owned(),
                aliases: Vec::new(),
                participants: Vec::new(),
                room_url: None,
                room_owner: None,
                room_owner_mid: None,
                title: "歌回和突击".to_owned(),
                start_at: None,
                end_at: None,
                confidence: 0.97,
            }],
        });
        let service =
            AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer.clone())
                .expect("service");
        let post = DynamicPost {
            id: "current-post".to_owned(),
            author_mid: "100".to_owned(),
            author_name: "甲".to_owned(),
            published_at,
            text: "周三的歌回和突击往后放一下，咱们先电台见面".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/current-post".to_owned(),
            raw_kind: "DYNAMIC_TYPE_DRAW".to_owned(),
            reserve: Some(ReserveCard {
                title: "直播预约：【突击】电台电台！".to_owned(),
                description: "明天 19:00 直播".to_owned(),
                room_id: Some("22637261".to_owned()),
                jump_url: None,
                stype: Some(2),
            }),
        };
        let config = LlmConfig {
            base_url: "https://fixture.invalid/v1".to_owned(),
            api_key: String::new(),
            model: "fixture-model".to_owned(),
            prompt_version: "fixture-v1".to_owned(),
        };
        let mut cache = HashMap::new();
        let stats = service
            .process_source_posts(
                "100",
                std::slice::from_ref(&streamer),
                &[post],
                &AppSettings::default(),
                Some(&config),
                &mut cache,
            )
            .await
            .expect("process");

        assert_eq!(stats.new_schedules, 1);
        assert_eq!(stats.cancelled_schedules, 0);
        assert_eq!(analyzer.text_calls.load(Ordering::SeqCst), 0);
        assert!(store.get_schedule(old_schedule.id).await.is_ok());
        assert!(store.get_schedule(old_song.id).await.is_ok());
        let remaining = store.list_all_schedules().await.expect("remaining");
        assert_eq!(remaining.len(), 3);
        assert!(remaining.iter().any(|schedule| {
            schedule.source_post_id.as_deref() == Some("current-post")
                && schedule.source_kind == "reserve"
                && schedule.title == "【突击】电台电台！"
        }));
    }

    #[tokio::test]
    async fn group_dedupe_prefers_and_preserves_manual_schedule() {
        let store = SqliteStore::in_memory().await.expect("db");
        let first = store
            .add_streamer_subscription(&subscription("301", "团播甲"))
            .await
            .expect("first");
        let second = store
            .add_streamer_subscription(&subscription("302", "团播乙"))
            .await
            .expect("second");
        let service = AppService::new(store.clone(), RuntimeSecrets::default()).expect("service");
        let start = Utc::now() + Duration::days(1);
        let participants = vec!["团播甲".to_owned(), "团播乙".to_owned()];
        let (manual, _) = store
            .upsert_schedule(&NewSchedule {
                streamer_id: first.id,
                participants: participants.clone(),
                title: "手工锁定团播".to_owned(),
                start_at: start,
                end_at: Some(start + Duration::hours(2)),
                room_url: Some("https://live.bilibili.com/12345".to_owned()),
                room_owner_mid: Some(first.mid.clone()),
                room_owner_name: Some(first.name.clone()),
                source_kind: "manual".to_owned(),
                source_post_id: None,
                source_image_url: None,
                source_author_mid: None,
                source_fingerprint: None,
                source_identity: None,
                source_published_at: None,
                confidence: 1.0,
            })
            .await
            .expect("manual schedule");
        store
            .update_schedule(
                manual.id,
                &UpdateSchedule {
                    title: Some("手工锁定团播".to_owned()),
                    start_at: None,
                    end_at: None,
                    room_url: None,
                },
            )
            .await
            .expect("lock manual schedule");
        let (automatic, _) = store
            .upsert_schedule(&NewSchedule {
                streamer_id: second.id,
                participants,
                title: "自动识别团播".to_owned(),
                start_at: start + Duration::minutes(5),
                end_at: Some(start + Duration::hours(2)),
                room_url: Some("https://live.bilibili.com/12345".to_owned()),
                room_owner_mid: Some(first.mid.clone()),
                room_owner_name: Some(first.name.clone()),
                source_kind: "text".to_owned(),
                source_post_id: Some("group-dedupe-post".to_owned()),
                source_image_url: None,
                source_author_mid: Some(first.mid.clone()),
                source_fingerprint: Some("group-dedupe-fingerprint".to_owned()),
                source_identity: Some("text:group-dedupe-post".to_owned()),
                source_published_at: Some(Utc::now()),
                confidence: 0.95,
            })
            .await
            .expect("automatic schedule");

        assert_eq!(service.dedupe_group_schedules().await.expect("dedupe"), 1);
        assert!(
            store
                .get_schedule(manual.id)
                .await
                .expect("manual remains")
                .manual_locked
        );
        assert!(store.get_schedule(automatic.id).await.is_err());
    }

    #[test]
    fn cancellation_protects_manual_and_newer_republished_schedules() {
        let now = Utc::now();
        let mut schedule = Schedule {
            id: 1,
            streamer_id: 1,
            streamer_name: "甲".to_owned(),
            streamer_avatar: String::new(),
            participants: Vec::new(),
            title: "突击".to_owned(),
            start_at: now + Duration::days(1),
            end_at: None,
            room_url: None,
            room_owner_mid: None,
            room_owner_name: None,
            source_kind: "text".to_owned(),
            source_post_id: Some("old-post".to_owned()),
            source_image_url: None,
            source_author_mid: Some("1".to_owned()),
            source_fingerprint: Some("fingerprint".to_owned()),
            source_identity: Some("text:old-post:1".to_owned()),
            source_published_at: Some(now - Duration::minutes(1)),
            weekly_rule_id: None,
            weekly_occurrence_date: None,
            confidence: 0.95,
            manual_locked: false,
            source_changed: false,
            cancelled: false,
            revision: 1,
            created_at: now,
            updated_at: now,
        };
        assert!(cancellation_candidate_is_eligible(
            &schedule,
            "cancel-post",
            now
        ));
        schedule.source_published_at = Some(now + Duration::minutes(1));
        assert!(!cancellation_candidate_is_eligible(
            &schedule,
            "cancel-post",
            now
        ));
        schedule.source_published_at = Some(now);
        schedule.source_post_id = Some("cancel-post".to_owned());
        assert!(!cancellation_candidate_is_eligible(
            &schedule,
            "cancel-post",
            now
        ));
        schedule.source_post_id = Some("old-post".to_owned());
        schedule.manual_locked = true;
        assert!(!cancellation_candidate_is_eligible(
            &schedule,
            "cancel-post",
            now
        ));
    }

    #[test]
    fn provenance_cancellation_requires_explicit_unique_matching_group_identity() {
        let now = Utc::now();
        let schedule = Schedule {
            id: 1,
            streamer_id: 1,
            streamer_name: "甲".to_owned(),
            streamer_avatar: String::new(),
            participants: vec!["甲".to_owned(), "乙".to_owned()],
            title: "旧节目名".to_owned(),
            start_at: now,
            end_at: None,
            room_url: None,
            room_owner_mid: None,
            room_owner_name: None,
            source_kind: "image".to_owned(),
            source_post_id: Some("old-post".to_owned()),
            source_image_url: None,
            source_author_mid: Some("official".to_owned()),
            source_fingerprint: Some("fingerprint".to_owned()),
            source_identity: Some("image:old-post:0".to_owned()),
            source_published_at: Some(now - Duration::hours(1)),
            weekly_rule_id: None,
            weekly_occurrence_date: None,
            confidence: 0.95,
            manual_locked: false,
            source_changed: false,
            cancelled: false,
            revision: 1,
            created_at: now,
            updated_at: now,
        };
        let event = LlmEvent {
            action: LlmEventAction::Cancel,
            performer: "甲、乙".to_owned(),
            aliases: Vec::new(),
            participants: vec!["乙".to_owned(), "甲".to_owned()],
            room_url: None,
            room_owner: None,
            room_owner_mid: None,
            title: "新公告里的节目名".to_owned(),
            start_at: Some(now),
            end_at: None,
            confidence: 0.95,
        };

        assert_eq!(
            select_provenance_cancellation_candidates(
                std::slice::from_ref(&schedule),
                &event,
                "official"
            )
            .len(),
            1
        );
        assert!(select_provenance_cancellation_candidates(
            std::slice::from_ref(&schedule),
            &event,
            "different-official"
        )
        .is_empty());

        let mut no_time = event.clone();
        no_time.start_at = None;
        assert!(select_provenance_cancellation_candidates(
            std::slice::from_ref(&schedule),
            &no_time,
            "official"
        )
        .is_empty());

        let mut different_participants = schedule.clone();
        different_participants.participants = vec!["甲".to_owned(), "丙".to_owned()];
        assert!(select_provenance_cancellation_candidates(
            &[different_participants],
            &event,
            "official"
        )
        .is_empty());

        let mut duplicate = schedule.clone();
        duplicate.id = 2;
        assert!(select_provenance_cancellation_candidates(
            &[schedule, duplicate],
            &event,
            "official"
        )
        .is_empty());
    }

    #[tokio::test]
    async fn shared_official_image_calls_model_once() {
        let store = SqliteStore::in_memory().await.expect("db");
        let first = store
            .add_streamer_subscription(&subscription("100", "甲"))
            .await
            .expect("first");
        let second = store
            .add_streamer_subscription(&subscription("200", "乙"))
            .await
            .expect("second");
        store
            .add_linked_account(first.id, "900", "官方周表", "")
            .await
            .expect("link first");
        store
            .add_linked_account(second.id, "900", "官方周表", "")
            .await
            .expect("link second");
        let targets = store.list_streamers().await.expect("targets");
        let now = Utc::now();
        let events = vec![
            LlmEvent {
                action: LlmEventAction::Schedule,
                performer: "甲".to_owned(),
                aliases: vec![],
                participants: Vec::new(),
                room_url: None,
                room_owner: None,
                room_owner_mid: None,
                title: "甲直播".to_owned(),
                start_at: Some(now + Duration::days(1)),
                end_at: None,
                confidence: 0.95,
            },
            LlmEvent {
                action: LlmEventAction::Schedule,
                performer: "乙".to_owned(),
                aliases: vec![],
                participants: Vec::new(),
                room_url: None,
                room_owner: None,
                room_owner_mid: None,
                title: "乙直播".to_owned(),
                start_at: Some(now + Duration::days(1) + Duration::hours(1)),
                end_at: None,
                confidence: 0.95,
            },
        ];
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events,
            text_events: Vec::new(),
        });
        let service =
            AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer.clone())
                .expect("service");
        let post = DynamicPost {
            id: "post-shared".to_owned(),
            author_mid: "900".to_owned(),
            author_name: "官方周表".to_owned(),
            published_at: now,
            text: "本周日程".to_owned(),
            images: vec!["https://i0.hdslb.com/bfs/test.jpg".to_owned()],
            source_url: "https://t.bilibili.com/post-shared".to_owned(),
            raw_kind: "DYNAMIC_TYPE_DRAW".to_owned(),
            reserve: None,
        };
        let settings = AppSettings {
            llm_model: "mock-vision".to_owned(),
            ..Default::default()
        };
        let config = LlmConfig {
            base_url: "https://example.com/v1".to_owned(),
            api_key: String::new(),
            model: "mock-vision".to_owned(),
            prompt_version: "v1".to_owned(),
        };
        let mut cache = HashMap::new();
        let stats = service
            .process_source_posts(
                "900",
                &targets,
                std::slice::from_ref(&post),
                &settings,
                Some(&config),
                &mut cache,
            )
            .await
            .expect("process");
        assert_eq!(analyzer.calls.load(Ordering::SeqCst), 1);
        assert_eq!(analyzer.text_calls.load(Ordering::SeqCst), 0);
        assert_eq!(stats.llm_calls, 1);
        assert_eq!(stats.new_schedules, 2);
        let schedules = store
            .list_schedules(now - Duration::hours(1), now + Duration::days(3), false)
            .await
            .expect("schedules");
        assert_eq!(schedules.len(), 2);
        let raw_event: Value = serde_json::json!({"ok": true});
        assert!(raw_event.is_object());
    }

    #[tokio::test]
    async fn official_text_post_splits_multiple_performers() {
        let store = SqliteStore::in_memory().await.expect("db");
        let first = store
            .add_streamer_subscription(&subscription("100", "甲酱"))
            .await
            .expect("first");
        let second = store
            .add_streamer_subscription(&subscription("200", "乙酱"))
            .await
            .expect("second");
        store
            .add_linked_account(first.id, "900", "官方周表", "")
            .await
            .expect("link first");
        store
            .add_linked_account(second.id, "900", "官方周表", "")
            .await
            .expect("link second");
        let targets = store.list_streamers().await.expect("targets");
        let now = Utc::now();
        let text_events = vec![
            LlmEvent {
                action: LlmEventAction::Schedule,
                performer: "甲酱".to_owned(),
                aliases: Vec::new(),
                participants: Vec::new(),
                room_url: None,
                room_owner: None,
                room_owner_mid: None,
                title: "杂谈".to_owned(),
                start_at: Some(now + Duration::days(1)),
                end_at: None,
                confidence: 0.95,
            },
            LlmEvent {
                action: LlmEventAction::Schedule,
                performer: "乙酱".to_owned(),
                aliases: Vec::new(),
                participants: Vec::new(),
                room_url: None,
                room_owner: None,
                room_owner_mid: None,
                title: "游戏".to_owned(),
                start_at: Some(now + Duration::days(2)),
                end_at: None,
                confidence: 0.95,
            },
        ];
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events,
        });
        let service =
            AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer.clone())
                .expect("service");
        let offset = FixedOffset::east_opt(8 * 3600).expect("offset");
        let today = now.with_timezone(&offset).date_naive();
        let text = format!(
            "本周日程\n{}\n甲酱 20:00 直播杂谈\n{}\n乙酱 21:00 直播游戏",
            (today + Duration::days(1)).format("%m月%d日"),
            (today + Duration::days(2)).format("%m月%d日")
        );
        let post = DynamicPost {
            id: "post-official-text".to_owned(),
            author_mid: "900".to_owned(),
            author_name: "官方周表".to_owned(),
            published_at: now,
            text,
            images: Vec::new(),
            source_url: "https://t.bilibili.com/post-official-text".to_owned(),
            raw_kind: "DYNAMIC_TYPE_WORD".to_owned(),
            reserve: None,
        };
        let mut cache = HashMap::new();
        let settings = AppSettings {
            llm_model: "mock-text".to_owned(),
            ..Default::default()
        };
        let config = LlmConfig {
            base_url: "https://example.com/v1".to_owned(),
            api_key: String::new(),
            model: "mock-text".to_owned(),
            prompt_version: "v1".to_owned(),
        };
        let stats = service
            .process_source_posts(
                "900",
                &targets,
                std::slice::from_ref(&post),
                &settings,
                Some(&config),
                &mut cache,
            )
            .await
            .expect("process");
        assert_eq!(stats.new_schedules, 2);
        assert_eq!(analyzer.text_calls.load(Ordering::SeqCst), 1);
        let schedules = store
            .list_schedules(now - Duration::hours(1), now + Duration::days(4), false)
            .await
            .expect("schedules");
        assert_eq!(schedules.len(), 2);
        assert_ne!(schedules[0].streamer_id, schedules[1].streamer_id);
        assert!(schedules
            .iter()
            .any(|schedule| schedule.streamer_name == "甲酱"));
        assert!(schedules
            .iter()
            .any(|schedule| schedule.streamer_name == "乙酱"));
        assert!(schedules.iter().any(|schedule| schedule.title == "杂谈"));
        assert!(schedules.iter().any(|schedule| schedule.title == "游戏"));
        let mut second_cache = HashMap::new();
        let second_stats = service
            .process_source_posts(
                "900",
                &targets,
                std::slice::from_ref(&post),
                &settings,
                Some(&config),
                &mut second_cache,
            )
            .await
            .expect("cached process");
        assert_eq!(second_stats.llm_calls, 0);
        assert_eq!(second_stats.llm_cache_hits, 0);
        assert!(second_stats.analysis_outcomes.is_empty());
        let unchanged = store.list_all_schedules().await.expect("unchanged");
        assert_eq!(unchanged.len(), schedules.len());
        for before in schedules {
            let after = unchanged
                .iter()
                .find(|row| row.id == before.id)
                .expect("same id");
            assert_eq!(after.start_at, before.start_at);
            assert_eq!(after.revision, before.revision);
        }
    }

    #[tokio::test]
    async fn shared_official_source_fills_new_target_without_reprocessing_old_one() {
        let store = SqliteStore::in_memory().await.expect("db");
        let mut first_sub = subscription("672342685", "乃琳Queen");
        first_sub.aliases = Some(vec!["乃琳".to_owned()]);
        let first = store
            .add_streamer_subscription(&first_sub)
            .await
            .expect("first");
        let mut second_sub = subscription("672328094", "嘉然今天吃什么");
        second_sub.aliases = Some(vec!["嘉然".to_owned()]);
        let second = store
            .add_streamer_subscription(&second_sub)
            .await
            .expect("second");
        let now = Utc::now();
        let text_events = vec![
            LlmEvent {
                action: LlmEventAction::Schedule,
                performer: "乃琳".to_owned(),
                aliases: Vec::new(),
                participants: Vec::new(),
                room_url: None,
                room_owner: None,
                room_owner_mid: None,
                title: "乃琳电台".to_owned(),
                start_at: Some(now + Duration::hours(2)),
                end_at: None,
                confidence: 0.95,
            },
            LlmEvent {
                action: LlmEventAction::Schedule,
                performer: "嘉然".to_owned(),
                aliases: Vec::new(),
                participants: Vec::new(),
                room_url: None,
                room_owner: None,
                room_owner_mid: None,
                title: "嘉然游戏".to_owned(),
                start_at: Some(now + Duration::hours(3)),
                end_at: None,
                confidence: 0.95,
            },
        ];
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events,
        });
        let service =
            AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer.clone())
                .expect("service");
        let settings = AppSettings {
            llm_model: "mock-text".to_owned(),
            ..Default::default()
        };
        let config = LlmConfig {
            base_url: "https://example.com/v1".to_owned(),
            api_key: String::new(),
            model: "mock-text".to_owned(),
            prompt_version: "v1".to_owned(),
        };
        let post = DynamicPost {
            id: "post-shared-official".to_owned(),
            author_mid: "900".to_owned(),
            author_name: "官方周表".to_owned(),
            published_at: now,
            text: "今晚乃琳和嘉然都有直播".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/post-shared-official".to_owned(),
            raw_kind: "DYNAMIC_TYPE_WORD".to_owned(),
            reserve: None,
        };

        // 生产环境里 text_analyses 缓存的是模型原样输出的 snake_case JSON；
        // 这里按同样格式预置缓存，避免测试用 camelCase 序列化造成的假失败。
        let prompt_version = format!("{}-text-v9", config.prompt_version);
        let digest = text_digest(post.text.trim());
        let cache_key = analysis_cache_key(&post.id, &digest, &config.model, &prompt_version);
        let text_raw = serde_json::json!([
            {
                "action": "schedule",
                "performer": "乃琳",
                "title": "乃琳电台",
                "start_at": (now + Duration::hours(2)).to_rfc3339(),
                "end_at": serde_json::Value::Null,
                "confidence": 0.95,
            },
            {
                "action": "schedule",
                "performer": "嘉然",
                "title": "嘉然游戏",
                "start_at": (now + Duration::hours(3)).to_rfc3339(),
                "end_at": serde_json::Value::Null,
                "confidence": 0.95,
            }
        ]);
        store
            .save_text_analysis(
                &cache_key,
                &post.id,
                &digest,
                &config.model,
                &prompt_version,
                &text_raw,
            )
            .await
            .expect("seed text cache");

        // 先只刷新乃琳，官号同一条动态只为她建一场日程。
        let first_stats = service
            .process_source_posts(
                "900",
                std::slice::from_ref(&first),
                std::slice::from_ref(&post),
                &settings,
                Some(&config),
                &mut HashMap::new(),
            )
            .await
            .expect("first process");
        assert_eq!(first_stats.new_schedules, 1);
        assert_eq!(first_stats.llm_calls, 0);
        assert_eq!(first_stats.llm_cache_hits, 1);
        let before = store
            .list_all_schedules()
            .await
            .expect("schedules after first")
            .into_iter()
            .find(|schedule| schedule.streamer_id == first.id)
            .expect("first schedule");

        // 嘉然加入后，只想给嘉然补一场：乃琳不重跑、日程不动，分析结果也只记到嘉然。
        let second_stats = service
            .process_source_posts(
                "900",
                &[first.clone(), second.clone()],
                std::slice::from_ref(&post),
                &settings,
                Some(&config),
                &mut HashMap::new(),
            )
            .await
            .expect("second process");
        assert_eq!(second_stats.new_schedules, 1);
        assert_eq!(second_stats.llm_calls, 0);
        assert_eq!(second_stats.llm_cache_hits, 1);
        let outcomes = second_stats
            .analysis_outcomes
            .get(&second.id)
            .expect("second analyzed");
        assert!(outcomes.values().all(Option::is_none));
        assert!(!second_stats.analysis_outcomes.contains_key(&first.id));

        let after = store
            .get_schedule(before.id)
            .await
            .expect("first schedule kept");
        assert_eq!(after.start_at, before.start_at);
        assert_eq!(after.revision, before.revision);
        let all = store
            .list_all_schedules()
            .await
            .expect("schedules after second");
        assert_eq!(all.len(), 2);
        assert!(all.iter().any(|schedule| schedule.streamer_id == second.id));
        assert_eq!(analyzer.text_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn schedules_within_ten_minutes_merge_sources() {
        let store = SqliteStore::in_memory().await.expect("db");
        store
            .add_streamer_subscription(&subscription("300", "丙"))
            .await
            .expect("streamer");
        let targets = store.list_streamers().await.expect("targets");
        let target = targets.first().expect("target");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: Vec::new(),
        });
        let service = AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer)
            .expect("service");
        let now = Utc::now();
        let start = now + Duration::days(1);
        let post_a = DynamicPost {
            id: "post-a".to_owned(),
            author_mid: "300".to_owned(),
            author_name: "丙".to_owned(),
            published_at: now,
            text: "10月30日 20:00 直播".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/post-a".to_owned(),
            raw_kind: "DYNAMIC_TYPE_WORD".to_owned(),
            reserve: None,
        };
        let post_b = DynamicPost {
            id: "post-b".to_owned(),
            published_at: now + Duration::minutes(1),
            ..post_a.clone()
        };
        let schedule_a = ParsedSchedule {
            title: "周五杂谈".to_owned(),
            start_at: start,
            end_at: None,
            confidence: 0.9,
        };
        let schedule_b = ParsedSchedule {
            title: "周五杂谈回".to_owned(),
            start_at: start + Duration::minutes(5),
            end_at: None,
            confidence: 0.9,
        };
        assert!(service
            .upsert_candidate(
                target,
                &schedule_a,
                "text",
                &post_a,
                "",
                "text:post-a",
                "fp-a",
                None,
                None,
                None,
                &[],
            )
            .await
            .expect("upsert candidate"));
        assert!(!service
            .upsert_candidate(
                target,
                &schedule_b,
                "text",
                &post_b,
                "",
                "text:post-b",
                "fp-b",
                None,
                None,
                None,
                &[],
            )
            .await
            .expect("upsert candidate"));
        let schedules = store
            .list_schedules(now, now + Duration::days(3), false)
            .await
            .expect("schedules");
        assert_eq!(schedules.len(), 1);
        assert_eq!(schedules[0].title, "周五杂谈回");
    }

    #[test]
    fn title_reuse_requires_same_weekday_and_close_start_time() {
        let china = FixedOffset::east_opt(8 * 3600).expect("offset");
        let base = china
            .with_ymd_and_hms(2026, 11, 5, 21, 0, 0)
            .single()
            .expect("date")
            .with_timezone(&Utc);
        assert!(same_recurring_slot(base + Duration::days(7), base));
        assert!(same_recurring_slot(
            base + Duration::days(7) + Duration::minutes(20),
            base
        ));
        assert!(!same_recurring_slot(
            base + Duration::days(7) + Duration::hours(2),
            base
        ));
        assert!(!same_recurring_slot(base + Duration::days(1), base));
        assert!(schedule_title_is_placeholder("（未提供主题）"));
        assert!(!schedule_title_is_placeholder("周五杂谈"));
    }

    #[tokio::test]
    async fn missing_title_reuses_previous_matching_schedule() {
        let store = SqliteStore::in_memory().await.expect("db");
        let streamer = store
            .add_streamer_subscription(&subscription("500", "戊"))
            .await
            .expect("streamer");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: Vec::new(),
        });
        let service = AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer)
            .expect("service");
        let now = Utc::now();
        let target_start = now + Duration::days(9);
        let previous_start = target_start - Duration::days(7);
        let previous_post = DynamicPost {
            id: "previous-theme".to_owned(),
            author_mid: streamer.mid.clone(),
            author_name: streamer.name.clone(),
            published_at: now,
            text: "下周同一时间".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/previous-theme".to_owned(),
            raw_kind: "DYNAMIC_TYPE_WORD".to_owned(),
            reserve: None,
        };
        let previous = ParsedSchedule {
            title: "固定歌回".to_owned(),
            start_at: previous_start,
            end_at: None,
            confidence: 0.9,
        };
        assert!(service
            .upsert_candidate(
                &streamer,
                &previous,
                "text",
                &previous_post,
                "",
                "text:previous-theme",
                "previous-theme-fingerprint",
                None,
                None,
                None,
                &[],
            )
            .await
            .expect("upsert candidate"));

        let current_post = DynamicPost {
            id: "missing-theme".to_owned(),
            published_at: now + Duration::minutes(1),
            ..previous_post.clone()
        };
        let current = ParsedSchedule {
            title: "未提供主题".to_owned(),
            start_at: target_start,
            end_at: None,
            confidence: 0.9,
        };
        assert!(service
            .upsert_candidate(
                &streamer,
                &current,
                "text",
                &current_post,
                "",
                "text:missing-theme",
                "missing-theme-fingerprint",
                None,
                None,
                None,
                &[],
            )
            .await
            .expect("upsert candidate"));

        let schedules = store.list_all_schedules().await.expect("schedules");
        let reused = schedules
            .iter()
            .find(|schedule| schedule.start_at == target_start)
            .expect("reused schedule");
        assert_eq!(reused.title, "固定歌回");
    }

    #[tokio::test]
    async fn missing_title_reuses_previous_matching_live_session() {
        let store = SqliteStore::in_memory().await.expect("db");
        let streamer = store
            .add_streamer_subscription(&subscription("600", "己"))
            .await
            .expect("streamer");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: Vec::new(),
        });
        let service = AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer)
            .expect("service");
        let now = Utc::now();
        let target_start = now + Duration::days(2);
        let previous_start = target_start - Duration::days(7);
        store
            .ensure_live_session(
                streamer.id,
                "600",
                &streamer.name,
                "上周歌回",
                None,
                previous_start,
                now,
            )
            .await
            .expect("live session");

        let post = DynamicPost {
            id: "live-session-theme".to_owned(),
            author_mid: streamer.mid.clone(),
            author_name: streamer.name.clone(),
            published_at: now,
            text: "21:00 直播".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/live-session-theme".to_owned(),
            raw_kind: "DYNAMIC_TYPE_WORD".to_owned(),
            reserve: None,
        };
        let schedule = ParsedSchedule {
            title: "直播".to_owned(),
            start_at: target_start,
            end_at: None,
            confidence: 0.9,
        };
        assert!(service
            .upsert_candidate(
                &streamer,
                &schedule,
                "text",
                &post,
                "",
                "text:live-session-theme",
                "live-session-theme-fingerprint",
                None,
                None,
                None,
                &[],
            )
            .await
            .expect("upsert candidate"));

        let schedules = store.list_all_schedules().await.expect("schedules");
        assert_eq!(schedules.len(), 1);
        assert_eq!(schedules[0].title, "上周歌回");
    }

    #[tokio::test]
    async fn video_reservation_is_skipped_and_removes_stale_reserve_schedule() {
        let store = SqliteStore::in_memory().await.expect("db");
        let streamer = store
            .add_streamer_subscription(&subscription("100", "甲"))
            .await
            .expect("streamer");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: Vec::new(),
        });
        let service = AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer)
            .expect("service");
        let now = Utc::now();
        let post = DynamicPost {
            id: "video-reserve-post".to_owned(),
            author_mid: streamer.mid.clone(),
            author_name: streamer.name.clone(),
            published_at: now,
            text: "视频更新预告".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/video-reserve-post".to_owned(),
            raw_kind: "DYNAMIC_TYPE_DRAW".to_owned(),
            reserve: Some(ReserveCard {
                title: "视频预约：雨爱".to_owned(),
                description: "预计明天 17:20发布".to_owned(),
                room_id: Some("5848306".to_owned()),
                jump_url: Some("https://www.bilibili.com/video/BV1dBxA6PEcw/".to_owned()),
                stype: Some(1),
            }),
        };
        let stale_schedule = ParsedSchedule {
            title: post.reserve.as_ref().expect("reserve").title.clone(),
            start_at: now + Duration::days(1) + Duration::hours(9),
            end_at: None,
            confidence: 1.0,
        };
        assert!(service
            .upsert_candidate(
                &streamer,
                &stale_schedule,
                "reserve",
                &post,
                "editor",
                "reserve:video-reserve-post",
                "stale-video-fingerprint",
                None,
                None,
                None,
                &[],
            )
            .await
            .expect("upsert candidate"));

        let mut cache = HashMap::new();
        let stats = service
            .process_source_posts(
                "100",
                std::slice::from_ref(&streamer),
                &[post],
                &AppSettings::default(),
                None,
                &mut cache,
            )
            .await
            .expect("process");

        assert_eq!(stats.new_schedules, 0);
        assert_eq!(stats.cancelled_schedules, 1);
        assert!(store
            .list_all_schedules()
            .await
            .expect("schedules")
            .is_empty());
    }

    #[tokio::test]
    async fn reserved_dynamics_skip_models_and_remove_stale_model_schedules() {
        let store = SqliteStore::in_memory().await.expect("db");
        let streamer = store
            .add_streamer_subscription(&subscription("100", "甲"))
            .await
            .expect("streamer");
        let now = Utc::now();
        let text_post = DynamicPost {
            id: "reserved-text-post".to_owned(),
            author_mid: streamer.mid.clone(),
            author_name: streamer.name.clone(),
            published_at: now,
            text: "明晚电台见".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/reserved-text-post".to_owned(),
            raw_kind: "DYNAMIC_TYPE_WORD".to_owned(),
            reserve: Some(ReserveCard {
                title: "直播预约：【突击】电台电台！".to_owned(),
                description: "明天 19:00 直播".to_owned(),
                room_id: Some("22637261".to_owned()),
                jump_url: None,
                stype: Some(2),
            }),
        };
        let image_post = DynamicPost {
            id: "reserved-image-post".to_owned(),
            author_mid: streamer.mid.clone(),
            author_name: streamer.name.clone(),
            published_at: now,
            text: "图片里也有安排".to_owned(),
            images: vec!["https://i0.hdslb.com/test-reserved-calendar.png".to_owned()],
            source_url: "https://t.bilibili.com/reserved-image-post".to_owned(),
            raw_kind: "DYNAMIC_TYPE_DRAW".to_owned(),
            reserve: Some(ReserveCard {
                title: "直播预约：周末杂谈".to_owned(),
                description: "后天 20:00 直播".to_owned(),
                room_id: Some("22637261".to_owned()),
                jump_url: None,
                stype: Some(2),
            }),
        };
        let first_reservation = parse_reserve_schedule(
            text_post.reserve.as_ref().expect("reserve"),
            text_post.published_at,
            now,
        )
        .expect("reservation schedule");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: vec![LlmEvent {
                action: LlmEventAction::Schedule,
                performer: "甲".to_owned(),
                aliases: Vec::new(),
                participants: Vec::new(),
                room_url: None,
                room_owner: None,
                room_owner_mid: None,
                title: "图片日程".to_owned(),
                start_at: Some(now + Duration::days(2)),
                end_at: None,
                confidence: 0.95,
            }],
            text_events: vec![LlmEvent {
                action: LlmEventAction::Schedule,
                performer: "甲".to_owned(),
                aliases: Vec::new(),
                participants: Vec::new(),
                room_url: None,
                room_owner: None,
                room_owner_mid: None,
                title: "文字日程".to_owned(),
                start_at: Some(first_reservation.start_at),
                end_at: None,
                confidence: 0.95,
            }],
        });
        let service =
            AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer.clone())
                .expect("service");
        let stale_post = DynamicPost {
            reserve: None,
            ..text_post.clone()
        };
        let stale_text = ParsedSchedule {
            title: "旧文字日程".to_owned(),
            start_at: first_reservation.start_at,
            end_at: None,
            confidence: 0.95,
        };
        assert!(service
            .upsert_candidate(
                &streamer,
                &stale_text,
                "text",
                &stale_post,
                "editor",
                "text:reserved-text-post:0",
                "old-text-fingerprint",
                None,
                None,
                None,
                &[],
            )
            .await
            .expect("upsert candidate"));

        let config = LlmConfig {
            base_url: "https://fixture.invalid/v1".to_owned(),
            api_key: String::new(),
            model: "fixture-model".to_owned(),
            prompt_version: "fixture-v1".to_owned(),
        };
        let mut cache = HashMap::new();
        let stats = service
            .process_source_posts(
                "100",
                std::slice::from_ref(&streamer),
                &[text_post, image_post],
                &AppSettings::default(),
                Some(&config),
                &mut cache,
            )
            .await
            .expect("process");

        assert_eq!(stats.llm_calls, 0);
        assert_eq!(analyzer.calls.load(Ordering::SeqCst), 0);
        assert_eq!(analyzer.text_calls.load(Ordering::SeqCst), 0);
        assert_eq!(stats.new_schedules, 2);
        assert_eq!(stats.cancelled_schedules, 1);
        let schedules = store
            .list_schedules(now - Duration::hours(1), now + Duration::days(4), false)
            .await
            .expect("schedules");
        assert_eq!(schedules.len(), 2);
        assert!(schedules
            .iter()
            .all(|schedule| schedule.source_kind == "reserve"));
        assert!(schedules
            .iter()
            .all(|schedule| schedule.title != "旧文字日程"));
    }

    #[tokio::test]
    async fn llm_schedule_does_not_override_reservation_title() {
        let store = SqliteStore::in_memory().await.expect("db");
        let streamer = store
            .add_streamer_subscription(&subscription("100", "甲"))
            .await
            .expect("streamer");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: Vec::new(),
        });
        let service = AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer)
            .expect("service");
        let now = Utc::now();
        let post = DynamicPost {
            id: "reserve-post".to_owned(),
            author_mid: streamer.mid.clone(),
            author_name: streamer.name.clone(),
            published_at: now,
            text: "明晚电台见".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/reserve-post".to_owned(),
            raw_kind: "DYNAMIC_TYPE_DRAW".to_owned(),
            reserve: Some(ReserveCard {
                title: "直播预约：【突击】电台电台！".to_owned(),
                description: "明天 19:00 直播".to_owned(),
                room_id: Some("22637261".to_owned()),
                jump_url: None,
                stype: Some(2),
            }),
        };
        let reservation = parse_reserve_schedule(
            post.reserve.as_ref().expect("reserve"),
            post.published_at,
            now,
        )
        .expect("reservation schedule");
        assert!(service
            .upsert_candidate(
                &streamer,
                &reservation,
                "reserve",
                &post,
                "editor",
                "reserve:reserve-post",
                "reserve-fingerprint",
                None,
                None,
                None,
                &[],
            )
            .await
            .expect("upsert candidate"));

        let event = LlmEvent {
            action: LlmEventAction::Schedule,
            performer: streamer.name.clone(),
            aliases: Vec::new(),
            participants: Vec::new(),
            room_url: None,
            room_owner: None,
            room_owner_mid: None,
            title: "电台".to_owned(),
            start_at: Some(reservation.start_at),
            end_at: None,
            confidence: 0.95,
        };
        let (inserted, cancelled) = service
            .apply_llm_event(
                &streamer,
                std::slice::from_ref(&streamer),
                &event,
                "text",
                &post,
                Some(reservation.start_at),
                "editor",
                "text:reserve-post:0",
                "text-fingerprint",
            )
            .await
            .expect("apply text event");
        assert!(!inserted && !cancelled);

        let schedules = store
            .list_schedules(now, now + Duration::days(2), false)
            .await
            .expect("schedules");
        assert_eq!(schedules.len(), 1);
        assert_eq!(schedules[0].title, "【突击】电台电台！");
        assert_eq!(schedules[0].source_kind, "reserve");
    }

    fn reserved_gate_post(published_at: DateTime<Utc>, text: &str) -> DynamicPost {
        DynamicPost {
            id: "reserved-gate-post".to_owned(),
            author_mid: "100".to_owned(),
            author_name: "甲".to_owned(),
            published_at,
            text: text.to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/reserved-gate-post".to_owned(),
            raw_kind: "DYNAMIC_TYPE_WORD".to_owned(),
            reserve: Some(ReserveCard {
                title: "直播预约：小鼠,做法中: IG给我赢啊啊啊啊".to_owned(),
                description: "明天 06:00 直播".to_owned(),
                room_id: Some("22637261".to_owned()),
                jump_url: None,
                stype: Some(2),
            }),
        }
    }

    async fn process_at(
        service: &AppService,
        targets: &[Streamer],
        post: &DynamicPost,
        fetched_at: DateTime<Utc>,
        config: Option<&LlmConfig>,
    ) -> ProcessStats {
        let mut events = RefreshEventState::default();
        let mut stats = service
            .process_source_posts_with_progress(
                &post.author_mid,
                targets,
                &fetched_posts(std::slice::from_ref(post), fetched_at),
                &AppSettings::default(),
                config,
                &mut HashMap::new(),
                &mut events,
                None,
                &|_| {},
                0,
                1,
            )
            .await
            .expect("process");
        stats.cancelled_schedules += service
            .apply_pending_cancellations(&mut events)
            .await
            .expect("cancel");
        stats
    }

    #[tokio::test]
    async fn incremental_reservation_survives_midnight_and_only_updates_on_reschedule() {
        let store = SqliteStore::in_memory().await.expect("db");
        let targets = [store
            .add_streamer_subscription(&subscription("100", "甲"))
            .await
            .expect("streamer")];
        let service = AppService::new(store.clone(), RuntimeSecrets::default()).expect("service");
        let published = Utc.with_ymd_and_hms(2026, 12, 12, 3, 34, 2).unwrap();
        let read = Utc.with_ymd_and_hms(2026, 12, 12, 16, 1, 0).unwrap();
        let next_day = read + Duration::days(1);
        let mut post = reserved_gate_post(published, "下周一晚上20:30见");
        let card = post.reserve.take().expect("card");
        process_at(&service, &targets, &post, published, None).await;
        assert!(store.list_all_schedules().await.unwrap().is_empty());

        post.reserve = Some(ReserveCard {
            description: "明天 20:30 直播".to_owned(),
            ..card
        });
        let first = process_at(&service, &targets, &post, read, None).await;
        assert_eq!(first.new_schedules, 1);
        let initial = store.list_all_schedules().await.unwrap().remove(0);
        assert_eq!(
            initial.start_at,
            Utc.with_ymd_and_hms(2026, 12, 14, 12, 30, 0).unwrap()
        );

        // 重启后先读到旧的相对文案，再读到当天更新的文案。
        let service = AppService::new(store.clone(), RuntimeSecrets::default()).expect("restart");
        for description in ["明天 20:30 直播", "今天 20:30 直播", "12-14 20:30 直播"] {
            post.reserve.as_mut().unwrap().description = description.to_owned();
            let repeat = process_at(&service, &targets, &post, next_day, None).await;
            assert_eq!(repeat.new_schedules, 0);
            let current = store.get_schedule(initial.id).await.unwrap();
            assert_eq!(current.start_at, initial.start_at);
            assert_eq!(current.revision, initial.revision);
        }

        post.reserve.as_mut().unwrap().description = "今天 21:30 直播".to_owned();
        process_at(&service, &targets, &post, next_day, None).await;
        let changed = store.list_all_schedules().await.unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].id, initial.id);
        assert_eq!(changed[0].start_at, initial.start_at + Duration::hours(1));
        assert!(changed[0].revision > initial.revision);
    }

    #[derive(Default)]
    struct RetryAnalyzer {
        text_calls: AtomicUsize,
        image_calls: AtomicUsize,
    }

    impl RetryAnalyzer {
        fn attempt(calls: &AtomicUsize) -> AppResult<LlmAnalysis> {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(AppError::validation("retry"));
            }
            Ok(LlmAnalysis {
                events: Vec::new(),
                raw: json!([]),
                source_digest: "mock".to_owned(),
            })
        }
    }

    #[async_trait]
    impl ContentAnalyzer for RetryAnalyzer {
        async fn analyze_text(
            &self,
            _: &LlmConfig,
            _: &str,
            _: DateTime<Utc>,
            _: DateTime<Utc>,
        ) -> AppResult<LlmAnalysis> {
            Self::attempt(&self.text_calls)
        }

        async fn analyze_image_url(
            &self,
            _: &LlmConfig,
            _: &str,
            _: &str,
            _: DateTime<Utc>,
            _: DateTime<Utc>,
        ) -> AppResult<Option<LlmAnalysis>> {
            Self::attempt(&self.image_calls).map(Some)
        }
    }

    #[tokio::test]
    async fn incremental_analysis_retries_failures_and_reopens_edited_posts() {
        let store = SqliteStore::in_memory().await.expect("db");
        let targets = [store
            .add_streamer_subscription(&subscription("100", "甲"))
            .await
            .expect("streamer")];
        let analyzer = Arc::new(RetryAnalyzer::default());
        let service = AppService::with_analyzer(store, RuntimeSecrets::default(), analyzer.clone())
            .expect("service");
        let mut config = LlmConfig {
            base_url: "https://fixture.invalid/v1".to_owned(),
            api_key: String::new(),
            model: "fixture".to_owned(),
            prompt_version: "v1".to_owned(),
        };
        let now = Utc::now();
        let mut post = reserved_gate_post(now, "正文");
        post.reserve = None;
        process_at(&service, &targets, &post, now, None).await;
        for calls in [&analyzer.text_calls, &analyzer.image_calls] {
            let failed = process_at(&service, &targets, &post, now, Some(&config)).await;
            assert!(failed.analysis_outcomes[&targets[0].id]
                .values()
                .any(Option::is_some));
            let retried = process_at(&service, &targets, &post, now, Some(&config)).await;
            assert_eq!(retried.llm_calls, 1);
            assert!(retried.analysis_outcomes[&targets[0].id]
                .values()
                .all(Option::is_none));
            let skipped = process_at(&service, &targets, &post, now, Some(&config)).await;
            assert!(skipped.analysis_outcomes.is_empty());
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            post.text.push_str("编辑");
            process_at(&service, &targets, &post, now, Some(&config)).await;
            assert_eq!(calls.load(Ordering::SeqCst), 3);
            post.images = vec!["https://i0.hdslb.com/bfs/new.jpg".to_owned()];
        }
        config.prompt_version = "v2".to_owned();
        process_at(&service, &targets, &post, now, Some(&config)).await;
        assert_eq!(analyzer.image_calls.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn reserved_body_gate_fires_only_for_a_second_time() {
        let published = DateTime::parse_from_rfc3339("2026-11-07T18:57:00+08:00")
            .expect("published")
            .with_timezone(&Utc);
        let post = reserved_gate_post(
            published,
            "明天6:00来看IG VS geng四强战！\n从现在开始做吧😈\n*今晚20:00来杂谈🥳",
        );
        let reserve_start = parse_reserve_schedule(
            post.reserve.as_ref().expect("card"),
            post.published_at,
            published,
        )
        .expect("reservation")
        .start_at;
        assert_eq!(reserve_start.to_string(), "2026-11-07 22:00:00 UTC");
        assert!(post_text_has_extra_schedule_time(&post, reserve_start));

        // 正文只复述预约那一场时不额外调用模型。
        let same_time_only = reserved_gate_post(published, "明天6:00来看IG VS geng四强战！");
        assert!(!post_text_has_extra_schedule_time(
            &same_time_only,
            reserve_start
        ));

        // 完全没有时间点的正文也只是复述。
        let no_time = reserved_gate_post(published, "明晚电台见");
        assert!(!post_text_has_extra_schedule_time(&no_time, reserve_start));
    }

    #[tokio::test]
    async fn reserved_post_schedules_second_event_and_drops_the_duplicate() {
        let store = SqliteStore::in_memory().await.expect("db");
        let streamer = store
            .add_streamer_subscription(&subscription("100", "甲"))
            .await
            .expect("streamer");
        let now = Utc::now();
        let post = DynamicPost {
            id: "reserved-extra-post".to_owned(),
            author_mid: streamer.mid.clone(),
            author_name: streamer.name.clone(),
            published_at: now,
            text: "明天6:00来看IG VS geng四强战！\n从现在开始做吧😈\n*后天20:00来杂谈🥳".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/reserved-extra-post".to_owned(),
            raw_kind: "DYNAMIC_TYPE_WORD".to_owned(),
            reserve: Some(ReserveCard {
                title: "直播预约：小鼠,做法中: IG给我赢啊啊啊啊".to_owned(),
                description: "明天 06:00 直播".to_owned(),
                room_id: Some("22637261".to_owned()),
                jump_url: None,
                stype: Some(2),
            }),
        };
        let reservation = parse_reserve_schedule(
            post.reserve.as_ref().expect("reserve"),
            post.published_at,
            now,
        )
        .expect("reservation schedule");
        let extra_start = now + Duration::days(3);
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: vec![
                LlmEvent {
                    action: LlmEventAction::Schedule,
                    performer: "甲".to_owned(),
                    aliases: Vec::new(),
                    participants: Vec::new(),
                    room_url: None,
                    room_owner: None,
                    room_owner_mid: None,
                    title: "IG四强战转播".to_owned(),
                    start_at: Some(reservation.start_at),
                    end_at: None,
                    confidence: 0.95,
                },
                LlmEvent {
                    action: LlmEventAction::Schedule,
                    performer: "甲".to_owned(),
                    aliases: Vec::new(),
                    participants: Vec::new(),
                    room_url: None,
                    room_owner: None,
                    room_owner_mid: None,
                    title: "杂谈".to_owned(),
                    start_at: Some(extra_start),
                    end_at: None,
                    confidence: 0.95,
                },
            ],
        });
        let service =
            AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer.clone())
                .expect("service");
        let config = LlmConfig {
            base_url: "https://fixture.invalid/v1".to_owned(),
            api_key: String::new(),
            model: "fixture-model".to_owned(),
            prompt_version: "fixture-v1".to_owned(),
        };
        let mut cache = HashMap::new();
        let stats = service
            .process_source_posts(
                "100",
                std::slice::from_ref(&streamer),
                &[post],
                &AppSettings::default(),
                Some(&config),
                &mut cache,
            )
            .await
            .expect("process");

        // 预约卡片那一场照旧入库，正文里的第二场也必须入库，重复条目丢弃。
        assert_eq!(analyzer.text_calls.load(Ordering::SeqCst), 1);
        assert_eq!(stats.new_schedules, 2);
        let schedules = store
            .list_schedules(now - Duration::hours(1), now + Duration::days(4), false)
            .await
            .expect("schedules");
        assert_eq!(schedules.len(), 2);
        assert!(schedules
            .iter()
            .any(|schedule| schedule.source_kind == "reserve"
                && schedule.title == "小鼠,做法中: IG给我赢啊啊啊啊"
                && schedule.start_at == reservation.start_at));
        assert!(schedules
            .iter()
            .any(|schedule| schedule.source_kind == "text"
                && schedule.title == "杂谈"
                && schedule.start_at == extra_start));
        assert!(!schedules
            .iter()
            .any(|schedule| schedule.title == "IG四强战转播"));
    }

    #[tokio::test]
    async fn video_reserved_post_still_analyzes_live_text() {
        let store = SqliteStore::in_memory().await.expect("db");
        let streamer = store
            .add_streamer_subscription(&subscription("100", "甲"))
            .await
            .expect("streamer");
        let now = Utc::now();
        let post = DynamicPost {
            id: "video-reserve-text-post".to_owned(),
            author_mid: streamer.mid.clone(),
            author_name: streamer.name.clone(),
            published_at: now,
            text: "明天20:00来杂谈".to_owned(),
            images: Vec::new(),
            source_url: "https://t.bilibili.com/video-reserve-text-post".to_owned(),
            raw_kind: "DYNAMIC_TYPE_WORD".to_owned(),
            reserve: Some(ReserveCard {
                title: "视频预约：雨爱".to_owned(),
                description: "预计明天 17:20发布".to_owned(),
                room_id: Some("5848306".to_owned()),
                jump_url: Some("https://www.bilibili.com/video/BV1dBxA6PEcw/".to_owned()),
                stype: Some(1),
            }),
        };
        let start_at = now + Duration::days(1) + Duration::hours(2);
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: vec![LlmEvent {
                action: LlmEventAction::Schedule,
                performer: "甲".to_owned(),
                aliases: Vec::new(),
                participants: Vec::new(),
                room_url: None,
                room_owner: None,
                room_owner_mid: None,
                title: "杂谈".to_owned(),
                start_at: Some(start_at),
                end_at: None,
                confidence: 0.95,
            }],
        });
        let service =
            AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer.clone())
                .expect("service");
        let config = LlmConfig {
            base_url: "https://fixture.invalid/v1".to_owned(),
            api_key: String::new(),
            model: "fixture-model".to_owned(),
            prompt_version: "fixture-v1".to_owned(),
        };
        let mut cache = HashMap::new();
        let stats = service
            .process_source_posts(
                "100",
                std::slice::from_ref(&streamer),
                &[post],
                &AppSettings::default(),
                Some(&config),
                &mut cache,
            )
            .await
            .expect("process");

        // 视频预约不进直播日程，正文里的直播时间必须照常识别。
        assert_eq!(analyzer.text_calls.load(Ordering::SeqCst), 1);
        assert_eq!(stats.new_schedules, 1);
        let schedules = store.list_all_schedules().await.expect("schedules");
        assert_eq!(schedules.len(), 1);
        assert_eq!(schedules[0].source_kind, "text");
        assert_eq!(schedules[0].title, "杂谈");
        assert_eq!(schedules[0].start_at, start_at);
    }

    #[tokio::test]
    async fn weekly_rules_materialize_idempotently_and_respect_skipped_occurrence() {
        let store = SqliteStore::in_memory().await.expect("db");
        let streamer = store
            .add_streamer_subscription(&subscription("100", "甲"))
            .await
            .expect("streamer");
        let analyzer = Arc::new(CountingAnalyzer {
            calls: AtomicUsize::new(0),
            text_calls: AtomicUsize::new(0),
            events: Vec::new(),
            text_events: Vec::new(),
        });
        let service = AppService::with_analyzer(store.clone(), RuntimeSecrets::default(), analyzer)
            .expect("service");
        let now = Utc::now();
        let start_date = crate::weekly::china_date(now) + Duration::days(1);
        let rule = service
            .create_weekly_rule(&NewWeeklyScheduleRule {
                rule_key: Some("weekly-test-rule".to_owned()),
                streamer_id: streamer.id,
                title: "固定杂谈".to_owned(),
                weekdays_mask: 0b0111_1111,
                start_time: "20:00".to_owned(),
                end_time: Some("21:00".to_owned()),
                timezone: "Asia/Shanghai".to_owned(),
                room_url: streamer.live_url.clone(),
                effective_from: start_date.format("%Y-%m-%d").to_string(),
                effective_until: None,
                enabled: true,
            })
            .await
            .expect("weekly rule");
        let from = now;
        let to = now + Duration::days(8);
        let schedules = service.list_schedules(from, to).await.expect("schedules");
        let expected_count = schedules.len();
        assert!(expected_count >= 7);
        assert!(schedules
            .iter()
            .all(|schedule| schedule.source_kind == "weekly"));
        assert!(schedules
            .iter()
            .all(|schedule| schedule.weekly_rule_id == Some(rule.id)));

        service
            .list_schedules(from, to)
            .await
            .expect("second materialization");
        assert_eq!(
            service
                .list_schedules(from, to)
                .await
                .expect("stable schedules")
                .len(),
            expected_count
        );

        let skipped = schedules[0].id;
        service
            .delete_schedule(skipped)
            .await
            .expect("skip occurrence");
        let after_skip = service.list_schedules(from, to).await.expect("after skip");
        assert_eq!(after_skip.len(), expected_count - 1);
        assert!(after_skip.iter().all(|schedule| schedule.id != skipped));

        service
            .update_weekly_rule(
                rule.id,
                &UpdateWeeklyScheduleRule {
                    title: Some("新的固定主题".to_owned()),
                    ..Default::default()
                },
            )
            .await
            .expect("update rule");
        let updated = service
            .list_schedules(from, to)
            .await
            .expect("updated schedules");
        assert_eq!(updated.len(), expected_count - 1);
        assert!(updated
            .iter()
            .all(|schedule| schedule.title == "新的固定主题"));
    }
}
