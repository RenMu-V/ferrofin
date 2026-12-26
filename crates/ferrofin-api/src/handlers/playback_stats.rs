//! Admin playback statistics routes (`/Ferrofin/Playback/*`).
//!
//! Non-contract Ferrofin endpoints (registered here, listed in neither
//! `REAL_ROUTES` nor `EXTENSION_ROUTES`) exposing per-user play counts,
//! per-item watch duration, and live now-playing sessions. All endpoints
//! require administrator elevation ([`RequireAdmin`]).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ferrofin_model::dto::SessionInfoDto;
use ferrofin_model::playback_stats::{
    ActionTraceKind, ClientDetailDto, ClientDistributionDto, LiveSessionDto, PlayItemDetailDto,
    PlayItemPageDto, PlayUserDetailDto, PlayUserPageDto, PlaybackDayLogDto, PlaybackOverviewDto,
    PlaybackPruneResultDto, PlaybackReportDto, PlaybackStatsSettingsDto, RequestFrequencyDto,
    UpdatePlaybackStatsSettingsDto,
};
use ferrofin_traits::client_access::classify_client;
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::options::AuthorizationInfo;
use ferrofin_traits::playback_stats::{
    PlayStatsQuery, PlaybackDayLogQuery, PlaybackReportQuery, PlaybackStats, RANGE_DAYS,
    REPORT_RANGE_DAYS, RequestStatsQuery, TICKS_PER_MS,
};
use uuid::Uuid;

use crate::auth::RequireAdmin;
use crate::error::ApiError;
use crate::extract::DotnetGuid;
use crate::state::AppState;

type RawParams = Vec<(String, String)>;

fn parse_raw_params(raw: Option<&str>) -> RawParams {
    form_urlencoded::parse(raw.unwrap_or_default().as_bytes())
        .into_owned()
        .collect()
}

fn find_param<'a>(params: &'a [(String, String)], name_lower: &str) -> Option<&'a str> {
    params
        .iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case(name_lower))
        .map(|(_, v)| v.as_str())
}

fn parse_range_days(params: &[(String, String)], default: i64) -> Result<i64, ApiError> {
    let days = match find_param(params, "rangedays").filter(|s| !s.trim().is_empty()) {
        Some(raw) => raw
            .trim()
            .parse::<i64>()
            .map_err(|_| ApiError::BadRequest(format!("invalid RangeDays: {raw}")))?,
        None => default,
    };
    if RANGE_DAYS.contains(&days) {
        Ok(days)
    } else {
        Err(ApiError::BadRequest(format!(
            "RangeDays must be one of {RANGE_DAYS:?}, got {days}"
        )))
    }
}

fn parse_list_query(
    params: &[(String, String)],
    default_days: i64,
    default_sort: &str,
) -> Result<PlayStatsQuery, ApiError> {
    let range_days = parse_range_days(params, default_days)?;
    let sort = find_param(params, "sort")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_sort)
        .to_owned();
    let search = find_param(params, "search")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let page = find_param(params, "page")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(1)
        .max(1);
    let page_size = find_param(params, "pagesize")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(50)
        .clamp(1, 200);
    Ok(PlayStatsQuery {
        range_days,
        search,
        sort,
        page,
        page_size,
    })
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
    let started_at =
        (session.last_playback_check_in.timestamp() > 0).then_some(session.last_playback_check_in);
    let profile = classify_client(
        session.client.as_deref().unwrap_or(""),
        session.device_name.as_deref().unwrap_or(""),
        "",
    );

    Some(LiveSessionDto {
        platform: profile.platform,
        client_app: profile.app,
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
    RawQuery(raw): RawQuery,
) -> Result<Json<PlaybackOverviewDto>, ApiError> {
    let params = parse_raw_params(raw.as_deref());
    let range_days = parse_range_days(&params, 7)?;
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
    RawQuery(raw): RawQuery,
) -> Result<Json<PlayUserPageDto>, ApiError> {
    let params = parse_raw_params(raw.as_deref());
    let q = parse_list_query(&params, 30, "PlaysDesc")?;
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
    RawQuery(raw): RawQuery,
) -> Result<Json<PlayUserDetailDto>, ApiError> {
    let params = parse_raw_params(raw.as_deref());
    let range_days = parse_range_days(&params, 30)?;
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
    RawQuery(raw): RawQuery,
) -> Result<Json<PlayItemPageDto>, ApiError> {
    let params = parse_raw_params(raw.as_deref());
    let q = parse_list_query(&params, 30, "WatchedDesc")?;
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
    RawQuery(raw): RawQuery,
) -> Result<Json<PlayItemDetailDto>, ApiError> {
    let params = parse_raw_params(raw.as_deref());
    let range_days = parse_range_days(&params, 30)?;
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
        .route("/Ferrofin/Playback/Clients", get(get_clients))
        .route("/Ferrofin/Playback/Clients/Detail", get(get_client_detail))
        .route("/Ferrofin/Playback/Requests", get(get_requests))
        .route("/Ferrofin/Playback/Report", get(get_report))
        .route("/Ferrofin/Playback/DayLog", get(get_day_log))
        .route(
            "/Ferrofin/Playback/Settings",
            get(get_settings).post(update_settings),
        )
        .route("/Ferrofin/Playback/Prune", post(prune_history))
        .route("/Ferrofin/Playback/Export", get(export_tsv))
}

async fn get_clients(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    RawQuery(query): RawQuery,
) -> Result<Json<ClientDistributionDto>, ApiError> {
    let range = parse_range_days(&parse_raw_params(query.as_deref()), 7)?;
    let settings = state
        .web_access
        .as_ref()
        .map_or_else(Default::default, |policy| policy.client_settings());
    Ok(Json(
        stats_service(&state)?.clients(range, &settings).await?,
    ))
}

async fn get_client_detail(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    RawQuery(query): RawQuery,
) -> Result<Json<ClientDetailDto>, ApiError> {
    let params = parse_raw_params(query.as_deref());
    let range = parse_range_days(&params, 7)?;
    let app = find_param(&params, "clientapp")
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.chars().count() <= 160)
        .ok_or_else(|| {
            ApiError::BadRequest("ClientApp is required (1–160 characters)".to_owned())
        })?;
    let settings = state
        .web_access
        .as_ref()
        .map_or_else(Default::default, |policy| policy.client_settings());
    Ok(Json(
        stats_service(&state)?
            .client_detail(app, range, &settings)
            .await?,
    ))
}

