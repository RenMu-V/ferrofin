//! Admin playback statistics DTOs (`/Ferrofin/Playback/*`).
//!
//! Ferrofin-owned observability models for per-user play counts, per-item
//! watch duration, completion rate, and live playback snapshots. Not part of
//! Jellyfin's OpenAPI contract.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::client_access::{ClientAccessDecision, ClientPlatform};

/// Activity totals for a group of observations in the requested period.
#[derive(Debug, Clone, Default, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct ClientMetricsDto {
    /// Number of play sessions.
    pub plays: i64,
    /// Time watched in milliseconds.
    pub watched_ms: i64,
    /// All outbound response bytes.
    pub bytes_sent: i64,
    /// Outbound media response bytes.
    pub media_bytes_sent: i64,
    /// Requests with a counted outbound response.
    pub request_count: i64,
    /// Latest traffic or play report timestamp.
    #[schema(value_type = Option<String>, format = "date-time")]
    pub last_seen_at: Option<DateTime<Utc>>,
}

/// Original reported attributes associated with a canonical app.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct ClientVariantDto {
    /// Type of device used by the app.
    pub platform: ClientPlatform,
    /// Reported client name.
    pub raw_client: String,
    /// Reported device name.
    pub device: String,
    /// Reported HTTP user agent.
    pub user_agent: String,
    /// Effective access for a regular user using this variant.
    pub access: ClientAccessDecision,
}

/// Aggregated row for one platform or client app.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct ClientSummaryDto {
    /// Platform label or canonical app name.
    pub name: String,
    /// Device categories represented in the row.
    pub platforms: Vec<ClientPlatform>,
    /// Number of distinct users appearing in the row.
    pub active_users: usize,
    /// Fraction of attributed outbound traffic.
    pub traffic_share: f64,
    /// Fraction of all recorded plays.
    pub play_share: f64,
    /// Combined play and outbound traffic measures.
    pub metrics: ClientMetricsDto,
    /// Effective rule decisions for this row's variants.
    pub access: ClientAccessDecision,
}

/// Platform and app distribution for a statistics window.
#[derive(Debug, Clone, Default, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct ClientDistributionDto {
    /// Activity grouped by type of device.
    pub platforms: Vec<ClientSummaryDto>,
    /// Activity grouped by canonical app name.
    pub apps: Vec<ClientSummaryDto>,
}

/// A user's activity for the selected client app.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct ClientUserDto {
    /// User account identifier.
    #[schema(value_type = String, format = "uuid")]
    pub user_id: Uuid,
    /// Displayed username.
    pub name: String,
    /// Measures attributed to this user and app.
    pub metrics: ClientMetricsDto,
}

/// Drill-down of the users and variants associated with a client app.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct ClientDetailDto {
    /// Totals for the selected app.
    pub summary: ClientSummaryDto,
    /// Accounts that used the app in the statistics window.
    pub users: Vec<ClientUserDto>,
    /// Distinct client identifiers observed in the window.
    pub variants: Vec<ClientVariantDto>,
}

/// Overview response for `GET /Ferrofin/Playback/Overview`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlaybackOverviewDto {
    /// Number of currently active playback sessions.
    pub live_sessions: i64,
    /// Number of distinct users currently playing media.
    pub live_users: i64,
    /// Total play events whose start falls in the requested window.
    pub plays: i64,
    /// Sum of watched milliseconds across all plays in the window.
    pub watched_ms: i64,
    /// Average watched milliseconds per play (`0` when `plays == 0`).
    pub avg_watched_ms: i64,
    /// Distinct users with at least one play in the window.
    pub active_users: i64,
    /// Top items by watched duration (at most 5).
    pub top_items: Vec<TopItemDto>,
    /// Top users by play count (at most 5).
    pub top_users: Vec<TopUserDto>,
    /// Total outbound response bytes served to authenticated users in the window.
    #[serde(default)]
    pub total_bytes_sent: i64,
    /// Outbound bytes served from media streaming / download endpoints in the window.
    #[serde(default)]
    pub media_bytes_sent: i64,
    /// Top users by outbound traffic bytes (at most 5).
    #[serde(default)]
    pub top_traffic_users: Vec<TopTrafficUserDto>,
}

