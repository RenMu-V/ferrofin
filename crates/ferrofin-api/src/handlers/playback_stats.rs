//! Admin playback statistics routes (`/Ferrofin/Playback/*`).
//!
//! Non-contract Ferrofin endpoints (registered here, listed in neither
//! `REAL_ROUTES` nor `EXTENSION_ROUTES`) exposing per-user play counts,
//! per-item watch duration, and live now-playing sessions. All endpoints
//! require administrator elevation ([`RequireAdmin`]).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use ferrofin_model::dto::SessionInfoDto;
use ferrofin_model::playback_stats::{
    LiveSessionDto, PlayItemDetailDto, PlayItemPageDto, PlayUserDetailDto, PlayUserPageDto,
    PlaybackOverviewDto,
};
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::options::AuthorizationInfo;
use ferrofin_traits::playback_stats::{
    PlayStatsQuery, PlaybackStats, RANGE_DAYS, TICKS_PER_MS,
};
use uuid::Uuid;

use crate::auth::RequireAdmin;
use crate::error::ApiError;
use crate::extract::{DotnetGuid, Query};
use crate::state::AppState;

/// Query parameters for endpoints taking only `RangeDays`.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RangeDaysQuery {
    /// Window length in days (`1 | 7 | 30 | 90`).
    #[serde(default)]
    range_days: Option<i64>,
}

/// Query parameters for paginated list endpoints (`/Users` and `/Items`).
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListStatsQuery {
    /// Window length in days (`1 | 7 | 30 | 90`, default `30`).
    #[serde(default)]
    range_days: Option<i64>,
    /// Sort key (invalid values fall back to the endpoint's default).
    #[serde(default)]
    sort: Option<String>,
    /// Case-insensitive substring search filter.
    #[serde(default)]
    search: Option<String>,
    /// 1-based page number (default `1`).
    #[serde(default)]
    page: Option<i64>,
    /// Page size (`1..=200`, default `50`).
    #[serde(default)]
    page_size: Option<i64>,
}

fn validate_range_days(value: Option<i64>, default: i64) -> Result<i64, ApiError> {
    let days = value.unwrap_or(default);
    if RANGE_DAYS.contains(&days) {
        Ok(days)
    } else {
        Err(ApiError::BadRequest(format!(
            "RangeDays must be one of {RANGE_DAYS:?}, got {days}"
        )))
    }
}

fn stats_service(state: &AppState) -> Result<&Arc<dyn PlaybackStats>, ApiError> {
    state
        .playback_stats
        .as_ref()
        .ok_or_else(|| ApiError::Service(ServiceError::backend("playback stats not configured")))
}

async fn active_sessions(
    state: &AppState,
    auth: &AuthorizationInfo,
) -> Result<Vec<SessionInfoDto>, ApiError> {
    let sessions = state
        .sessions
        .get_sessions(auth.user_id(), None, None, None, auth.is_api_key)
        .await?;
    Ok(sessions
        .into_iter()
        .filter(|s| s.now_playing_item.is_some())
        .collect())
}

fn count_live_by_user(sessions: &[SessionInfoDto]) -> HashMap<Uuid, i64> {
    let mut counts = HashMap::new();
    for s in sessions {
        *counts.entry(s.user_id).or_insert(0) += 1;
    }
    counts
}

fn count_live_by_item(sessions: &[SessionInfoDto]) -> HashMap<Uuid, i64> {
    let mut counts = HashMap::new();
    for s in sessions {
        if let Some(item) = &s.now_playing_item {
            *counts.entry(item.id).or_insert(0) += 1;
        }
    }
    counts
}

