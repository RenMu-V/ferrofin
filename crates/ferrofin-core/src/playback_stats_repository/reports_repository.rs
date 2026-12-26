//! SQLite queries, settings persistence, retention pruning, and TSV export for
//! the merged upstream `jellyfin-plugin-playbackreporting` analytics.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use chrono::{DateTime, Datelike as _, NaiveDate, TimeDelta, TimeZone as _, Timelike as _, Utc};
use ferrofin_db::Database;
use ferrofin_db::store::{datetime_to_db, guid_to_db};
use ferrofin_model::playback_stats::{
    BreakdownBucketDto, DailyUserSliceDto, DurationBucketDto, PlaybackDailyActivityDto,
    PlaybackDayLogDto, PlaybackLogEntryDto, PlaybackPruneResultDto, PlaybackReportDto,
    PlaybackSettingsUserDto, PlaybackStatsSettingsDto, UpdatePlaybackStatsSettingsDto,
};
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::playback_stats::{PlaybackDayLogQuery, PlaybackReportQuery};
use serde::{Deserialize, Serialize};
use sqlx::Row as _;
use uuid::Uuid;

use crate::db_error::db_err;

use super::{
    COMPLETED_EXPR, WATCHED_MS_EXPR, parse_db_datetime, parse_uuid_or_nil, shanghai_offset,
    window_bounds,
};

/// `FerrofinMeta` key storing serialized [`StoredPlaybackStatsSettings`].
const SETTINGS_META_KEY: &str = "playback_stats_settings";

/// Hard row bound per report query to keep SQLite memory bounded on huge archives.
const MAX_REPORT_EVENTS: i64 = 100_000;

/// Hard row bound for single-day drill-down logs.
const MAX_DAY_LOG_ROWS: i64 = 500;

/// Hard row bound for TSV backup exports.
const MAX_EXPORT_ROWS: i64 = 200_000;

/// Maximum per-event duration credited into hourly/weekday buckets (12 hours),
/// guarding against anomalous client seek spikes.
const MAX_HEATMAP_EVENT_MS: i64 = 12 * 3600 * 1000;

/// Upper bound of the 5-minute histogram before grouping into `120m+`.
const MAX_HISTOGRAM_BUCKET_MINUTES: i64 = 120;

/// Maximum number of top rows kept per breakdown category.
const TOP_BREAKDOWN_LIMIT: usize = 10;

/// Compact JSON persisted in `FerrofinMeta`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct StoredPlaybackStatsSettings {
    #[serde(default)]
    pub ignored_user_ids: Vec<Uuid>,
    #[serde(default)]
    pub retention_days: i64,
}

/// Loads persisted settings (falls back to empty/unlimited when unset or corrupt).
pub(crate) async fn load_stored_settings(
    db: &Database,
) -> Result<StoredPlaybackStatsSettings, ServiceError> {
    let raw = db
        .meta_get(SETTINGS_META_KEY)
        .await
        .map_err(|err| ServiceError::backend(format!("FerrofinMeta: {err}")))?;
    let Some(json) = raw else {
        return Ok(StoredPlaybackStatsSettings::default());
    };
    let mut parsed: StoredPlaybackStatsSettings = serde_json::from_str(&json).unwrap_or_default();
    parsed.retention_days = parsed.retention_days.clamp(0, 3650);
    Ok(parsed)
}

/// Returns settings plus the full user roster for the admin settings panel.
pub(crate) async fn get_settings(db: &Database) -> Result<PlaybackStatsSettingsDto, ServiceError> {
    let stored = load_stored_settings(db).await?;
    let ignored_set: HashSet<Uuid> = stored.ignored_user_ids.iter().copied().collect();

    let rows = sqlx::query(
        r#"SELECT "Id", "Username"
           FROM "Users"
           ORDER BY LOWER("Username") ASC
           LIMIT 1000"#,
    )
    .fetch_all(db.pool())
    .await
    .map_err(db_err)?;

    let mut available_users = Vec::with_capacity(rows.len());
    for row in rows {
        let id_str: String = row.try_get("Id").map_err(db_err)?;
        let name: String = row.try_get("Username").map_err(db_err)?;
        let user_id = parse_uuid_or_nil(&id_str);
        if user_id.is_nil() {
            continue;
        }
        available_users.push(PlaybackSettingsUserDto {
            user_id,
            name,
            ignored: ignored_set.contains(&user_id),
        });
    }

    Ok(PlaybackStatsSettingsDto {
        ignored_user_ids: stored.ignored_user_ids,
        retention_days: stored.retention_days,
        available_users,
    })
}