/// One top-traffic user entry inside [`PlaybackOverviewDto`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct TopTrafficUserDto {
    /// User identifier.
    #[schema(value_type = String, format = "uuid")]
    pub user_id: Uuid,
    /// Username.
    pub name: String,
    /// Total outbound bytes sent to this user in the window.
    pub bytes_sent: i64,
    /// Outbound bytes sent from media streaming / download routes.
    pub media_bytes_sent: i64,
    /// Number of responses carrying outbound bytes in the window.
    pub request_count: i64,
}

/// One top-watched item entry inside [`PlaybackOverviewDto`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct TopItemDto {
    /// Library item identifier.
    #[schema(value_type = String, format = "uuid")]
    pub item_id: Uuid,
    /// Item display name (falls back to empty string if deleted).
    pub name: String,
    /// Number of plays in the window.
    pub plays: i64,
    /// Total watched milliseconds in the window.
    pub watched_ms: i64,
}

/// One top-active user entry inside [`PlaybackOverviewDto`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct TopUserDto {
    /// User identifier.
    #[schema(value_type = String, format = "uuid")]
    pub user_id: Uuid,
    /// Username.
    pub name: String,
    /// Number of plays in the window.
    pub plays: i64,
    /// Total watched milliseconds in the window.
    pub watched_ms: i64,
}

/// One active playback session returned by `GET /Ferrofin/Playback/Live`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct LiveSessionDto {
    /// Type of device used by the client.
    #[serde(default)]
    pub platform: ClientPlatform,
    /// Canonical client app name.
    #[serde(default)]
    pub client_app: String,
    /// Playing user identifier.
    #[schema(value_type = String, format = "uuid")]
    pub user_id: Uuid,
    /// Playing username, if present on the session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_name: Option<String>,
    /// Currently playing item identifier.
    #[schema(value_type = String, format = "uuid")]
    pub item_id: Uuid,
    /// Currently playing item title, if present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_name: Option<String>,
    /// Current playback position in milliseconds.
    pub position_ms: i64,
    /// Total item runtime in milliseconds, if known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_ms: Option<i64>,
    /// Whether playback is currently paused.
    pub is_paused: bool,
    /// Active play method (`DirectPlay`, `DirectStream`, `Transcode`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub play_method: Option<String>,
    /// Client application name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// Client device identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    /// Session playback timestamp, if available.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>, format = "date-time")]
    pub started_at: Option<DateTime<Utc>>,
}

/// One aggregated user row in `GET /Ferrofin/Playback/Users`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlayUserRowDto {
    /// User identifier.
    #[schema(value_type = String, format = "uuid")]
    pub user_id: Uuid,
    /// Username.
    pub name: String,
    /// Total play sessions in the window.
    pub plays: i64,
    /// Distinct items played in the window.
    pub distinct_items: i64,
    /// Total watched milliseconds in the window.
    pub watched_ms: i64,
    /// Average watched milliseconds per play (`0` when `plays == 0`).
    pub avg_watched_ms: i64,
    /// Number of plays reaching the completion threshold (`>= 90%`).
    pub completed_plays: i64,
    /// Number of currently live playback sessions for this user.
    pub live_now: i64,
    /// Most recent play start timestamp in the window.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>, format = "date-time")]
    pub last_played_at: Option<DateTime<Utc>>,
    /// Total outbound bytes served to this user in the window.
    #[serde(default)]
    pub bytes_sent: i64,
    /// Outbound bytes served from media streaming / download routes.
    #[serde(default)]
    pub media_bytes_sent: i64,
    /// Number of responses carrying outbound bytes for this user in the window.
    #[serde(default)]
    pub request_count: i64,
    /// Most recently played item title in the window (ported from Playback Reporting Users tab).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_item_name: Option<String>,
    /// Most recently used client app in the window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_client: Option<String>,
}

/// Paginated user playback statistics response.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlayUserPageDto {
    /// Total matched rows before pagination.
    pub total: i64,
    /// Page items.
    pub items: Vec<PlayUserRowDto>,
}

/// One calendar-day bucket (`+08:00`) for trend charts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlayDailyDto {
    /// Date formatted as `YYYY-MM-DD` in `+08:00`.
    pub date: String,
    /// Play count starting on that day.
    pub plays: i64,
    /// Total watched milliseconds for plays starting on that day.
    pub watched_ms: i64,
    /// Total outbound bytes served on that day (user detail only; `0` for items).
    #[serde(default)]
    pub bytes_sent: i64,
}