fn session_to_live_dto(session: SessionInfoDto) -> Option<LiveSessionDto> {
    let item = session.now_playing_item?;
    let play_state = session.play_state.as_ref();
    let position_ms = play_state
        .and_then(|ps| ps.position_ticks)
        .unwrap_or(0)
        .max(0)
        / TICKS_PER_MS;
    let runtime_ms = item
        .run_time_ticks
        .filter(|t| *t > 0)
        .map(|t| t / TICKS_PER_MS);
    let is_paused = play_state.is_some_and(|ps| ps.is_paused);
    let play_method = play_state
        .and_then(|ps| ps.play_method)
        .map(|m| format!("{m:?}"));
    let started_at = (session.last_playback_check_in.timestamp() > 0)
        .then_some(session.last_playback_check_in);

    Some(LiveSessionDto {
        user_id: session.user_id,
        user_name: session.user_name,
        item_id: item.id,
        item_name: item.name,
        position_ms,
        runtime_ms,
        is_paused,
        play_method,
        client: session.client,
        device_id: session.device_id,
        started_at,
    })
}

/// `GET /Ferrofin/Playback/Overview` — playback overview and top 5 leaderboards.
#[utoipa::path(
    get,
    path = "/Ferrofin/Playback/Overview",
    params(("RangeDays" = Option<i64>, Query, description = "Window in days: 1, 7, 30, or 90 (default 7)")),
    responses(
        (status = 200, description = "Playback overview", body = PlaybackOverviewDto),
        (status = 400, description = "Invalid RangeDays"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Administrator access required")
    ),
    tag = "ferrofin"
)]
async fn get_overview(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    Query(query): Query<RangeDaysQuery>,
) -> Result<Json<PlaybackOverviewDto>, ApiError> {
    let range_days = validate_range_days(query.range_days, 7)?;
    let mut overview = stats_service(&state)?.overview(range_days).await?;
    let live = active_sessions(&state, &auth).await?;
    let live_users: HashSet<Uuid> = live.iter().map(|s| s.user_id).collect();
    overview.live_sessions = i64::try_from(live.len()).unwrap_or(i64::MAX);
    overview.live_users = i64::try_from(live_users.len()).unwrap_or(i64::MAX);
    Ok(Json(overview))
}

/// `GET /Ferrofin/Playback/Live` — currently playing sessions from `SessionManager`.
#[utoipa::path(
    get,
    path = "/Ferrofin/Playback/Live",
    responses(
        (status = 200, description = "Currently playing sessions", body = Vec<LiveSessionDto>),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Administrator access required")
    ),
    tag = "ferrofin"
)]
async fn get_live(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
) -> Result<Json<Vec<LiveSessionDto>>, ApiError> {
    let live = active_sessions(&state, &auth).await?;
    let dtos: Vec<LiveSessionDto> = live.into_iter().filter_map(session_to_live_dto).collect();
    Ok(Json(dtos))
}

/// `GET /Ferrofin/Playback/Users` — paginated per-user playback statistics.
#[utoipa::path(
    get,
    path = "/Ferrofin/Playback/Users",
    responses(
        (status = 200, description = "Per-user playback statistics page", body = PlayUserPageDto),
        (status = 400, description = "Invalid RangeDays"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Administrator access required")
    ),
    tag = "ferrofin"
)]
async fn get_users(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    Query(query): Query<ListStatsQuery>,
) -> Result<Json<PlayUserPageDto>, ApiError> {
    let range_days = validate_range_days(query.range_days, 30)?;
    let q = PlayStatsQuery {
        range_days,
        search: query.search,
        sort: query.sort.unwrap_or_else(|| "PlaysDesc".to_owned()),
        page: query.page.unwrap_or(1).max(1),
        page_size: query.page_size.unwrap_or(50).clamp(1, 200),
    };
    let mut page = stats_service(&state)?.users(q).await?;
    let live = active_sessions(&state, &auth).await?;
    let live_counts = count_live_by_user(&live);
    for row in &mut page.items {
        row.live_now = live_counts.get(&row.user_id).copied().unwrap_or(0);
    }
    Ok(Json(page))
}