/// Validates and persists updated playback reporting settings.
pub(crate) async fn update_settings(
    db: &Database,
    req: UpdatePlaybackStatsSettingsDto,
) -> Result<PlaybackStatsSettingsDto, ServiceError> {
    if !(0..=3650).contains(&req.retention_days) {
        return Err(ServiceError::invalid_input(
            "retention_days must be between 0 and 3650",
        ));
    }
    let mut unique = BTreeSet::new();
    let ignored_user_ids: Vec<Uuid> = req
        .ignored_user_ids
        .into_iter()
        .filter(|id| !id.is_nil() && unique.insert(*id))
        .take(500)
        .collect();
    let stored = StoredPlaybackStatsSettings {
        ignored_user_ids,
        retention_days: req.retention_days,
    };
    let encoded = serde_json::to_string(&stored)
        .map_err(|err| ServiceError::backend(format!("serialize playback settings: {err}")))?;
    db.meta_set(SETTINGS_META_KEY, &encoded)
        .await
        .map_err(|err| ServiceError::backend(format!("FerrofinMeta: {err}")))?;
    get_settings(db).await
}

/// Deletes `FerrofinPlayEvents` older than `older_than_days` (or the configured
/// `retention_days` when `None`). Returns `0` when unlimited (`<= 0`).
pub(crate) async fn prune_history(
    db: &Database,
    older_than_days: Option<i64>,
) -> Result<PlaybackPruneResultDto, ServiceError> {
    let days = match older_than_days {
        Some(v) => {
            if !(1..=3650).contains(&v) {
                return Err(ServiceError::invalid_input(
                    "OlderThanDays must be between 1 and 3650",
                ));
            }
            v
        }
        None => load_stored_settings(db).await?.retention_days,
    };
    if days <= 0 {
        return Ok(PlaybackPruneResultDto {
            deleted_events: 0,
            cutoff_date: None,
        });
    }
    let cutoff_utc = Utc::now() - TimeDelta::days(days);
    let cutoff_db = datetime_to_db(cutoff_utc);
    let res = sqlx::query(
        r#"DELETE FROM "FerrofinPlayEvents"
           WHERE "StartedAt" < ?1 AND "Status" != 'playing'"#,
    )
    .bind(&cutoff_db)
    .execute(db.writer())
    .await
    .map_err(db_err)?;
    Ok(PlaybackPruneResultDto {
        deleted_events: i64::try_from(res.rows_affected()).unwrap_or(i64::MAX),
        cutoff_date: Some(
            cutoff_utc
                .with_timezone(&shanghai_offset())
                .format("%Y-%m-%d %H:%M:%S")
                .to_string(),
        ),
    })
}

/// Normalizes a Jellyfin `BaseItems.Type` class name (e.g.
/// `MediaBrowser.Controller.Entities.Movies.Movie`) into a short upstream-style
/// item type label (`Movie`, `Episode`, `Audio`, `Video`, etc.).
#[must_use]
pub(crate) fn short_item_type(raw: Option<&str>) -> String {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return "Unknown".to_owned();
    };
    let tail = text.rsplit('.').next().unwrap_or(text);
    match tail {
        "Movie" | "Episode" | "Audio" | "MusicVideo" | "Video" | "Trailer" | "LiveTvChannel"
        | "AudioBook" | "Book" => tail.to_owned(),
        other if !other.is_empty() => other.to_owned(),
        _ => "Unknown".to_owned(),
    }
}

fn sanitize_tsv_cell(text: &str) -> String {
    text.replace(['\t', '\r', '\n'], " ")
}

