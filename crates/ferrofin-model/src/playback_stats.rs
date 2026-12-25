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
