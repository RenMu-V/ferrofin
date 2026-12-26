//! Playback statistics event types and manager trait (Ferrofin-owned).
//!
//! Not a Jellyfin port: records per-play-session progress (`FerrofinPlayEvents`)
//! via an asynchronous bounded queue so recording never blocks or breaks
//! playback, and serves admin aggregation queries for user play counts and
//! per-item watch duration.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ferrofin_model::client_access::ClientAccessSettings;
use ferrofin_model::playback_stats::{
    ActionTraceKind, ClientDetailDto, ClientDistributionDto, PlayItemDetailDto, PlayItemPageDto,
    PlayUserDetailDto, PlayUserPageDto, PlaybackDayLogDto, PlaybackOverviewDto,
    PlaybackPruneResultDto, PlaybackReportDto, PlaybackStatsSettingsDto, RequestCategory,
    RequestFrequencyDto, UpdatePlaybackStatsSettingsDto,
};
use uuid::Uuid;

use crate::client_access::ClientProfile;
use crate::error::ServiceError;

/// Watch progress percentage of runtime required to count a play as completed.
pub const COMPLETE_PERCENT: i64 = 90;

/// Minutes without progress reports before a `playing` row is marked `abandoned`.
pub const STALE_MINUTES: i64 = 3;

/// Default bounded capacity of the async event ingestion queue.
pub const DEFAULT_QUEUE_DEPTH: usize = 1024;

/// Fixed `+08:00` (`Asia/Shanghai`) timezone offset in seconds for daily buckets.
pub const TZ_OFFSET_SECS: i32 = 8 * 3600;

/// Number of Jellyfin ticks (`100 ns`) per millisecond.
pub const TICKS_PER_MS: i64 = 10_000;

/// Allowed `RangeDays` query window values for standard overview/list endpoints.
pub const RANGE_DAYS: [i64; 4] = [1, 7, 30, 90];

/// Allowed `RangeDays` query window values for deep Playback Reporting views.
pub const REPORT_RANGE_DAYS: [i64; 7] = [1, 7, 14, 30, 90, 180, 365];

/// Filter parameters for `GET /Ferrofin/Playback/Report`.
#[derive(Debug, Clone, Default)]
pub struct PlaybackReportQuery {
    /// Time window in days (must be one of [`REPORT_RANGE_DAYS`]).
    pub range_days: i64,
    /// Optional short item type filters (e.g. `["Movie", "Episode"]`); empty means all types.
    pub item_types: Vec<String>,
}

/// Filter parameters for `GET /Ferrofin/Playback/DayLog`.
#[derive(Debug, Clone, Default)]
pub struct PlaybackDayLogQuery {
    /// Calendar date (`YYYY-MM-DD`, `+08:00`).
    pub date: String,
    /// Optional short item type filters; empty means all types.
    pub item_types: Vec<String>,
    /// Optional user filter.
    pub user_id: Option<Uuid>,
}

/// Playback start event submitted from the playstate endpoints.
#[derive(Debug, Clone)]
pub struct PlayStart {
    /// App and device attribution for the playback event.
    pub profile: Option<ClientProfile>,
    /// Session deduplication key (`PlaySessionId`, or `{SessionId}:{ItemId}`).
    pub play_key: String,
    /// Authenticated user id.
    pub user_id: Uuid,
    /// Playing item id.
    pub item_id: Uuid,
    /// Initial playback position in ticks (`0` for fresh starts, resume offset otherwise).
    pub position_ticks: i64,
    /// Play method short name (`DirectPlay` / `DirectStream` / `Transcode`).
    pub play_method: Option<String>,
    /// Client application name.
    pub client: Option<String>,
    /// Client device identifier.
    pub device_id: Option<String>,
    /// UTC timestamp when the report arrived.
    pub at: DateTime<Utc>,
}

/// Playback progress event submitted from the playstate endpoints.
#[derive(Debug, Clone)]
pub struct PlayProgress {
    /// App and device attribution for a progress-only playback event.
    pub profile: Option<ClientProfile>,
    /// Session deduplication key.
    pub play_key: String,
    /// Current playback position in ticks.
    pub position_ticks: i64,
    /// Whether playback is currently paused.
    pub is_paused: bool,
    /// Optional fallback user id when no prior start row exists.
    pub user_id: Option<Uuid>,
    /// Optional fallback item id when no prior start row exists.
    pub item_id: Option<Uuid>,
    /// Optional fallback play method when inserting a progress-only row.
    pub play_method: Option<String>,
    /// Optional fallback client name when inserting a progress-only row.
    pub client: Option<String>,
    /// Optional fallback device id when inserting a progress-only row.
    pub device_id: Option<String>,
    /// UTC timestamp when the report arrived.
    pub at: DateTime<Utc>,
}