/// Exports play events as 9-column TSV compatible with upstream
/// `jellyfin-plugin-playbackreporting` (`DateCreated\tUserId\tItemId\tItemType\tItemName\tPlaybackMethod\tClientName\tDeviceName\tPlayDuration`).
pub(crate) async fn export_tsv(db: &Database, range_days: i64) -> Result<String, ServiceError> {
    let (start_opt, end_opt) = if range_days > 0 {
        let (s, e, _) = window_bounds(Utc::now(), range_days);
        (Some(s), Some(e))
    } else {
        (None, None)
    };

    let sql = if start_opt.is_some() {
        format!(
            r#"SELECT
                 e."StartedAt" AS "StartedAt",
                 e."UserId" AS "UserId",
                 e."ItemId" AS "ItemId",
                 b."Type" AS "ItemType",
                 COALESCE(b."Name", '') AS "ItemName",
                 b."SeriesName" AS "SeriesName",
                 COALESCE(NULLIF(e."PlayMethod", ''), 'Unknown') AS "PlayMethod",
                 COALESCE(NULLIF(e."ClientApp", ''), NULLIF(e."Client", ''), 'Unknown') AS "ClientName",
                 COALESCE(NULLIF(e."Device", ''), NULLIF(e."DeviceId", ''), 'Unknown') AS "DeviceName",
                 {WATCHED_MS_EXPR} AS "WatchedMs"
               FROM "FerrofinPlayEvents" e
               LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
               WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
               ORDER BY e."StartedAt" ASC
               LIMIT {MAX_EXPORT_ROWS}"#
        )
    } else {
        format!(
            r#"SELECT
                 e."StartedAt" AS "StartedAt",
                 e."UserId" AS "UserId",
                 e."ItemId" AS "ItemId",
                 b."Type" AS "ItemType",
                 COALESCE(b."Name", '') AS "ItemName",
                 b."SeriesName" AS "SeriesName",
                 COALESCE(NULLIF(e."PlayMethod", ''), 'Unknown') AS "PlayMethod",
                 COALESCE(NULLIF(e."ClientApp", ''), NULLIF(e."Client", ''), 'Unknown') AS "ClientName",
                 COALESCE(NULLIF(e."Device", ''), NULLIF(e."DeviceId", ''), 'Unknown') AS "DeviceName",
                 {WATCHED_MS_EXPR} AS "WatchedMs"
               FROM "FerrofinPlayEvents" e
               LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
               ORDER BY e."StartedAt" ASC
               LIMIT {MAX_EXPORT_ROWS}"#
        )
    };

    let rows = if let (Some(s), Some(e)) = (&start_opt, &end_opt) {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(s)
            .bind(e)
            .fetch_all(db.pool())
            .await
            .map_err(db_err)?
    } else {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(db.pool())
            .await
            .map_err(db_err)?
    };

    let mut out = String::with_capacity(rows.len().saturating_mul(120) + 128);
    out.push_str(
        "DateCreated\tUserId\tItemId\tItemType\tItemName\tPlaybackMethod\tClientName\tDeviceName\tPlayDuration\n",
    );
    let offset = shanghai_offset();
    for r in rows {
        let started_raw: String = r.try_get("StartedAt").map_err(db_err)?;
        let date_created = parse_db_datetime(&started_raw).map_or(started_raw, |dt| {
            dt.with_timezone(&offset)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        });
        let user_id: String = r.try_get("UserId").map_err(db_err)?;
        let item_id: String = r.try_get("ItemId").map_err(db_err)?;
        let raw_type: Option<String> = r.try_get("ItemType").map_err(db_err)?;
        let item_type = short_item_type(raw_type.as_deref());
        let name: String = r.try_get("ItemName").map_err(db_err)?;
        let series: Option<String> = r.try_get("SeriesName").map_err(db_err)?;
        let full_name = match series.filter(|s| !s.trim().is_empty()) {
            Some(series_name) if !name.is_empty() => format!("{series_name} - {name}"),
            Some(series_name) => series_name,
            None => name,
        };
        let play_method: String = r.try_get("PlayMethod").map_err(db_err)?;
        let client_name: String = r.try_get("ClientName").map_err(db_err)?;
        let device_name: String = r.try_get("DeviceName").map_err(db_err)?;
        let watched_ms: i64 = r.try_get("WatchedMs").map_err(db_err)?;
        let duration_secs = (watched_ms.max(0)) / 1000;

        let _ = writeln!(
            out,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            sanitize_tsv_cell(&date_created),
            sanitize_tsv_cell(&user_id),
            sanitize_tsv_cell(&item_id),
            sanitize_tsv_cell(&item_type),
            sanitize_tsv_cell(&full_name),
            sanitize_tsv_cell(&play_method),
            sanitize_tsv_cell(&client_name),
            sanitize_tsv_cell(&device_name),
            duration_secs,
        );
    }
    Ok(out)
}

/// Fetches `(last_item_name, last_client)` for each user in `user_ids` within
/// `[start, end)`.
pub(crate) async fn last_plays_by_user(
    db: &Database,
    user_ids: &[Uuid],
    start: &str,
    end: &str,
) -> Result<HashMap<Uuid, (Option<String>, Option<String>)>, ServiceError> {
    if user_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let want: HashSet<Uuid> = user_ids.iter().copied().collect();
    let sql = r#"SELECT
                   e."UserId" AS "UserId",
                   b."Name" AS "ItemName",
                   b."SeriesName" AS "SeriesName",
                   COALESCE(NULLIF(e."ClientApp", ''), NULLIF(e."Client", '')) AS "ClientName"
                 FROM "FerrofinPlayEvents" e
                 LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
                 WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
                 ORDER BY e."StartedAt" DESC
                 LIMIT 5000"#;
    let rows = sqlx::query(sql)
        .bind(start)
        .bind(end)
        .fetch_all(db.pool())
        .await
        .map_err(db_err)?;

    let mut map = HashMap::with_capacity(want.len());
    for r in rows {
        let uid_str: String = r.try_get("UserId").map_err(db_err)?;
        let uid = parse_uuid_or_nil(&uid_str);
        if !want.contains(&uid) || map.contains_key(&uid) {
            continue;
        }
        let item_name: Option<String> = r.try_get("ItemName").map_err(db_err)?;
        let series_name: Option<String> = r.try_get("SeriesName").map_err(db_err)?;
        let title = match (
            series_name.filter(|s| !s.trim().is_empty()),
            item_name.filter(|s| !s.trim().is_empty()),
        ) {
            (Some(s), Some(n)) => Some(format!("{s} · {n}")),
            (None, Some(n)) => Some(n),
            (Some(s), None) => Some(s),
            (None, None) => None,
        };
        let client: Option<String> = r.try_get("ClientName").map_err(db_err)?;
        map.insert(uid, (title, client));
        if map.len() == want.len() {
            break;
        }
    }
    Ok(map)
}