/// One recent play entry inside [`PlayUserDetailDto`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlayRecentDto {
    /// Library item identifier.
    #[schema(value_type = String, format = "uuid")]
    pub item_id: Uuid,
    /// Item display name.
    pub item_name: String,
    /// UTC start timestamp of the play session.
    #[schema(value_type = String, format = "date-time")]
    pub started_at: DateTime<Utc>,
    /// Watched duration in milliseconds.
    pub watched_ms: i64,
    /// Whether this play reached the completion threshold (`>= 90%`).
    pub completed: bool,
    /// Play method used for this session, if recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub play_method: Option<String>,
}

/// Detailed playback statistics for a single user (`GET /Ferrofin/Playback/Users/{userId}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlayUserDetailDto {
    /// Aggregated user summary in the requested window.
    pub summary: PlayUserRowDto,
    /// Daily buckets across the full window (zero-filled for empty days).
    pub daily: Vec<PlayDailyDto>,
    /// Most recent 50 plays ordered by `StartedAt` descending.
    pub recent: Vec<PlayRecentDto>,
}

/// One aggregated media-item row in `GET /Ferrofin/Playback/Items`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlayItemRowDto {
    /// Library item identifier.
    #[schema(value_type = String, format = "uuid")]
    pub item_id: Uuid,
    /// Item display name.
    pub name: String,
    /// Owning series name for episodes, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_name: Option<String>,
    /// Item runtime in milliseconds, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_ms: Option<i64>,
    /// Total play sessions in the window.
    pub plays: i64,
    /// Distinct users who played this item in the window.
    pub unique_users: i64,
    /// Total watched milliseconds in the window.
    pub watched_ms: i64,
    /// Average watched milliseconds per play (`0` when `plays == 0`).
    pub avg_watched_ms: i64,
    /// Ratio of completed plays to total plays (`0.0`..=`1.0`, rounded to 2 decimals).
    pub completion_rate: f64,
    /// Number of currently live playback sessions for this item.
    pub live_now: i64,
}

/// Paginated item playback statistics response.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlayItemPageDto {
    /// Total matched rows before pagination.
    pub total: i64,
    /// Page items.
    pub items: Vec<PlayItemRowDto>,
}

/// Per-user breakdown row inside [`PlayItemDetailDto`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlayItemUserDto {
    /// User identifier.
    #[schema(value_type = String, format = "uuid")]
    pub user_id: Uuid,
    /// Username.
    pub name: String,
    /// Number of plays of this item by the user in the window.
    pub plays: i64,
    /// Total watched milliseconds of this item by the user in the window.
    pub watched_ms: i64,
}

/// Detailed playback statistics for a single item (`GET /Ferrofin/Playback/Items/{itemId}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlayItemDetailDto {
    /// Aggregated item summary in the requested window.
    pub summary: PlayItemRowDto,
    /// Daily buckets across the full window (zero-filled for empty days).
    pub daily: Vec<PlayDailyDto>,
    /// Top 50 viewers ordered by watched duration descending.
    pub per_user: Vec<PlayItemUserDto>,
}

/// High-level functional category of a client HTTP request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequestCategory {
    /// Authentication, session capabilities, system info, and user bootstrap.
    Login,
    /// Library views, item listings, latest/resume/next-up, filters, and search.
    Library,
    /// Single-item metadata, similar items, trailers, and user item data.
    ItemDetail,
    /// Playback info probing, video/audio streams, HLS segments, subtitles, and playstate reports.
    Playback,
    /// Poster, backdrop, thumbnail, and avatar image fetches.
    Images,
    /// Any other Jellyfin API request.
    #[default]
    Other,
}

impl RequestCategory {
    /// All categories in stable display order.
    pub const ALL: [Self; 6] = [
        Self::Login,
        Self::Library,
        Self::ItemDetail,
        Self::Playback,
        Self::Images,
        Self::Other,
    ];

    /// Canonical snake_case storage key.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Library => "library",
            Self::ItemDetail => "item_detail",
            Self::Playback => "playback",
            Self::Images => "images",
            Self::Other => "other",
        }
    }

    /// Parses a stored category key, falling back to [`Self::Other`].
    #[must_use]
    pub fn from_key(key: &str) -> Self {
        match key.trim().to_ascii_lowercase().as_str() {
            "login" => Self::Login,
            "library" => Self::Library,
            "item_detail" => Self::ItemDetail,
            "playback" => Self::Playback,
            "images" => Self::Images,
            _ => Self::Other,
        }
    }
}

/// Concrete client action scenario tracked by the live request burst tracer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionTraceKind {
    /// Signing in and bootstrapping the client session.
    Login,
    /// Opening or browsing a library view.
    Library,
    /// Playing a specific media item.
    Playback,
}