/// Playback stop event submitted from the playstate endpoints.
#[derive(Debug, Clone)]
pub struct PlayStop {
    /// App and device attribution for a stop-only playback event.
    pub profile: Option<ClientProfile>,
    /// Session deduplication key.
    pub play_key: String,
    /// Final playback position in ticks, if supplied by the client.
    pub position_ticks: Option<i64>,
    /// Optional fallback user id when no prior start row exists.
    pub user_id: Option<Uuid>,
    /// Optional fallback item id when no prior start row exists.
    pub item_id: Option<Uuid>,
    /// Optional fallback client name when inserting a stop-only row.
    pub client: Option<String>,
    /// Optional fallback device id when inserting a stop-only row.
    pub device_id: Option<String>,
    /// UTC timestamp when the report arrived.
    pub at: DateTime<Utc>,
}

/// Outbound HTTP traffic sample emitted by the response byte-counting layer.
#[derive(Debug, Clone)]
pub struct TrafficSample {
    /// App and device attribution for the transmitted bytes.
    pub profile: ClientProfile,
    /// Authenticated user id receiving the response.
    pub user_id: Uuid,
    /// Actual response body bytes transmitted in this chunk/response.
    pub bytes_sent: i64,
    /// Subset of `bytes_sent` originating from media stream/download endpoints.
    pub media_bytes_sent: i64,
    /// Number of completed HTTP responses represented (`1` on first flush, `0` on subsequent flushes).
    pub request_count: i64,
    /// Optional request category for byte attribution on `FerrofinRequestStatsDaily`.
    pub category: Option<RequestCategory>,
    /// Optional normalized endpoint for byte attribution on `FerrofinRequestStatsDaily`.
    pub endpoint: Option<String>,
    /// UTC timestamp when the sample was flushed.
    pub at: DateTime<Utc>,
}

/// Single HTTP request observation for frequency, endpoint, and action burst analytics.
#[derive(Debug, Clone)]
pub struct RequestSample {
    /// Canonical platform and app profile.
    pub profile: ClientProfile,
    /// Authenticated user id, if known (`None` for anonymous image/public fetches).
    pub user_id: Option<Uuid>,
    /// Username if already known at the HTTP boundary (e.g. fresh login).
    pub user_name: Option<String>,
    /// Reported device identifier for grouping concurrent devices of the same user.
    pub device_id: Option<String>,
    /// Functional scenario category.
    pub category: RequestCategory,
    /// Normalized method + route template.
    pub endpoint: String,
    /// Target movie or library UUID when applicable.
    pub target_item_id: Option<Uuid>,
    /// HTTP response status code.
    pub status_code: u16,
    /// UTC timestamp when the request was observed.
    pub at: DateTime<Utc>,
}

/// Filter parameters for `GET /Ferrofin/Playback/Requests`.
#[derive(Debug, Clone, Default)]
pub struct RequestStatsQuery {
    /// Time window in days (`1`, `7`, `30`, or `90`).
    pub range_days: i64,
    /// Optional canonical client app filter (case-insensitive).
    pub client_app: Option<String>,
    /// Optional user filter.
    pub user_id: Option<Uuid>,
    /// Optional action trace kind filter (`login`, `library`, `playback`).
    pub action_kind: Option<ActionTraceKind>,
}

/// Shared list-query parameters for `/Ferrofin/Playback/Users` and `/Items`.
#[derive(Debug, Clone, Default)]
pub struct PlayStatsQuery {
    /// Time window in days (must be one of [`RANGE_DAYS`]).
    pub range_days: i64,
    /// Case-insensitive substring filter on username or item title.
    pub search: Option<String>,
    /// Sort key; unrecognized values fall back to the endpoint's default sort.
    pub sort: String,
    /// 1-based page number.
    pub page: i64,
    /// Page size (`1..=200`, default `50`).
    pub page_size: i64,
}

/// Records playback lifecycle events and serves admin playback statistics.
///
/// Write methods (`on_start`, `on_progress`, `on_stop`) are best-effort:
/// implementations must swallow storage/queue errors and never block or fail
/// playback requests.
#[async_trait]
pub trait PlaybackStats: Send + Sync {
    /// Returns combined playback and traffic statistics by device and app.
    async fn clients(
        &self,
        _range_days: i64,
        _settings: &ClientAccessSettings,
    ) -> Result<ClientDistributionDto, ServiceError> {
        Err(ServiceError::unavailable("client distribution unavailable"))
    }