/// Splits a playback event starting at `local_start` (`+08:00`) with duration
/// `watched_ms` accurately across hour and weekday boundaries, matching upstream
/// `ActivityRepository.GetHourlyUsageReport`.
fn accumulate_hourly(
    local_start: DateTime<chrono::FixedOffset>,
    watched_ms: i64,
    weekday_ms: &mut [i64; 7],
    hour_ms: &mut [i64; 24],
    heatmap_ms: &mut [[i64; 24]; 7],
) {
    let mut remaining = watched_ms.clamp(0, MAX_HEATMAP_EVENT_MS);
    if remaining == 0 {
        return;
    }
    let mut cursor = local_start;
    let elapsed_in_hour_ms =
        i64::from(cursor.minute()) * 60_000 + i64::from(cursor.second()) * 1000;
    let mut left_in_hour_ms = (3_600_000 - elapsed_in_hour_ms).max(1000);

    while remaining > 0 {
        let wd = usize::try_from(cursor.weekday().num_days_from_sunday()).unwrap_or(0) % 7;
        let hr = usize::try_from(cursor.hour()).unwrap_or(0) % 24;
        let slice = remaining.min(left_in_hour_ms);
        weekday_ms[wd] = weekday_ms[wd].saturating_add(slice);
        hour_ms[hr] = hour_ms[hr].saturating_add(slice);
        heatmap_ms[wd][hr] = heatmap_ms[wd][hr].saturating_add(slice);
        remaining -= slice;
        left_in_hour_ms = 3_600_000;
        cursor += TimeDelta::hours(1);
    }
}

fn sorted_buckets(map: HashMap<String, (i64, i64)>, limit: usize) -> Vec<BreakdownBucketDto> {
    let mut list: Vec<BreakdownBucketDto> = map
        .into_iter()
        .map(|(label, (plays, watched_ms))| BreakdownBucketDto {
            label,
            plays,
            watched_ms,
        })
        .collect();
    list.sort_by(|a, b| {
        b.watched_ms
            .cmp(&a.watched_ms)
            .then_with(|| b.plays.cmp(&a.plays))
            .then_with(|| a.label.cmp(&b.label))
    });
    list.truncate(limit);
    list
}