impl ActionTraceKind {
    /// Canonical snake_case query/storage key.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Library => "library",
            Self::Playback => "playback",
        }
    }

    /// Parses an optional query filter value.
    #[must_use]
    pub fn parse_opt(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "login" => Some(Self::Login),
            "library" => Some(Self::Library),
            "playback" => Some(Self::Playback),
            _ => None,
        }
    }
}

/// Request counts split across the six functional categories.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct RequestCategoryCountsDto {
    /// Login and session bootstrap requests.
    pub login: i64,
    /// Library browsing and search requests.
    pub library: i64,
    /// Single-item detail requests.
    pub item_detail: i64,
    /// Playback, streaming, and progress requests.
    pub playback: i64,
    /// Image and artwork requests.
    pub images: i64,
    /// Other API requests.
    pub other: i64,
}

impl RequestCategoryCountsDto {
    /// Adds `delta` to the counter matching `category`.
    pub fn add(&mut self, category: RequestCategory, delta: i64) {
        let slot = match category {
            RequestCategory::Login => &mut self.login,
            RequestCategory::Library => &mut self.library,
            RequestCategory::ItemDetail => &mut self.item_detail,
            RequestCategory::Playback => &mut self.playback,
            RequestCategory::Images => &mut self.images,
            RequestCategory::Other => &mut self.other,
        };
        *slot = slot.saturating_add(delta);
    }
}

/// Aggregated request totals for one functional category.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct RequestCategorySummaryDto {
    /// Functional category.
    pub category: RequestCategory,
    /// Total requests in this category.
    pub requests: i64,
    /// Requests returning HTTP 4xx or 5xx.
    pub errors: i64,
    /// Fraction of total requests (`0.0`..=`1.0`).
    pub share: f64,
    /// Total outbound response bytes attributed to this category.
    pub bytes_sent: i64,
}

/// Per-client request frequency summary across categories and peak rate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct ClientRequestFrequencyDto {
    /// Canonical client app name.
    pub client_app: String,
    /// Platforms observed for this client app.
    pub platforms: Vec<ClientPlatform>,
    /// Total requests sent by this client app in the window.
    pub total_requests: i64,
    /// Requests returning HTTP 4xx or 5xx.
    pub error_requests: i64,
    /// Highest requests observed within any single minute in the window.
    pub peak_rpm: i64,
    /// Playback sessions recorded for this client in the window.
    pub plays: i64,
    /// Average total requests per recorded play (`0.0` when `plays == 0`).
    pub avg_requests_per_play: f64,
    /// Breakdown of requests by functional category.
    pub categories: RequestCategoryCountsDto,
    /// Total outbound bytes sent to this client in the window.
    pub bytes_sent: i64,
    /// Latest request timestamp.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>, format = "date-time")]
    pub last_seen_at: Option<DateTime<Utc>>,
}

/// Aggregated statistics for one normalized API endpoint pattern.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct RequestEndpointSummaryDto {
    /// Functional category of this endpoint.
    pub category: RequestCategory,
    /// Normalized HTTP method and route template (e.g. `POST /Items/{id}/PlaybackInfo`).
    pub endpoint: String,
    /// Total requests hitting this endpoint.
    pub request_count: i64,
    /// Requests returning HTTP 4xx or 5xx.
    pub error_count: i64,
    /// Fraction of total requests (`0.0`..=`1.0`).
    pub share: f64,
    /// Total outbound response bytes for this endpoint.
    pub bytes_sent: i64,
    /// Client app responsible for the most requests to this endpoint.
    pub top_client_app: String,
}

/// Endpoint count breakdown inside one [`ActionRequestTraceDto`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct TraceEndpointCountDto {
    /// Functional category.
    pub category: RequestCategory,
    /// Normalized HTTP method and route template.
    pub endpoint: String,
    /// Number of times this endpoint was called during the action.
    pub count: i64,
    /// Number of HTTP 4xx/5xx responses for this endpoint during the action.
    pub errors: i64,
}