    /// Returns the users and reported attributes for one canonical app.
    async fn client_detail(
        &self,
        _app: &str,
        _range_days: i64,
        _settings: &ClientAccessSettings,
    ) -> Result<ClientDetailDto, ServiceError> {
        Err(ServiceError::unavailable("client detail unavailable"))
    }

    /// Enqueues a playback start event.
    async fn on_start(&self, ev: PlayStart) -> Result<(), ServiceError>;

    /// Enqueues a playback progress event.
    async fn on_progress(&self, ev: PlayProgress) -> Result<(), ServiceError>;

    /// Enqueues a playback stop event.
    async fn on_stop(&self, ev: PlayStop) -> Result<(), ServiceError>;

    /// Non-blocking, synchronous ingestion of outbound traffic bytes.
    ///
    /// Called from streaming body polls and `Drop`, so implementations must
    /// never block or panic. Default is a no-op for test doubles.
    fn record_traffic(&self, _ev: TrafficSample) {}

    /// Non-blocking, synchronous ingestion of an HTTP request observation.
    ///
    /// Updates per-minute peak rate counters, recent action burst traces, and
    /// enqueues the sample for batched daily persistence. Default is a no-op
    /// for test doubles.
    fn record_request(&self, _ev: RequestSample) {}

    /// Returns request frequency analytics, top endpoints, and recent action traces.
    async fn requests(&self, _q: RequestStatsQuery) -> Result<RequestFrequencyDto, ServiceError> {
        Err(ServiceError::unavailable("request statistics unavailable"))
    }

    /// Returns aggregated playback overview metrics for `range_days`.
    async fn overview(&self, range_days: i64) -> Result<PlaybackOverviewDto, ServiceError>;

    /// Returns paginated per-user playback statistics.
    async fn users(&self, q: PlayStatsQuery) -> Result<PlayUserPageDto, ServiceError>;

    /// Returns detailed playback statistics for a single user.
    async fn user_detail(
        &self,
        user_id: Uuid,
        range_days: i64,
    ) -> Result<PlayUserDetailDto, ServiceError>;

    /// Returns paginated per-item playback statistics.
    async fn items(&self, q: PlayStatsQuery) -> Result<PlayItemPageDto, ServiceError>;

    /// Returns detailed playback statistics for a single item.
    async fn item_detail(
        &self,
        item_id: Uuid,
        range_days: i64,
    ) -> Result<PlayItemDetailDto, ServiceError>;

    /// Returns combined Playback Reporting analytics (daily trends, breakdowns,
    /// 7x24 hourly heatmap, and 5-minute duration histogram).
    async fn report(&self, _q: PlaybackReportQuery) -> Result<PlaybackReportDto, ServiceError> {
        Err(ServiceError::unavailable("playback report unavailable"))
    }

    /// Returns per-session playback logs for a single `+08:00` calendar day.
    async fn day_log(&self, _q: PlaybackDayLogQuery) -> Result<PlaybackDayLogDto, ServiceError> {
        Err(ServiceError::unavailable("playback day log unavailable"))
    }

    /// Returns persisted playback reporting settings (ignored users & retention days).
    async fn get_settings(&self) -> Result<PlaybackStatsSettingsDto, ServiceError> {
        Err(ServiceError::unavailable("playback settings unavailable"))
    }

    /// Updates persisted playback reporting settings.
    async fn update_settings(
        &self,
        _req: UpdatePlaybackStatsSettingsDto,
    ) -> Result<PlaybackStatsSettingsDto, ServiceError> {
        Err(ServiceError::unavailable("playback settings unavailable"))
    }

    /// Prunes play events older than `older_than_days` (or the configured retention window).
    async fn prune_history(
        &self,
        _older_than_days: Option<i64>,
    ) -> Result<PlaybackPruneResultDto, ServiceError> {
        Err(ServiceError::unavailable("playback prune unavailable"))
    }

    /// Exports playback history as 9-column TSV compatible with upstream Playback Reporting.
    async fn export_tsv(&self, _range_days: i64) -> Result<String, ServiceError> {
        Err(ServiceError::unavailable("playback export unavailable"))
    }
}

fn _assert_object_safe_playback_stats(_: &dyn PlaybackStats) {}