/// Computes all merged Playback Reporting analytics in a single bounded pass.
#[allow(clippy::too_many_lines)]
pub(crate) async fn report(
    db: &Database,
    q: &PlaybackReportQuery,
) -> Result<PlaybackReportDto, ServiceError> {
    let (start, end, dates) = window_bounds(Utc::now(), q.range_days);
    let stored = load_stored_settings(db).await?;
    let ignored: HashSet<Uuid> = stored.ignored_user_ids.into_iter().collect();
    let type_filter: HashSet<String> = q
        .item_types
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let sql = format!(
        r#"SELECT
             e."StartedAt" AS "StartedAt",
             e."UserId" AS "UserId",
             COALESCE(u."Username", '') AS "UserName",
             b."Type" AS "ItemType",
             COALESCE(b."Name", '') AS "ItemName",
             b."SeriesName" AS "SeriesName",
             COALESCE(NULLIF(e."PlayMethod", ''), 'Unknown') AS "PlayMethod",
             COALESCE(NULLIF(e."ClientApp", ''), NULLIF(e."Client", ''), 'Unknown') AS "ClientName",
             COALESCE(NULLIF(e."Device", ''), NULLIF(e."DeviceId", ''), 'Unknown') AS "DeviceName",
             {WATCHED_MS_EXPR} AS "WatchedMs"
           FROM "FerrofinPlayEvents" e
           LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
           LEFT JOIN "Users" u ON u."Id" = e."UserId"
           WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
           ORDER BY e."StartedAt" ASC
           LIMIT {MAX_REPORT_EVENTS}"#
    );

    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&start)
        .bind(&end)
        .fetch_all(db.pool())
        .await
        .map_err(db_err)?;

    let offset = shanghai_offset();
    let mut available_types = BTreeSet::<String>::new();
    let mut daily_map: HashMap<String, (i64, i64, HashMap<Uuid, (String, i64, i64)>)> =
        HashMap::with_capacity(dates.len());
    let mut play_methods = HashMap::<String, (i64, i64)>::new();
    let mut item_types = HashMap::<String, (i64, i64)>::new();
    let mut clients = HashMap::<String, (i64, i64)>::new();
    let mut devices = HashMap::<String, (i64, i64)>::new();
    let mut tv_shows = HashMap::<String, (i64, i64)>::new();
    let mut movies = HashMap::<String, (i64, i64)>::new();
    let mut weekday_ms = [0_i64; 7];
    let mut hour_ms = [0_i64; 24];
    let mut heatmap_ms = [[0_i64; 24]; 7];
    let mut histogram = BTreeMap::<i64, i64>::new();
    let mut total_plays: i64 = 0;
    let mut total_watched_ms: i64 = 0;

    for r in rows {
        let user_id_str: String = r.try_get("UserId").map_err(db_err)?;
        let user_id = parse_uuid_or_nil(&user_id_str);
        if ignored.contains(&user_id) {
            continue;
        }
        let raw_type: Option<String> = r.try_get("ItemType").map_err(db_err)?;
        let item_type = short_item_type(raw_type.as_deref());
        available_types.insert(item_type.clone());
        if !type_filter.is_empty() && !type_filter.contains(&item_type.to_ascii_lowercase()) {
            continue;
        }

        let started_raw: String = r.try_get("StartedAt").map_err(db_err)?;
        let Some(started_utc) = parse_db_datetime(&started_raw) else {
            continue;
        };
        let local_start = started_utc.with_timezone(&offset);
        let day_key = local_start.date_naive().format("%Y-%m-%d").to_string();
        let watched_ms = r.try_get::<i64, _>("WatchedMs").map_err(db_err)?.max(0);
        let user_name: String = r.try_get("UserName").map_err(db_err)?;
        let item_name: String = r.try_get("ItemName").map_err(db_err)?;
        let series_name: Option<String> = r.try_get("SeriesName").map_err(db_err)?;
        let play_method: String = r.try_get("PlayMethod").map_err(db_err)?;
        let client_name: String = r.try_get("ClientName").map_err(db_err)?;
        let device_name: String = r.try_get("DeviceName").map_err(db_err)?;

        total_plays += 1;
        total_watched_ms = total_watched_ms.saturating_add(watched_ms);

        // Daily activity & per-user slices
        let day_entry = daily_map
            .entry(day_key)
            .or_insert_with(|| (0, 0, HashMap::new()));
        day_entry.0 += 1;
        day_entry.1 = day_entry.1.saturating_add(watched_ms);
        let u_slice = day_entry
            .2
            .entry(user_id)
            .or_insert_with(|| (user_name, 0, 0));
        u_slice.1 += 1;
        u_slice.2 = u_slice.2.saturating_add(watched_ms);

        // Breakdowns
        for (map, key) in [
            (&mut play_methods, play_method),
            (&mut item_types, item_type.clone()),
            (&mut clients, client_name),
            (&mut devices, device_name),
        ] {
            let bucket = map.entry(key).or_insert((0, 0));
            bucket.0 += 1;
            bucket.1 = bucket.1.saturating_add(watched_ms);
        }

        if item_type == "Episode" {
            let show_title = series_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map_or_else(
                    || {
                        item_name
                            .split(" - ")
                            .next()
                            .unwrap_or(&item_name)
                            .trim()
                            .to_owned()
                    },
                    str::to_owned,
                );
            if !show_title.is_empty() {
                let b = tv_shows.entry(show_title).or_insert((0, 0));
                b.0 += 1;
                b.1 = b.1.saturating_add(watched_ms);
            }
        } else if item_type == "Movie" && !item_name.trim().is_empty() {
            let b = movies.entry(item_name).or_insert((0, 0));
            b.0 += 1;
            b.1 = b.1.saturating_add(watched_ms);
        }

        // 7x24 hourly heatmap (exact cross-hour split)
        accumulate_hourly(
            local_start,
            watched_ms,
            &mut weekday_ms,
            &mut hour_ms,
            &mut heatmap_ms,
        );

        // 5-minute watch duration histogram
        let mins = watched_ms / 60_000;
        let bucket_min = ((mins / 5) * 5).min(MAX_HISTOGRAM_BUCKET_MINUTES);
        *histogram.entry(bucket_min).or_insert(0) += 1;
    }

    let daily_activity = dates
        .into_iter()
        .map(|date| {
            if let Some((plays, watched_ms, users)) = daily_map.remove(&date) {
                let unique_users = i64::try_from(users.len()).unwrap_or(i64::MAX);
                let mut by_user: Vec<DailyUserSliceDto> = users
                    .into_iter()
                    .map(|(user_id, (user_name, u_plays, u_ms))| DailyUserSliceDto {
                        user_id,
                        user_name,
                        plays: u_plays,
                        watched_ms: u_ms,
                    })
                    .collect();
                by_user.sort_by(|a, b| {
                    b.watched_ms
                        .cmp(&a.watched_ms)
                        .then_with(|| b.plays.cmp(&a.plays))
                        .then_with(|| a.user_name.cmp(&b.user_name))
                });
                PlaybackDailyActivityDto {
                    date,
                    plays,
                    watched_ms,
                    unique_users,
                    by_user,
                }
            } else {
                PlaybackDailyActivityDto {
                    date,
                    plays: 0,
                    watched_ms: 0,
                    unique_users: 0,
                    by_user: Vec::new(),
                }
            }
        })
        .collect();

    let duration_histogram = histogram
        .into_iter()
        .map(|(bucket_minutes, plays)| {
            let label = if bucket_minutes >= MAX_HISTOGRAM_BUCKET_MINUTES {
                format!("{MAX_HISTOGRAM_BUCKET_MINUTES}m+")
            } else {
                format!("{bucket_minutes}-{}m", bucket_minutes + 4)
            };
            DurationBucketDto {
                bucket_minutes,
                label,
                plays,
            }
        })
        .collect();

    Ok(PlaybackReportDto {
        range_days: q.range_days,
        total_plays,
        total_watched_ms,
        available_item_types: available_types.into_iter().collect(),
        daily_activity,
        play_methods: sorted_buckets(play_methods, TOP_BREAKDOWN_LIMIT),
        item_types: sorted_buckets(item_types, TOP_BREAKDOWN_LIMIT),
        clients: sorted_buckets(clients, TOP_BREAKDOWN_LIMIT),
        devices: sorted_buckets(devices, TOP_BREAKDOWN_LIMIT),
        top_tv_shows: sorted_buckets(tv_shows, TOP_BREAKDOWN_LIMIT),
        top_movies: sorted_buckets(movies, TOP_BREAKDOWN_LIMIT),
        weekday_ms: weekday_ms.to_vec(),
        hour_ms: hour_ms.to_vec(),
        heatmap_ms: heatmap_ms.iter().map(|row| row.to_vec()).collect(),
        duration_histogram,
    })
}