/// `GET /Ferrofin/Playback/Users/{userId}` — single-user playback detail.
#[utoipa::path(
    get,
    path = "/Ferrofin/Playback/Users/{userId}",
    params(
        ("userId" = String, Path, description = "User id"),
        ("RangeDays" = Option<i64>, Query, description = "Window in days: 1, 7, 30, or 90 (default 30)")
    ),
    responses(
        (status = 200, description = "Single-user playback statistics detail", body = PlayUserDetailDto),
        (status = 400, description = "Invalid RangeDays"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Administrator access required")
    ),
    tag = "ferrofin"
)]
async fn get_user_detail(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    Path(DotnetGuid(user_id)): Path<DotnetGuid>,
    Query(query): Query<RangeDaysQuery>,
) -> Result<Json<PlayUserDetailDto>, ApiError> {
    let range_days = validate_range_days(query.range_days, 30)?;
    let mut detail = stats_service(&state)?
        .user_detail(user_id, range_days)
        .await?;
    let live = active_sessions(&state, &auth).await?;
    detail.summary.live_now = count_live_by_user(&live)
        .get(&user_id)
        .copied()
        .unwrap_or(0);
    Ok(Json(detail))
}

/// `GET /Ferrofin/Playback/Items` — paginated per-item playback statistics.
#[utoipa::path(
    get,
    path = "/Ferrofin/Playback/Items",
    responses(
        (status = 200, description = "Per-item playback statistics page", body = PlayItemPageDto),
        (status = 400, description = "Invalid RangeDays"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Administrator access required")
    ),
    tag = "ferrofin"
)]
async fn get_items(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    Query(query): Query<ListStatsQuery>,
) -> Result<Json<PlayItemPageDto>, ApiError> {
    let range_days = validate_range_days(query.range_days, 30)?;
    let q = PlayStatsQuery {
        range_days,
        search: query.search,
        sort: query.sort.unwrap_or_else(|| "WatchedDesc".to_owned()),
        page: query.page.unwrap_or(1).max(1),
        page_size: query.page_size.unwrap_or(50).clamp(1, 200),
    };
    let mut page = stats_service(&state)?.items(q).await?;
    let live = active_sessions(&state, &auth).await?;
    let live_counts = count_live_by_item(&live);
    for row in &mut page.items {
        row.live_now = live_counts.get(&row.item_id).copied().unwrap_or(0);
    }
    Ok(Json(page))
}

/// `GET /Ferrofin/Playback/Items/{itemId}` — single-item playback detail.
#[utoipa::path(
    get,
    path = "/Ferrofin/Playback/Items/{itemId}",
    params(
        ("itemId" = String, Path, description = "Item id"),
        ("RangeDays" = Option<i64>, Query, description = "Window in days: 1, 7, 30, or 90 (default 30)")
    ),
    responses(
        (status = 200, description = "Single-item playback statistics detail", body = PlayItemDetailDto),
        (status = 400, description = "Invalid RangeDays"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Administrator access required")
    ),
    tag = "ferrofin"
)]
async fn get_item_detail(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    Path(DotnetGuid(item_id)): Path<DotnetGuid>,
    Query(query): Query<RangeDaysQuery>,
) -> Result<Json<PlayItemDetailDto>, ApiError> {
    let range_days = validate_range_days(query.range_days, 30)?;
    let mut detail = stats_service(&state)?
        .item_detail(item_id, range_days)
        .await?;
    let live = active_sessions(&state, &auth).await?;
    detail.summary.live_now = count_live_by_item(&live)
        .get(&item_id)
        .copied()
        .unwrap_or(0);
    Ok(Json(detail))
}

/// Registers the admin playback statistics routes onto `router`.
pub fn register(router: Router<AppState>) -> Router<AppState> {
    router
        .route("/Ferrofin/Playback/Overview", get(get_overview))
        .route("/Ferrofin/Playback/Live", get(get_live))
        .route("/Ferrofin/Playback/Users", get(get_users))
        .route("/Ferrofin/Playback/Users/{userId}", get(get_user_detail))
        .route("/Ferrofin/Playback/Items", get(get_items))
        .route("/Ferrofin/Playback/Items/{itemId}", get(get_item_detail))
}