async fn get_requests(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    RawQuery(query): RawQuery,
) -> Result<Json<RequestFrequencyDto>, ApiError> {
    let params = parse_raw_params(query.as_deref());
    let range_days = parse_range_days(&params, 7)?;
    let client_app = find_param(&params, "clientapp")
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.chars().count() <= 160)
        .map(str::to_owned);
    let user_id = match find_param(&params, "userid").filter(|v| !v.trim().is_empty()) {
        Some(raw) => Some(
            Uuid::parse_str(raw.trim())
                .map_err(|_| ApiError::BadRequest(format!("invalid UserId: {raw}")))?,
        ),
        None => None,
    };
    let action_kind = find_param(&params, "actionkind").and_then(ActionTraceKind::parse_opt);
    let q = RequestStatsQuery {
        range_days,
        client_app,
        user_id,
        action_kind,
    };
    Ok(Json(stats_service(&state)?.requests(q).await?))
}

fn parse_report_range_days(params: &[(String, String)], default: i64) -> Result<i64, ApiError> {
    let days = match find_param(params, "rangedays").filter(|s| !s.trim().is_empty()) {
        Some(raw) => raw
            .trim()
            .parse::<i64>()
            .map_err(|_| ApiError::BadRequest(format!("invalid RangeDays: {raw}")))?,
        None => default,
    };
    if REPORT_RANGE_DAYS.contains(&days) {
        Ok(days)
    } else {
        Err(ApiError::BadRequest(format!(
            "RangeDays must be one of {REPORT_RANGE_DAYS:?}, got {days}"
        )))
    }
}

fn parse_item_types(params: &[(String, String)]) -> Vec<String> {
    find_param(params, "itemtypes")
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 40)
                .map(str::to_owned)
                .take(20)
                .collect()
        })
        .unwrap_or_default()
}

async fn get_report(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    RawQuery(query): RawQuery,
) -> Result<Json<PlaybackReportDto>, ApiError> {
    let params = parse_raw_params(query.as_deref());
    let range_days = parse_report_range_days(&params, 30)?;
    let item_types = parse_item_types(&params);
    Ok(Json(
        stats_service(&state)?
            .report(PlaybackReportQuery {
                range_days,
                item_types,
            })
            .await?,
    ))
}

async fn get_day_log(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    RawQuery(query): RawQuery,
) -> Result<Json<PlaybackDayLogDto>, ApiError> {
    let params = parse_raw_params(query.as_deref());
    let date = find_param(&params, "date")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::BadRequest("Date (YYYY-MM-DD) is required".to_owned()))?
        .to_owned();
    let item_types = parse_item_types(&params);
    let user_id = match find_param(&params, "userid").filter(|v| !v.trim().is_empty()) {
        Some(raw) => Some(
            Uuid::parse_str(raw.trim())
                .map_err(|_| ApiError::BadRequest(format!("invalid UserId: {raw}")))?,
        ),
        None => None,
    };
    Ok(Json(
        stats_service(&state)?
            .day_log(PlaybackDayLogQuery {
                date,
                item_types,
                user_id,
            })
            .await?,
    ))
}

async fn get_settings(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
) -> Result<Json<PlaybackStatsSettingsDto>, ApiError> {
    Ok(Json(stats_service(&state)?.get_settings().await?))
}

async fn update_settings(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    Json(req): Json<UpdatePlaybackStatsSettingsDto>,
) -> Result<Json<PlaybackStatsSettingsDto>, ApiError> {
    Ok(Json(stats_service(&state)?.update_settings(req).await?))
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
struct PruneRequestDto {
    older_than_days: Option<i64>,
}

async fn prune_history(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    body: Option<Json<PruneRequestDto>>,
) -> Result<Json<PlaybackPruneResultDto>, ApiError> {
    let older_than_days = body.and_then(|Json(req)| req.older_than_days);
    Ok(Json(
        stats_service(&state)?
            .prune_history(older_than_days)
            .await?,
    ))
}

async fn export_tsv(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = parse_raw_params(query.as_deref());
    let range_days = match find_param(&params, "rangedays").filter(|s| !s.trim().is_empty()) {
        Some(raw) => {
            let v = raw
                .trim()
                .parse::<i64>()
                .map_err(|_| ApiError::BadRequest(format!("invalid RangeDays: {raw}")))?;
            if v != 0 && !REPORT_RANGE_DAYS.contains(&v) {
                return Err(ApiError::BadRequest(format!(
                    "RangeDays must be 0 or one of {REPORT_RANGE_DAYS:?}, got {v}"
                )));
            }
            v
        }
        None => 0,
    };
    let tsv = stats_service(&state)?.export_tsv(range_days).await?;
    let mut response = tsv.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/tab-separated-values; charset=utf-8"),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"ferrofin-playback-export.tsv\""),
    );
    Ok(response)
}