/// Returns per-session playback logs for one `+08:00` calendar date.
pub(crate) async fn day_log(
    db: &Database,
    q: &PlaybackDayLogQuery,
) -> Result<PlaybackDayLogDto, ServiceError> {
    let date = NaiveDate::parse_from_str(q.date.trim(), "%Y-%m-%d").map_err(|_| {
        ServiceError::invalid_input(format!("invalid Date (YYYY-MM-DD): {}", q.date))
    })?;
    let offset = shanghai_offset();
    let start_utc = offset
        .from_local_datetime(&date.and_hms_opt(0, 0, 0).expect("00:00:00"))
        .single()
        .expect("fixed offset is unambiguous")
        .with_timezone(&Utc);
    let end_utc = start_utc + TimeDelta::days(1);
    let start_db = datetime_to_db(start_utc);
    let end_db = datetime_to_db(end_utc);

    let stored = load_stored_settings(db).await?;
    let ignored: HashSet<Uuid> = stored.ignored_user_ids.into_iter().collect();
    let type_filter: HashSet<String> = q
        .item_types
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let sql = if q.user_id.is_some() {
        format!(
            r#"SELECT
                 e."StartedAt" AS "StartedAt",
                 e."UserId" AS "UserId",
                 COALESCE(u."Username", '') AS "UserName",
                 e."ItemId" AS "ItemId",
                 COALESCE(b."Name", '') AS "ItemName",
                 b."SeriesName" AS "SeriesName",
                 b."Type" AS "ItemType",
                 e."PlayMethod" AS "PlayMethod",
                 COALESCE(NULLIF(e."ClientApp", ''), NULLIF(e."Client", ''), 'Unknown') AS "ClientName",
                 COALESCE(NULLIF(e."Device", ''), NULLIF(e."DeviceId", ''), 'Unknown') AS "DeviceName",
                 {WATCHED_MS_EXPR} AS "WatchedMs",
                 {COMPLETED_EXPR} AS "Completed"
               FROM "FerrofinPlayEvents" e
               LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
               LEFT JOIN "Users" u ON u."Id" = e."UserId"
               WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2 AND e."UserId" = ?3
               ORDER BY e."StartedAt" DESC
               LIMIT {MAX_DAY_LOG_ROWS}"#
        )
    } else {
        format!(
            r#"SELECT
                 e."StartedAt" AS "StartedAt",
                 e."UserId" AS "UserId",
                 COALESCE(u."Username", '') AS "UserName",
                 e."ItemId" AS "ItemId",
                 COALESCE(b."Name", '') AS "ItemName",
                 b."SeriesName" AS "SeriesName",
                 b."Type" AS "ItemType",
                 e."PlayMethod" AS "PlayMethod",
                 COALESCE(NULLIF(e."ClientApp", ''), NULLIF(e."Client", ''), 'Unknown') AS "ClientName",
                 COALESCE(NULLIF(e."Device", ''), NULLIF(e."DeviceId", ''), 'Unknown') AS "DeviceName",
                 {WATCHED_MS_EXPR} AS "WatchedMs",
                 {COMPLETED_EXPR} AS "Completed"
               FROM "FerrofinPlayEvents" e
               LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
               LEFT JOIN "Users" u ON u."Id" = e."UserId"
               WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
               ORDER BY e."StartedAt" DESC
               LIMIT {MAX_DAY_LOG_ROWS}"#
        )
    };

    let rows = if let Some(uid) = q.user_id {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&start_db)
            .bind(&end_db)
            .bind(guid_to_db(uid))
            .fetch_all(db.pool())
            .await
            .map_err(db_err)?
    } else {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(&start_db)
            .bind(&end_db)
            .fetch_all(db.pool())
            .await
            .map_err(db_err)?
    };

    let mut items = Vec::with_capacity(rows.len());
    for r in rows {
        let user_id_str: String = r.try_get("UserId").map_err(db_err)?;
        let user_id = parse_uuid_or_nil(&user_id_str);
        if q.user_id.is_none() && ignored.contains(&user_id) {
            continue;
        }
        let raw_type: Option<String> = r.try_get("ItemType").map_err(db_err)?;
        let item_type = short_item_type(raw_type.as_deref());
        if !type_filter.is_empty() && !type_filter.contains(&item_type.to_ascii_lowercase()) {
            continue;
        }
        let started_raw: String = r.try_get("StartedAt").map_err(db_err)?;
        let Some(started_at) = parse_db_datetime(&started_raw) else {
            continue;
        };
        let item_id_str: String = r.try_get("ItemId").map_err(db_err)?;
        items.push(PlaybackLogEntryDto {
            started_at,
            user_id,
            user_name: r.try_get("UserName").map_err(db_err)?,
            item_id: parse_uuid_or_nil(&item_id_str),
            item_name: r.try_get("ItemName").map_err(db_err)?,
            series_name: r.try_get("SeriesName").map_err(db_err)?,
            item_type,
            play_method: r.try_get("PlayMethod").map_err(db_err)?,
            client: r.try_get("ClientName").map_err(db_err)?,
            device_name: r.try_get("DeviceName").map_err(db_err)?,
            watched_ms: r.try_get::<i64, _>("WatchedMs").map_err(db_err)?.max(0),
            completed: r.try_get::<i64, _>("Completed").map_err(db_err)? != 0,
        });
    }

    let total = i64::try_from(items.len()).unwrap_or(i64::MAX);
    Ok(PlaybackDayLogDto {
        date: date.format("%Y-%m-%d").to_string(),
        total,
        items,
    })
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDateTime;
    use ferrofin_db::entities::base_items::BaseItemEntity;
    use ferrofin_traits::client_access::classify_client;
    use ferrofin_traits::persistence::ItemPersistenceService as _;
    use ferrofin_traits::playback_stats::{PlayStart, PlayStop};

    use super::*;
    use crate::item_persistence_service::FerrofinItemPersistenceService;
    use crate::playback_stats_repository::{Event, apply_batch};

    async fn seed_user(db: &Database, id: Uuid, username: &str) {
        sqlx::query(
            r#"INSERT INTO "Users"
               ("Id","Username","NormalizedUsername","InternalId","RowVersion",
                "AuthenticationProviderId","PasswordResetProviderId",
                "PlayDefaultAudioTrack","DisplayMissingEpisodes","SubtitleMode",
                "DisplayCollectionsView","EnableLocalPassword","HidePlayedInLatest",
                "RememberAudioSelections","RememberSubtitleSelections",
                "EnableNextEpisodeAutoPlay","InvalidLoginAttemptCount",
                "EnableAutoLogin","MaxActiveSessions","EnableUserPreferenceAccess",
                "MustUpdatePassword","SyncPlayAccess","RemoteClientBitrateLimit")
               VALUES (?1,?2,?3,1,0,'default','default',1,0,0,0,1,0,1,1,1,0,0,0,1,0,0,0)"#,
        )
        .bind(guid_to_db(id))
        .bind(username)
        .bind(username.to_ascii_uppercase())
        .execute(db.writer())
        .await
        .unwrap();
    }

    #[test]
    fn hourly_split_crosses_hour_and_midnight_accurately() {
        let offset = shanghai_offset();
        // Saturday 2026-12-26 23:40:00 +08:00, watched 50 minutes (20m Sat 23h + 30m Sun 00h)
        let naive = NaiveDateTime::parse_from_str("2026-12-26 23:40:00", "%Y-%m-%d %H:%M:%S")
            .expect("valid datetime");
        let start = offset.from_local_datetime(&naive).single().expect("local");
        let mut wd = [0_i64; 7];
        let mut hr = [0_i64; 24];
        let mut hm = [[0_i64; 24]; 7];
        accumulate_hourly(start, 50 * 60_000, &mut wd, &mut hr, &mut hm);

        assert_eq!(hm[6][23], 20 * 60_000);
        assert_eq!(hm[0][0], 30 * 60_000);
        assert_eq!(wd[6], 20 * 60_000);
        assert_eq!(wd[0], 30 * 60_000);
        assert_eq!(hr[23], 20 * 60_000);
        assert_eq!(hr[0], 30 * 60_000);
    }

    #[tokio::test]
    async fn report_settings_ignore_export_and_prune_work_end_to_end() {
        let db = Database::connect_in_memory().await.unwrap();
        db.run_migrations().await.unwrap();

        let alice = Uuid::from_u128(0xA1);
        let bob = Uuid::from_u128(0xB2);
        seed_user(&db, alice, "alice").await;
        seed_user(&db, bob, "bob").await;

        let movie_id = Uuid::from_u128(0x1001);
        let ep_id = Uuid::from_u128(0x1002);
        FerrofinItemPersistenceService::new(db.clone())
            .save_items(&[
                BaseItemEntity {
                    id: guid_to_db(movie_id),
                    type_: "MediaBrowser.Controller.Entities.Movies.Movie".to_owned(),
                    name: Some("Dune".to_owned()),
                    run_time_ticks: Some(7200 * 10_000_000),
                    ..Default::default()
                },
                BaseItemEntity {
                    id: guid_to_db(ep_id),
                    type_: "MediaBrowser.Controller.Entities.TV.Episode".to_owned(),
                    name: Some("Pilot".to_owned()),
                    series_name: Some("Severance".to_owned()),
                    run_time_ticks: Some(3600 * 10_000_000),
                    ..Default::default()
                },
            ])
            .await
            .unwrap();

        let now = Utc::now();
        let old = now - TimeDelta::days(100);
        let profile = classify_client("Infuse-Direct", "Apple TV", "");
        apply_batch(
            &db,
            &[
                Event::Start(PlayStart {
                    profile: Some(profile.clone()),
                    play_key: "k1".to_owned(),
                    user_id: alice,
                    item_id: movie_id,
                    position_ticks: 0,
                    play_method: Some("DirectPlay".to_owned()),
                    client: Some("Infuse".to_owned()),
                    device_id: Some("atv".to_owned()),
                    at: now - TimeDelta::minutes(40),
                }),
                Event::Stop(PlayStop {
                    profile: Some(profile.clone()),
                    play_key: "k1".to_owned(),
                    position_ticks: Some(1800 * 10_000_000), // 30m
                    user_id: Some(alice),
                    item_id: Some(movie_id),
                    client: Some("Infuse".to_owned()),
                    device_id: Some("atv".to_owned()),
                    at: now - TimeDelta::minutes(10),
                }),
                Event::Start(PlayStart {
                    profile: Some(profile.clone()),
                    play_key: "k2".to_owned(),
                    user_id: bob,
                    item_id: ep_id,
                    position_ticks: 0,
                    play_method: Some("Transcode".to_owned()),
                    client: Some("Infuse".to_owned()),
                    device_id: Some("atv".to_owned()),
                    at: now - TimeDelta::minutes(20),
                }),
                Event::Stop(PlayStop {
                    profile: Some(profile.clone()),
                    play_key: "k2".to_owned(),
                    position_ticks: Some(600 * 10_000_000), // 10m
                    user_id: Some(bob),
                    item_id: Some(ep_id),
                    client: Some("Infuse".to_owned()),
                    device_id: Some("atv".to_owned()),
                    at: now - TimeDelta::minutes(10),
                }),
                Event::Start(PlayStart {
                    profile: Some(profile),
                    play_key: "old".to_owned(),
                    user_id: alice,
                    item_id: movie_id,
                    position_ticks: 0,
                    play_method: Some("DirectPlay".to_owned()),
                    client: Some("Infuse".to_owned()),
                    device_id: Some("atv".to_owned()),
                    at: old,
                }),
                Event::Stop(PlayStop {
                    profile: None,
                    play_key: "old".to_owned(),
                    position_ticks: Some(300 * 10_000_000),
                    user_id: Some(alice),
                    item_id: Some(movie_id),
                    client: Some("Infuse".to_owned()),
                    device_id: Some("atv".to_owned()),
                    at: old + TimeDelta::minutes(5),
                }),
            ],
        )
        .await
        .unwrap();

        let full = report(
            &db,
            &PlaybackReportQuery {
                range_days: 7,
                item_types: Vec::new(),
            },
        )
        .await
        .unwrap();
        assert_eq!(full.total_plays, 2);
        assert_eq!(full.top_movies.len(), 1);
        assert_eq!(full.top_movies[0].label, "Dune");
        assert_eq!(full.top_tv_shows.len(), 1);
        assert_eq!(full.top_tv_shows[0].label, "Severance");
        assert!(
            full.duration_histogram
                .iter()
                .any(|b| b.bucket_minutes == 30)
        );

        // Ignore bob -> only alice's movie remains
        let updated = update_settings(
            &db,
            UpdatePlaybackStatsSettingsDto {
                ignored_user_ids: vec![bob],
                retention_days: 90,
            },
        )
        .await
        .unwrap();
        assert_eq!(updated.retention_days, 90);
        assert_eq!(updated.ignored_user_ids, vec![bob]);

        let filtered = report(
            &db,
            &PlaybackReportQuery {
                range_days: 7,
                item_types: Vec::new(),
            },
        )
        .await
        .unwrap();
        assert_eq!(filtered.total_plays, 1);
        assert!(filtered.top_tv_shows.is_empty());

        // Export TSV contains header + 3 rows
        let tsv = export_tsv(&db, 0).await.unwrap();
        assert_eq!(tsv.lines().count(), 4);
        assert!(tsv.contains("Severance - Pilot"));

        // Prune using configured retention (90 days) deletes the 100-day-old row
        let pruned = prune_history(&db, None).await.unwrap();
        assert_eq!(pruned.deleted_events, 1);
    }
}