/// One captured single-action request burst (login, library open, or movie playback).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct ActionRequestTraceDto {
    /// Action scenario type.
    pub kind: ActionTraceKind,
    /// Authenticated user id, if known.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>, format = "uuid")]
    pub user_id: Option<Uuid>,
    /// Username resolved from the database, if known.
    pub user_name: String,
    /// Canonical client app name.
    pub client_app: String,
    /// Client platform.
    pub platform: ClientPlatform,
    /// Reported device name.
    pub device: String,
    /// Target movie or library id, if known.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>, format = "uuid")]
    pub target_id: Option<Uuid>,
    /// Target movie title or library name, if resolved.
    pub target_name: String,
    /// Timestamp of the first request in this action burst.
    #[schema(value_type = String, format = "date-time")]
    pub started_at: DateTime<Utc>,
    /// Timestamp of the most recent request in this action burst.
    #[schema(value_type = String, format = "date-time")]
    pub last_at: DateTime<Utc>,
    /// Elapsed milliseconds between first and last request.
    pub duration_ms: i64,
    /// Total HTTP requests issued during this action.
    pub total_requests: i64,
    /// Requests returning HTTP 4xx or 5xx during this action.
    pub error_requests: i64,
    /// Outbound bytes recorded for this action.
    pub bytes_sent: i64,
    /// Per-endpoint call counts ordered by frequency descending.
    pub endpoints: Vec<TraceEndpointCountDto>,
}

/// Admin response for `GET /Ferrofin/Playback/Requests`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct RequestFrequencyDto {
    /// Total requests matching the active filter.
    pub total_requests: i64,
    /// Total HTTP 4xx/5xx requests matching the active filter.
    pub error_requests: i64,
    /// Highest single-minute request count observed in the window.
    pub peak_rpm: i64,
    /// Total recorded play sessions matching the active filter.
    pub plays: i64,
    /// Average total requests per play (`0.0` when `plays == 0`).
    pub avg_requests_per_play: f64,
    /// Category breakdown across all matching requests.
    pub categories: Vec<RequestCategorySummaryDto>,
    /// Per-client request frequency rows ordered by total requests descending.
    pub clients: Vec<ClientRequestFrequencyDto>,
    /// Top normalized endpoints ordered by total requests descending.
    pub top_endpoints: Vec<RequestEndpointSummaryDto>,
    /// Recent single-action request bursts (login, library open, playback).
    pub recent_traces: Vec<ActionRequestTraceDto>,
}

/// One aggregated slice inside a multi-dimensional breakdown (play method, item type, client,
/// device, TV show, or movie).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct BreakdownBucketDto {
    /// Human-readable bucket label.
    pub label: String,
    /// Number of play sessions in this bucket.
    pub plays: i64,
    /// Total watched milliseconds in this bucket.
    pub watched_ms: i64,
}

/// Per-user contribution for a single day inside [`PlaybackDailyActivityDto`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct DailyUserSliceDto {
    /// User account identifier.
    #[schema(value_type = String, format = "uuid")]
    pub user_id: Uuid,
    /// Username.
    pub user_name: String,
    /// Plays started by this user on this day.
    pub plays: i64,
    /// Total watched milliseconds by this user on this day.
    pub watched_ms: i64,
}

/// One `+08:00` calendar day row in the multi-user playback trend chart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlaybackDailyActivityDto {
    /// Calendar date (`YYYY-MM-DD`, `+08:00`).
    pub date: String,
    /// Total play sessions started on this day.
    pub plays: i64,
    /// Total watched milliseconds on this day.
    pub watched_ms: i64,
    /// Number of distinct users who played at least once on this day.
    pub unique_users: i64,
    /// Top user slices ordered by watched duration descending.
    pub by_user: Vec<DailyUserSliceDto>,
}

/// One 5-minute watch-duration histogram bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct DurationBucketDto {
    /// Lower bound of this bucket in minutes (`0`, `5`, `10`, ..., `120`).
    pub bucket_minutes: i64,
    /// Display label (`"0-4m"`, `"5-9m"`, ..., `"120m+"`).
    pub label: String,
    /// Number of play sessions falling in this duration range.
    pub plays: i64,
}

/// Combined Playback Reporting analytics response (`GET /Ferrofin/Playback/Report`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlaybackReportDto {
    /// Requested window length in days.
    pub range_days: i64,
    /// Total play sessions included after applying filters and ignored-user rules.
    pub total_plays: i64,
    /// Total watched milliseconds included in the report.
    pub total_watched_ms: i64,
    /// Distinct short item types present in the database (e.g. `Movie`, `Episode`, `Audio`).
    pub available_item_types: Vec<String>,
    /// Daily playback trend with per-user slices.
    pub daily_activity: Vec<PlaybackDailyActivityDto>,
    /// Play method distribution (`DirectPlay`, `DirectStream`, `Transcode`, `Unknown`).
    pub play_methods: Vec<BreakdownBucketDto>,
    /// Media item type distribution (`Movie`, `Episode`, `Audio`, `Video`, etc.).
    pub item_types: Vec<BreakdownBucketDto>,
    /// Top client applications by plays and watch time.
    pub clients: Vec<BreakdownBucketDto>,
    /// Top devices by plays and watch time.
    pub devices: Vec<BreakdownBucketDto>,
    /// Top TV series aggregated across all played episodes.
    pub top_tv_shows: Vec<BreakdownBucketDto>,
    /// Top movies by watch time and plays.
    pub top_movies: Vec<BreakdownBucketDto>,
    /// Watch duration in milliseconds per day of week (`0 = Sunday .. 6 = Saturday`).
    pub weekday_ms: Vec<i64>,
    /// Watch duration in milliseconds per hour of day (`0 .. 23`, `+08:00`).
    pub hour_ms: Vec<i64>,
    /// `7 × 24` matrix (`heatmap_ms[weekday][hour]`) split accurately across hour boundaries.
    pub heatmap_ms: Vec<Vec<i64>>,
    /// 5-minute single-session watch-duration histogram.
    pub duration_histogram: Vec<DurationBucketDto>,
}

/// One detailed playback log entry for `GET /Ferrofin/Playback/DayLog`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlaybackLogEntryDto {
    /// UTC start timestamp of the playback session.
    #[schema(value_type = String, format = "date-time")]
    pub started_at: DateTime<Utc>,
    /// User identifier.
    #[schema(value_type = String, format = "uuid")]
    pub user_id: Uuid,
    /// Username.
    pub user_name: String,
    /// Played item identifier.
    #[schema(value_type = String, format = "uuid")]
    pub item_id: Uuid,
    /// Item display title.
    pub item_name: String,
    /// Parent series title for episodes, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_name: Option<String>,
    /// Normalized short item type (`Movie`, `Episode`, `Audio`, `Video`, etc.).
    pub item_type: String,
    /// Play method (`DirectPlay`, `DirectStream`, `Transcode`, or empty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub play_method: Option<String>,
    /// Client application name.
    pub client: String,
    /// Device name.
    pub device_name: String,
    /// Progress-based watched duration in milliseconds.
    pub watched_ms: i64,
    /// Whether playback reached the 90% completion threshold.
    pub completed: bool,
}

/// Single-day playback drill-down response (`GET /Ferrofin/Playback/DayLog`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlaybackDayLogDto {
    /// Selected calendar date (`YYYY-MM-DD`, `+08:00`).
    pub date: String,
    /// Total sessions on that day matching filters.
    pub total: i64,
    /// Playback log entries ordered newest first.
    pub items: Vec<PlaybackLogEntryDto>,
}

/// One user option inside [`PlaybackStatsSettingsDto`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlaybackSettingsUserDto {
    /// User identifier.
    #[schema(value_type = String, format = "uuid")]
    pub user_id: Uuid,
    /// Username.
    pub name: String,
    /// Whether this user is currently excluded from playback reports.
    pub ignored: bool,
}

/// Persisted playback reporting settings (`GET /Ferrofin/Playback/Settings`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlaybackStatsSettingsDto {
    /// User IDs excluded from playback analytics reports.
    #[schema(value_type = Vec<String>)]
    pub ignored_user_ids: Vec<Uuid>,
    /// Retention window in days (`0` keeps history indefinitely).
    pub retention_days: i64,
    /// All server users with their current ignore state.
    #[serde(default)]
    pub available_users: Vec<PlaybackSettingsUserDto>,
}

/// Request payload for `POST /Ferrofin/Playback/Settings`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct UpdatePlaybackStatsSettingsDto {
    /// User IDs to exclude from playback analytics reports.
    #[serde(default)]
    #[schema(value_type = Vec<String>)]
    pub ignored_user_ids: Vec<Uuid>,
    /// Retention window in days (`0` keeps history indefinitely; max `3650`).
    #[serde(default)]
    pub retention_days: i64,
}

/// Response payload for `POST /Ferrofin/Playback/Prune`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct PlaybackPruneResultDto {
    /// Number of play event rows removed.
    pub deleted_events: i64,
    /// Cutoff UTC timestamp applied, if any (`None` when retention is unlimited and no override was given).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cutoff_date: Option<String>,
}
