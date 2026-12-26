//! SQLite persistence and aggregation queries for [`crate::playback_stats::FerrofinPlaybackStats`].

use std::collections::HashMap;

use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeDelta, TimeZone, Utc};
use ferrofin_db::Database;
use ferrofin_db::store::{datetime_to_db, guid_to_db};
use ferrofin_model::playback_stats::{
    PlayDailyDto, PlayItemDetailDto, PlayItemPageDto, PlayItemRowDto, PlayItemUserDto,
    PlayRecentDto, PlayUserDetailDto, PlayUserPageDto, PlayUserRowDto, PlaybackOverviewDto,
    TopItemDto, TopTrafficUserDto, TopUserDto,
};
use ferrofin_traits::client_access::ClientProfile;
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::playback_stats::{
    PlayProgress, PlayStart, PlayStatsQuery, PlayStop, RequestSample, STALE_MINUTES, TICKS_PER_MS,
    TZ_OFFSET_SECS, TrafficSample,
};
use sqlx::Row;
use tracing::warn;
use uuid::Uuid;

use crate::db_error::db_err;

pub(crate) mod clients_repository;
pub(crate) mod reports_repository;
pub(crate) mod requests_repository;

#[derive(Clone, Copy, Default)]
struct TrafficRollup {
    bytes: i64,
    media: i64,
    requests: i64,
    at: DateTime<Utc>,
}

impl TrafficRollup {
    fn add(&mut self, sample: &TrafficSample) {
        self.bytes = self.bytes.saturating_add(sample.bytes_sent);
        self.media = self.media.saturating_add(sample.media_bytes_sent.max(0));
        self.requests = self.requests.saturating_add(sample.request_count.max(0));
        self.at = self.at.max(sample.at);
    }
}

/// SQL expression computing progress-based watched duration in milliseconds,
/// clamped to `[0, RunTimeTicks / 10_000]` when `RunTimeTicks > 0`.
const WATCHED_MS_EXPR: &str = r#"MIN(
    MAX(0, e."MaxPositionTicks" - e."StartPositionTicks") / 10000,
    CASE
        WHEN b."RunTimeTicks" > 0
            THEN b."RunTimeTicks" / 10000
        ELSE 9223372036854775807
    END
)"#;

/// SQL predicate evaluating whether a play event reached the 90% completion bar.
const COMPLETED_EXPR: &str = r#"CASE
    WHEN b."RunTimeTicks" > 0
         AND e."MaxPositionTicks" * 10 >= b."RunTimeTicks" * 9
        THEN 1
    ELSE 0
END"#;

/// SQL expression converting UTC `StartedAt` (`YYYY-MM-DD HH:MM:SS[.fff]`) to
/// a `+08:00` calendar date (`YYYY-MM-DD`) without sub-second rounding drift.
const SHANGHAI_DATE_EXPR: &str =
    r#"substr(datetime(substr(e."StartedAt", 1, 19), '+8 hours'), 1, 10)"#;

/// One queued write event, stamped at submission time.
pub(crate) enum Event {
    Start(PlayStart),
    Progress(PlayProgress),
    Stop(PlayStop),
    Traffic(TrafficSample),
    Request(RequestSample, i64),
}

/// Marks stale `playing` sessions (older than [`STALE_MINUTES`] before `now`)
/// as `abandoned` with `StoppedAt = LastReportAt`.
pub(crate) async fn sweep_stale_at(db: &Database, now: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    let cutoff = datetime_to_db(now - TimeDelta::minutes(STALE_MINUTES));
    let res = sqlx::query(
        r#"UPDATE "FerrofinPlayEvents"
           SET "Status" = 'abandoned', "StoppedAt" = "LastReportAt"
           WHERE "Status" = 'playing' AND "LastReportAt" < ?1"#,
    )
    .bind(cutoff)
    .execute(db.writer())
    .await?;
    Ok(res.rows_affected())
}

#[allow(clippy::too_many_lines)]
pub(crate) async fn apply_batch(db: &Database, batch: &[Event]) -> Result<(), sqlx::Error> {
    let mut tx = db.writer().begin().await?;
    let mut traffic_rollups = HashMap::<(Uuid, String), TrafficRollup>::new();
    let mut client_rollups = HashMap::<(Uuid, String, &ClientProfile), TrafficRollup>::new();
    let mut request_rollups =
        HashMap::<requests_repository::RequestRollupKey, requests_repository::RequestRollup>::new();
    let mut rate_rollups =
        HashMap::<requests_repository::RateRollupKey, requests_repository::RateRollup>::new();
    for event in batch {
        match event {
            Event::Start(ev) => apply_start(&mut tx, ev).await?,
            Event::Progress(ev) => apply_progress(&mut tx, ev).await?,
            Event::Stop(ev) => apply_stop(&mut tx, ev).await?,
            Event::Traffic(ev) => {
                if ev.user_id.is_nil() || ev.bytes_sent <= 0 {
                    continue;
                }
                let day = shanghai_day(ev.at);
                traffic_rollups
                    .entry((ev.user_id, day.clone()))
                    .or_insert_with(|| TrafficRollup {
                        at: ev.at,
                        ..TrafficRollup::default()
                    })
                    .add(ev);
                client_rollups
                    .entry((ev.user_id, day.clone(), &ev.profile))
                    .or_insert_with(|| TrafficRollup {
                        at: ev.at,
                        ..TrafficRollup::default()
                    })
                    .add(ev);
                if let (Some(category), Some(endpoint)) = (ev.category, ev.endpoint.as_ref()) {
                    let key = requests_repository::RequestRollupKey {
                        day,
                        user_id: Some(ev.user_id),
                        platform: ev.profile.platform,
                        client_app: ev.profile.app.clone(),
                        category,
                        endpoint: endpoint.clone(),
                    };
                    let entry = request_rollups.entry(key).or_insert_with(|| {
                        requests_repository::RequestRollup {
                            at: ev.at,
                            ..requests_repository::RequestRollup::default()
                        }
                    });
                    entry.bytes = entry.bytes.saturating_add(ev.bytes_sent);
                    entry.at = entry.at.max(ev.at);
                }
            }
            Event::Request(ev, observed_rpm) => {
                let day = shanghai_day(ev.at);
                let is_err = i64::from(ev.status_code >= 400);
                let req_key = requests_repository::RequestRollupKey {
                    day: day.clone(),
                    user_id: ev.user_id.filter(|u| !u.is_nil()),
                    platform: ev.profile.platform,
                    client_app: ev.profile.app.clone(),
                    category: ev.category,
                    endpoint: ev.endpoint.clone(),
                };
                let entry = request_rollups.entry(req_key).or_insert_with(|| {
                    requests_repository::RequestRollup {
                        at: ev.at,
                        ..requests_repository::RequestRollup::default()
                    }
                });
                entry.requests = entry.requests.saturating_add(1);
                entry.errors = entry.errors.saturating_add(is_err);
                entry.at = entry.at.max(ev.at);

                let rate_key = requests_repository::RateRollupKey {
                    day,
                    platform: ev.profile.platform,
                    client_app: ev.profile.app.clone(),
                };
                let rate = rate_rollups.entry(rate_key).or_insert_with(|| {
                    requests_repository::RateRollup {
                        peak_rpm: *observed_rpm,
                        peak_at: ev.at,
                        at: ev.at,
                        ..requests_repository::RateRollup::default()
                    }
                });
                if *observed_rpm > rate.peak_rpm {
                    rate.peak_rpm = *observed_rpm;
                    rate.peak_at = ev.at;
                }
                rate.requests = rate.requests.saturating_add(1);
                rate.errors = rate.errors.saturating_add(is_err);
                rate.at = rate.at.max(ev.at);
            }
        }
    }
    for ((user_id, day), rollup) in traffic_rollups {
        apply_traffic(&mut tx, user_id, &day, rollup).await?;
    }
    for ((user_id, day, profile), rollup) in client_rollups {
        clients_repository::apply_traffic(&mut tx, user_id, &day, profile, rollup).await?;
    }
    for (key, rollup) in request_rollups {
        requests_repository::apply_request_rollup(&mut tx, &key, rollup).await?;
    }
    for (key, rollup) in rate_rollups {
        requests_repository::apply_rate_rollup(&mut tx, &key, rollup).await?;
    }
    tx.commit().await
}

async fn apply_traffic(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    user_id: Uuid,
    day: &str,
    rollup: TrafficRollup,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "FerrofinUserTrafficDaily"
           ("UserId", "Day", "BytesSent", "MediaBytesSent", "RequestCount", "LastTrafficAt")
           SELECT u."Id", ?2, ?3, ?4, ?5, ?6
           FROM "Users" u
           WHERE u."Id" = ?1
           ON CONFLICT("UserId", "Day") DO UPDATE SET
             "BytesSent"      = "FerrofinUserTrafficDaily"."BytesSent"      + excluded."BytesSent",
             "MediaBytesSent" = "FerrofinUserTrafficDaily"."MediaBytesSent" + excluded."MediaBytesSent",
             "RequestCount"   = "FerrofinUserTrafficDaily"."RequestCount"   + excluded."RequestCount",
             "LastTrafficAt"  = MAX("FerrofinUserTrafficDaily"."LastTrafficAt", excluded."LastTrafficAt")"#,
    )
    .bind(guid_to_db(user_id))
    .bind(day)
    .bind(rollup.bytes)
    .bind(rollup.media)
    .bind(rollup.requests)
    .bind(datetime_to_db(rollup.at))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn apply_start(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    ev: &PlayStart,
) -> Result<(), sqlx::Error> {
    if ev.user_id.is_nil() {
        warn!(play_key = %ev.play_key, "skipping play start with nil user id");
        return Ok(());
    }
    let at = datetime_to_db(ev.at);
    let pos = ev.position_ticks.max(0);
    sqlx::query(
        r#"INSERT INTO "FerrofinPlayEvents"
           ("PlayKey","UserId","ItemId","StartedAt","LastReportAt",
            "StartPositionTicks","MaxPositionTicks","PlayMethod",
            "Client","DeviceId","Status","Device","Platform","ClientApp","UserAgent")
           VALUES (?1,?2,?3,?4,?4,?5,?5,?6,?7,?8,'playing',?9,?10,?11,?12)
           ON CONFLICT("PlayKey") DO UPDATE SET
             "StartedAt"          = excluded."StartedAt",
             "StartPositionTicks" = excluded."StartPositionTicks",
             "MaxPositionTicks"   = MAX("FerrofinPlayEvents"."MaxPositionTicks", excluded."MaxPositionTicks"),
             "PlayMethod"         = excluded."PlayMethod",
             "Client"             = excluded."Client",
             "DeviceId"           = excluded."DeviceId",
             "Device"             = excluded."Device",
             "Platform"           = excluded."Platform",
             "ClientApp"          = excluded."ClientApp",
             "UserAgent"          = excluded."UserAgent",
             "LastReportAt"       = excluded."LastReportAt",
             "StoppedAt"          = NULL,
             "Status"             = 'playing'"#,
    )
    .bind(&ev.play_key)
    .bind(guid_to_db(ev.user_id))
    .bind(guid_to_db(ev.item_id))
    .bind(&at)
    .bind(pos)
    .bind(&ev.play_method)
    .bind(ev.profile.as_ref().map(|p| p.raw_client.as_str()).or(ev.client.as_deref()))
    .bind(&ev.device_id)
    .bind(ev.profile.as_ref().map(|p| p.device.as_str()))
    .bind(ev.profile.as_ref().map(|p| p.platform.as_str()))
    .bind(ev.profile.as_ref().map(|p| p.app.as_str()))
    .bind(ev.profile.as_ref().map(|p| p.user_agent.as_str()))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn apply_progress(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    ev: &PlayProgress,
) -> Result<(), sqlx::Error> {
    let at = datetime_to_db(ev.at);
    let pos = ev.position_ticks.max(0);
    let res = sqlx::query(
        r#"UPDATE "FerrofinPlayEvents"
           SET "MaxPositionTicks" = MAX("MaxPositionTicks", ?2),
               "LastReportAt"     = ?3
           WHERE "PlayKey" = ?1"#,
    )
    .bind(&ev.play_key)
    .bind(pos)
    .bind(&at)
    .execute(&mut **tx)
    .await?;
    if res.rows_affected() == 0 {
        if let (Some(user_id), Some(item_id)) = (ev.user_id, ev.item_id)
            && !user_id.is_nil()
        {
            sqlx::query(
                r#"INSERT INTO "FerrofinPlayEvents"
                   ("PlayKey","UserId","ItemId","StartedAt","LastReportAt",
                    "StartPositionTicks","MaxPositionTicks","PlayMethod",
                    "Client","DeviceId","Status","Device","Platform","ClientApp","UserAgent")
                   VALUES (?1,?2,?3,?4,?4,?5,?5,?6,?7,?8,'playing',?9,?10,?11,?12)
                   ON CONFLICT("PlayKey") DO UPDATE SET
                     "MaxPositionTicks" = MAX("FerrofinPlayEvents"."MaxPositionTicks", excluded."MaxPositionTicks"),
                     "LastReportAt"     = excluded."LastReportAt""#,
            )
            .bind(&ev.play_key)
            .bind(guid_to_db(user_id))
            .bind(guid_to_db(item_id))
            .bind(&at)
            .bind(pos)
            .bind(&ev.play_method)
            .bind(ev.profile.as_ref().map(|p| p.raw_client.as_str()).or(ev.client.as_deref()))
            .bind(&ev.device_id)
            .bind(ev.profile.as_ref().map(|p| p.device.as_str()))
            .bind(ev.profile.as_ref().map(|p| p.platform.as_str()))
            .bind(ev.profile.as_ref().map(|p| p.app.as_str()))
            .bind(ev.profile.as_ref().map(|p| p.user_agent.as_str()))
            .execute(&mut **tx)
            .await?;
        } else {
            warn!(
                play_key = %ev.play_key,
                "skipping orphan playback progress without user/item identity"
            );
        }
    }
    Ok(())
}

async fn apply_stop(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    ev: &PlayStop,
) -> Result<(), sqlx::Error> {
    let at = datetime_to_db(ev.at);
    let pos = ev.position_ticks.map(|p| p.max(0));
    let res = sqlx::query(
        r#"UPDATE "FerrofinPlayEvents"
           SET "StoppedAt"        = ?2,
               "EndPositionTicks" = ?3,
               "MaxPositionTicks" = MAX("MaxPositionTicks", COALESCE(?3, 0)),
               "LastReportAt"     = ?2,
               "Status"           = 'stopped'
           WHERE "PlayKey" = ?1"#,
    )
    .bind(&ev.play_key)
    .bind(&at)
    .bind(pos)
    .execute(&mut **tx)
    .await?;
    if res.rows_affected() == 0 {
        if let (Some(user_id), Some(item_id)) = (ev.user_id, ev.item_id)
            && !user_id.is_nil()
        {
            let fallback_pos = pos.unwrap_or(0);
            sqlx::query(
                r#"INSERT INTO "FerrofinPlayEvents"
                   ("PlayKey","UserId","ItemId","StartedAt","LastReportAt","StoppedAt",
                    "StartPositionTicks","MaxPositionTicks","EndPositionTicks",
                    "Client","DeviceId","Status","Device","Platform","ClientApp","UserAgent")
                   VALUES (?1,?2,?3,?4,?4,?4,?5,?5,?6,?7,?8,'stopped',?9,?10,?11,?12)
                   ON CONFLICT("PlayKey") DO UPDATE SET
                     "StoppedAt"        = excluded."StoppedAt",
                     "EndPositionTicks" = excluded."EndPositionTicks",
                     "MaxPositionTicks" = MAX("FerrofinPlayEvents"."MaxPositionTicks", excluded."MaxPositionTicks"),
                     "LastReportAt"     = excluded."LastReportAt",
                     "Status"           = 'stopped'"#,
            )
            .bind(&ev.play_key)
            .bind(guid_to_db(user_id))
            .bind(guid_to_db(item_id))
            .bind(&at)
            .bind(fallback_pos)
            .bind(pos)
            .bind(ev.profile.as_ref().map(|p| p.raw_client.as_str()).or(ev.client.as_deref()))
            .bind(&ev.device_id)
            .bind(ev.profile.as_ref().map(|p| p.device.as_str()))
            .bind(ev.profile.as_ref().map(|p| p.platform.as_str()))
            .bind(ev.profile.as_ref().map(|p| p.app.as_str()))
            .bind(ev.profile.as_ref().map(|p| p.user_agent.as_str()))
            .execute(&mut **tx)
            .await?;
        } else {
            warn!(
                play_key = %ev.play_key,
                "skipping orphan playback stop without user/item identity"
            );
        }
    }
    Ok(())
}

fn shanghai_offset() -> FixedOffset {
    FixedOffset::east_opt(TZ_OFFSET_SECS).expect("+08:00 fixed offset is valid")
}

fn shanghai_day(at: DateTime<Utc>) -> String {
    at.with_timezone(&shanghai_offset())
        .date_naive()
        .format("%Y-%m-%d")
        .to_string()
}

/// Computes `(window_start_utc, window_end_utc, shanghai_dates)` for `range_days`
/// (`[today - (N - 1), today]` in `+08:00`).
fn window_bounds(now_utc: DateTime<Utc>, range_days: i64) -> (String, String, Vec<String>) {
    let days = range_days.max(1);
    let offset = shanghai_offset();
    let today = now_utc.with_timezone(&offset).date_naive();
    let start_date = today - TimeDelta::days(days - 1);
    let end_date = today + TimeDelta::days(1);

    let start_utc = offset
        .from_local_datetime(&start_date.and_hms_opt(0, 0, 0).expect("00:00:00"))
        .single()
        .expect("fixed offset is unambiguous")
        .with_timezone(&Utc);
    let end_utc = offset
        .from_local_datetime(&end_date.and_hms_opt(0, 0, 0).expect("00:00:00"))
        .single()
        .expect("fixed offset is unambiguous")
        .with_timezone(&Utc);

    let mut dates = Vec::with_capacity(usize::try_from(days).unwrap_or(0));
    for i in 0..days {
        let d = start_date + TimeDelta::days(i);
        dates.push(d.format("%Y-%m-%d").to_string());
    }
    (datetime_to_db(start_utc), datetime_to_db(end_utc), dates)
}

fn parse_db_datetime(text: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(text) {
        return Some(dt.with_timezone(&Utc));
    }
    NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S"))
        .ok()
        .map(|ndt| ndt.and_utc())
}

fn parse_uuid_or_nil(text: &str) -> Uuid {
    Uuid::parse_str(text).unwrap_or_else(|_| Uuid::nil())
}

fn like_contains_pattern(search: &str) -> String {
    let mut escaped = String::with_capacity(search.len() + 2);
    escaped.push('%');
    for ch in search.chars() {
        match ch {
            '\\' | '%' | '_' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            _ => escaped.push(ch),
        }
    }
    escaped.push('%');
    escaped
}

fn normalize_page(q: &PlayStatsQuery) -> (i64, i64) {
    let page = q.page.max(1);
    let page_size = if q.page_size <= 0 {
        50
    } else {
        q.page_size.clamp(1, 200)
    };
    let offset = (page - 1).saturating_mul(page_size);
    (page_size, offset)
}

fn round_rate_2(completed: i64, plays: i64) -> f64 {
    if plays <= 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)]
    let raw = (completed as f64) / (plays as f64);
    (raw * 100.0).round() / 100.0
}

fn fill_daily(dates: Vec<String>, rows: Vec<(String, i64, i64)>) -> Vec<PlayDailyDto> {
    fill_daily_with_traffic(dates, rows, Vec::new())
}

fn fill_daily_with_traffic(
    dates: Vec<String>,
    rows: Vec<(String, i64, i64)>,
    traffic_rows: Vec<(String, i64)>,
) -> Vec<PlayDailyDto> {
    let mut by_date: HashMap<String, (i64, i64)> = HashMap::with_capacity(rows.len());
    for (date, plays, watched_ms) in rows {
        by_date.insert(date, (plays, watched_ms));
    }
    let mut bytes_by_date: HashMap<String, i64> = HashMap::with_capacity(traffic_rows.len());
    for (date, bytes_sent) in traffic_rows {
        bytes_by_date.insert(date, bytes_sent);
    }
    dates
        .into_iter()
        .map(|date| {
            let (plays, watched_ms) = by_date.get(&date).copied().unwrap_or((0, 0));
            let bytes_sent = bytes_by_date.get(&date).copied().unwrap_or(0);
            PlayDailyDto {
                date,
                plays,
                watched_ms,
                bytes_sent,
            }
        })
        .collect()
}

fn runtime_ticks_to_ms(ticks: Option<i64>) -> Option<i64> {
    ticks.filter(|t| *t > 0).map(|t| t / TICKS_PER_MS)
}

#[allow(clippy::too_many_lines)]
pub(crate) async fn overview(
    db: &Database,
    range_days: i64,
) -> Result<PlaybackOverviewDto, ServiceError> {
    let (start, end, dates) = window_bounds(Utc::now(), range_days);
    let first_day = dates.first().map_or("", String::as_str);
    let last_day = dates.last().map_or("", String::as_str);

    let totals_sql = format!(
        r#"SELECT
             COUNT(*) AS "Plays",
             COALESCE(SUM({WATCHED_MS_EXPR}), 0) AS "WatchedMs",
             COUNT(DISTINCT e."UserId") AS "ActiveUsers"
           FROM "FerrofinPlayEvents" e
           LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
           WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(totals_sql))
        .bind(&start)
        .bind(&end)
        .fetch_one(db.pool())
        .await
        .map_err(db_err)?;

    let plays: i64 = row.try_get("Plays").map_err(db_err)?;
    let watched_ms: i64 = row.try_get("WatchedMs").map_err(db_err)?;
    let active_users: i64 = row.try_get("ActiveUsers").map_err(db_err)?;
    let avg_watched_ms = if plays > 0 { watched_ms / plays } else { 0 };

    let top_items_sql = format!(
        r#"SELECT
             e."ItemId" AS "ItemId",
             COALESCE(b."Name", '') AS "Name",
             COUNT(*) AS "Plays",
             COALESCE(SUM({WATCHED_MS_EXPR}), 0) AS "WatchedMs"
           FROM "FerrofinPlayEvents" e
           LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
           WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
           GROUP BY e."ItemId"
           ORDER BY "WatchedMs" DESC, e."ItemId" ASC
           LIMIT 5"#
    );
    let top_item_rows = sqlx::query(sqlx::AssertSqlSafe(top_items_sql))
        .bind(&start)
        .bind(&end)
        .fetch_all(db.pool())
        .await
        .map_err(db_err)?;
    let mut top_items = Vec::with_capacity(top_item_rows.len());
    for r in top_item_rows {
        let item_id: String = r.try_get("ItemId").map_err(db_err)?;
        top_items.push(TopItemDto {
            item_id: parse_uuid_or_nil(&item_id),
            name: r.try_get("Name").map_err(db_err)?,
            plays: r.try_get("Plays").map_err(db_err)?,
            watched_ms: r.try_get("WatchedMs").map_err(db_err)?,
        });
    }

    let top_users_sql = format!(
        r#"SELECT
             e."UserId" AS "UserId",
             COALESCE(u."Username", '') AS "Name",
             COUNT(*) AS "Plays",
             COALESCE(SUM({WATCHED_MS_EXPR}), 0) AS "WatchedMs"
           FROM "FerrofinPlayEvents" e
           LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
           LEFT JOIN "Users" u ON u."Id" = e."UserId"
           WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
           GROUP BY e."UserId"
           ORDER BY "Plays" DESC, "WatchedMs" DESC, e."UserId" ASC
           LIMIT 5"#
    );
    let top_user_rows = sqlx::query(sqlx::AssertSqlSafe(top_users_sql))
        .bind(&start)
        .bind(&end)
        .fetch_all(db.pool())
        .await
        .map_err(db_err)?;
    let mut top_users = Vec::with_capacity(top_user_rows.len());
    for r in top_user_rows {
        let user_id: String = r.try_get("UserId").map_err(db_err)?;
        top_users.push(TopUserDto {
            user_id: parse_uuid_or_nil(&user_id),
            name: r.try_get("Name").map_err(db_err)?,
            plays: r.try_get("Plays").map_err(db_err)?,
            watched_ms: r.try_get("WatchedMs").map_err(db_err)?,
        });
    }

    let traffic_totals = sqlx::query(
        r#"SELECT
             COALESCE(SUM("BytesSent"), 0) AS "TotalBytesSent",
             COALESCE(SUM("MediaBytesSent"), 0) AS "MediaBytesSent"
           FROM "FerrofinUserTrafficDaily"
           WHERE "Day" >= ?1 AND "Day" <= ?2"#,
    )
    .bind(first_day)
    .bind(last_day)
    .fetch_one(db.pool())
    .await
    .map_err(db_err)?;
    let total_bytes_sent: i64 = traffic_totals.try_get("TotalBytesSent").map_err(db_err)?;
    let media_bytes_sent: i64 = traffic_totals.try_get("MediaBytesSent").map_err(db_err)?;

    let top_traffic_rows = sqlx::query(
        r#"SELECT
             t."UserId" AS "UserId",
             COALESCE(u."Username", '') AS "Name",
             COALESCE(SUM(t."BytesSent"), 0) AS "BytesSent",
             COALESCE(SUM(t."MediaBytesSent"), 0) AS "MediaBytesSent",
             COALESCE(SUM(t."RequestCount"), 0) AS "RequestCount"
           FROM "FerrofinUserTrafficDaily" t
           LEFT JOIN "Users" u ON u."Id" = t."UserId"
           WHERE t."Day" >= ?1 AND t."Day" <= ?2
           GROUP BY t."UserId"
           HAVING SUM(t."BytesSent") > 0
           ORDER BY "BytesSent" DESC, t."UserId" ASC
           LIMIT 5"#,
    )
    .bind(first_day)
    .bind(last_day)
    .fetch_all(db.pool())
    .await
    .map_err(db_err)?;
    let mut top_traffic_users = Vec::with_capacity(top_traffic_rows.len());
    for r in top_traffic_rows {
        let user_id: String = r.try_get("UserId").map_err(db_err)?;
        top_traffic_users.push(TopTrafficUserDto {
            user_id: parse_uuid_or_nil(&user_id),
            name: r.try_get("Name").map_err(db_err)?,
            bytes_sent: r.try_get("BytesSent").map_err(db_err)?,
            media_bytes_sent: r.try_get("MediaBytesSent").map_err(db_err)?,
            request_count: r.try_get("RequestCount").map_err(db_err)?,
        });
    }

    Ok(PlaybackOverviewDto {
        live_sessions: 0,
        live_users: 0,
        plays,
        watched_ms,
        avg_watched_ms,
        active_users,
        top_items,
        top_users,
        total_bytes_sent,
        media_bytes_sent,
        top_traffic_users,
    })
}

#[allow(clippy::too_many_lines)]
pub(crate) async fn users(
    db: &Database,
    q: PlayStatsQuery,
) -> Result<PlayUserPageDto, ServiceError> {
    let (start, end, dates) = window_bounds(Utc::now(), q.range_days);
    let first_day = dates.first().map_or("", String::as_str);
    let last_day = dates.last().map_or("", String::as_str);
    let (limit, offset) = normalize_page(&q);
    let search_pat = q
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(like_contains_pattern);

    let order_clause = match q.sort.as_str() {
        "WatchedDesc" => r#""WatchedMs" DESC, "UserId" ASC"#,
        "LastPlayedDesc" => r#""LastPlayedAt" DESC, "UserId" ASC"#,
        "BytesDesc" => r#""BytesSent" DESC, "Plays" DESC, "UserId" ASC"#,
        _ => r#""Plays" DESC, "BytesSent" DESC, "UserId" ASC"#,
    };

    let cte = format!(
        r#"WITH play_agg AS (
             SELECT
               e."UserId" AS "UserId",
               COUNT(*) AS "Plays",
               COUNT(DISTINCT e."ItemId") AS "DistinctItems",
               COALESCE(SUM({WATCHED_MS_EXPR}), 0) AS "WatchedMs",
               COALESCE(SUM({COMPLETED_EXPR}), 0) AS "CompletedPlays",
               MAX(e."StartedAt") AS "LastPlayedAt"
             FROM "FerrofinPlayEvents" e
             LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
             WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
             GROUP BY e."UserId"
           ),
           traffic_agg AS (
             SELECT
               t."UserId" AS "UserId",
               COALESCE(SUM(t."BytesSent"), 0) AS "BytesSent",
               COALESCE(SUM(t."MediaBytesSent"), 0) AS "MediaBytesSent",
               COALESCE(SUM(t."RequestCount"), 0) AS "RequestCount"
             FROM "FerrofinUserTrafficDaily" t
             WHERE t."Day" >= ?3 AND t."Day" <= ?4
             GROUP BY t."UserId"
             HAVING SUM(t."BytesSent") > 0
           ),
           active_uids AS (
             SELECT "UserId" FROM play_agg
             UNION
             SELECT "UserId" FROM traffic_agg
           )"#
    );

    let rows_sql = if search_pat.is_some() {
        format!(
            r#"{cte}
               SELECT
                 a."UserId" AS "UserId",
                 COALESCE(u."Username", '') AS "Name",
                 COALESCE(p."Plays", 0) AS "Plays",
                 COALESCE(p."DistinctItems", 0) AS "DistinctItems",
                 COALESCE(p."WatchedMs", 0) AS "WatchedMs",
                 COALESCE(p."CompletedPlays", 0) AS "CompletedPlays",
                 p."LastPlayedAt" AS "LastPlayedAt",
                 COALESCE(tr."BytesSent", 0) AS "BytesSent",
                 COALESCE(tr."MediaBytesSent", 0) AS "MediaBytesSent",
                 COALESCE(tr."RequestCount", 0) AS "RequestCount",
                 COUNT(*) OVER () AS "Total"
               FROM active_uids a
               LEFT JOIN "Users" u ON u."Id" = a."UserId"
               LEFT JOIN play_agg p ON p."UserId" = a."UserId"
               LEFT JOIN traffic_agg tr ON tr."UserId" = a."UserId"
               WHERE LOWER(COALESCE(u."Username", '')) LIKE LOWER(?5) ESCAPE '\'
               ORDER BY {order_clause}
               LIMIT ?6 OFFSET ?7"#
        )
    } else {
        format!(
            r#"{cte}
               SELECT
                 a."UserId" AS "UserId",
                 COALESCE(u."Username", '') AS "Name",
                 COALESCE(p."Plays", 0) AS "Plays",
                 COALESCE(p."DistinctItems", 0) AS "DistinctItems",
                 COALESCE(p."WatchedMs", 0) AS "WatchedMs",
                 COALESCE(p."CompletedPlays", 0) AS "CompletedPlays",
                 p."LastPlayedAt" AS "LastPlayedAt",
                 COALESCE(tr."BytesSent", 0) AS "BytesSent",
                 COALESCE(tr."MediaBytesSent", 0) AS "MediaBytesSent",
                 COALESCE(tr."RequestCount", 0) AS "RequestCount",
                 COUNT(*) OVER () AS "Total"
               FROM active_uids a
               LEFT JOIN "Users" u ON u."Id" = a."UserId"
               LEFT JOIN play_agg p ON p."UserId" = a."UserId"
               LEFT JOIN traffic_agg tr ON tr."UserId" = a."UserId"
               ORDER BY {order_clause}
               LIMIT ?5 OFFSET ?6"#
        )
    };

    let raw_rows = if let Some(pat) = &search_pat {
        sqlx::query(sqlx::AssertSqlSafe(rows_sql))
            .bind(&start)
            .bind(&end)
            .bind(first_day)
            .bind(last_day)
            .bind(pat)
            .bind(limit)
            .bind(offset)
            .fetch_all(db.pool())
            .await
            .map_err(db_err)?
    } else {
        sqlx::query(sqlx::AssertSqlSafe(rows_sql))
            .bind(&start)
            .bind(&end)
            .bind(first_day)
            .bind(last_day)
            .bind(limit)
            .bind(offset)
            .fetch_all(db.pool())
            .await
            .map_err(db_err)?
    };

    let total: i64 = if let Some(first) = raw_rows.first() {
        first.try_get("Total").map_err(db_err)?
    } else if offset == 0 {
        0
    } else if let Some(pat) = &search_pat {
        let count_sql = format!(
            r#"{cte}
               SELECT COUNT(*)
               FROM active_uids a
               LEFT JOIN "Users" u ON u."Id" = a."UserId"
               WHERE LOWER(COALESCE(u."Username", '')) LIKE LOWER(?5) ESCAPE '\'"#
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(count_sql))
            .bind(&start)
            .bind(&end)
            .bind(first_day)
            .bind(last_day)
            .bind(pat)
            .fetch_one(db.pool())
            .await
            .map_err(db_err)?
    } else {
        let count_sql = format!("{cte} SELECT COUNT(*) FROM active_uids");
        sqlx::query_scalar(sqlx::AssertSqlSafe(count_sql))
            .bind(&start)
            .bind(&end)
            .bind(first_day)
            .bind(last_day)
            .fetch_one(db.pool())
            .await
            .map_err(db_err)?
    };

    let mut items = Vec::with_capacity(raw_rows.len());
    let mut page_user_ids = Vec::with_capacity(raw_rows.len());
    for r in raw_rows {
        let user_id_str: String = r.try_get("UserId").map_err(db_err)?;
        let user_id = parse_uuid_or_nil(&user_id_str);
        page_user_ids.push(user_id);
        let plays: i64 = r.try_get("Plays").map_err(db_err)?;
        let watched_ms: i64 = r.try_get("WatchedMs").map_err(db_err)?;
        let last_str: Option<String> = r.try_get("LastPlayedAt").map_err(db_err)?;
        items.push(PlayUserRowDto {
            user_id,
            name: r.try_get("Name").map_err(db_err)?,
            plays,
            distinct_items: r.try_get("DistinctItems").map_err(db_err)?,
            watched_ms,
            avg_watched_ms: if plays > 0 { watched_ms / plays } else { 0 },
            completed_plays: r.try_get("CompletedPlays").map_err(db_err)?,
            live_now: 0,
            last_played_at: last_str.as_deref().and_then(parse_db_datetime),
            bytes_sent: r.try_get("BytesSent").map_err(db_err)?,
            media_bytes_sent: r.try_get("MediaBytesSent").map_err(db_err)?,
            request_count: r.try_get("RequestCount").map_err(db_err)?,
            last_item_name: None,
            last_client: None,
        });
    }
    let last_plays = reports_repository::last_plays_by_user(db, &page_user_ids, &start, &end)
        .await
        .unwrap_or_default();
    for row in &mut items {
        if let Some((item_name, client)) = last_plays.get(&row.user_id) {
            row.last_item_name.clone_from(item_name);
            row.last_client.clone_from(client);
        }
    }

    Ok(PlayUserPageDto { total, items })
}

#[allow(clippy::too_many_lines)]
pub(crate) async fn user_detail(
    db: &Database,
    user_id: Uuid,
    range_days: i64,
) -> Result<PlayUserDetailDto, ServiceError> {
    let (start, end, dates) = window_bounds(Utc::now(), range_days);
    let first_day = dates.first().map_or("", String::as_str).to_owned();
    let last_day = dates.last().map_or("", String::as_str).to_owned();
    let uid_db = guid_to_db(user_id);

    let username: Option<String> =
        sqlx::query_scalar(r#"SELECT "Username" FROM "Users" WHERE "Id" = ?1"#)
            .bind(&uid_db)
            .fetch_optional(db.pool())
            .await
            .map_err(db_err)?;

    let summary_sql = format!(
        r#"SELECT
             COUNT(*) AS "Plays",
             COUNT(DISTINCT e."ItemId") AS "DistinctItems",
             COALESCE(SUM({WATCHED_MS_EXPR}), 0) AS "WatchedMs",
             COALESCE(SUM({COMPLETED_EXPR}), 0) AS "CompletedPlays",
             MAX(e."StartedAt") AS "LastPlayedAt"
           FROM "FerrofinPlayEvents" e
           LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
           WHERE e."UserId" = ?1 AND e."StartedAt" >= ?2 AND e."StartedAt" < ?3"#
    );
    let srow = sqlx::query(sqlx::AssertSqlSafe(summary_sql))
        .bind(&uid_db)
        .bind(&start)
        .bind(&end)
        .fetch_one(db.pool())
        .await
        .map_err(db_err)?;

    let trow = sqlx::query(
        r#"SELECT
             COALESCE(SUM("BytesSent"), 0) AS "BytesSent",
             COALESCE(SUM("MediaBytesSent"), 0) AS "MediaBytesSent",
             COALESCE(SUM("RequestCount"), 0) AS "RequestCount"
           FROM "FerrofinUserTrafficDaily"
           WHERE "UserId" = ?1 AND "Day" >= ?2 AND "Day" <= ?3"#,
    )
    .bind(&uid_db)
    .bind(&first_day)
    .bind(&last_day)
    .fetch_one(db.pool())
    .await
    .map_err(db_err)?;

    let plays: i64 = srow.try_get("Plays").map_err(db_err)?;
    let watched_ms: i64 = srow.try_get("WatchedMs").map_err(db_err)?;
    let last_str: Option<String> = srow.try_get("LastPlayedAt").map_err(db_err)?;
    let summary = PlayUserRowDto {
        user_id,
        name: username.unwrap_or_default(),
        plays,
        distinct_items: srow.try_get("DistinctItems").map_err(db_err)?,
        watched_ms,
        avg_watched_ms: if plays > 0 { watched_ms / plays } else { 0 },
        completed_plays: srow.try_get("CompletedPlays").map_err(db_err)?,
        live_now: 0,
        last_played_at: last_str.as_deref().and_then(parse_db_datetime),
        bytes_sent: trow.try_get("BytesSent").map_err(db_err)?,
        media_bytes_sent: trow.try_get("MediaBytesSent").map_err(db_err)?,
        request_count: trow.try_get("RequestCount").map_err(db_err)?,
        last_item_name: None,
        last_client: None,
    };

    let daily_sql = format!(
        r#"SELECT
             {SHANGHAI_DATE_EXPR} AS "Day",
             COUNT(*) AS "Plays",
             COALESCE(SUM({WATCHED_MS_EXPR}), 0) AS "WatchedMs"
           FROM "FerrofinPlayEvents" e
           LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
           WHERE e."UserId" = ?1 AND e."StartedAt" >= ?2 AND e."StartedAt" < ?3
           GROUP BY "Day""#
    );
    let daily_rows: Vec<(String, i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(daily_sql))
        .bind(&uid_db)
        .bind(&start)
        .bind(&end)
        .fetch_all(db.pool())
        .await
        .map_err(db_err)?;
    let daily_traffic: Vec<(String, i64)> = sqlx::query_as(
        r#"SELECT "Day", "BytesSent"
           FROM "FerrofinUserTrafficDaily"
           WHERE "UserId" = ?1 AND "Day" >= ?2 AND "Day" <= ?3"#,
    )
    .bind(&uid_db)
    .bind(&first_day)
    .bind(&last_day)
    .fetch_all(db.pool())
    .await
    .map_err(db_err)?;
    let daily = fill_daily_with_traffic(dates, daily_rows, daily_traffic);

    let recent_sql = format!(
        r#"SELECT
             e."ItemId" AS "ItemId",
             COALESCE(b."Name", '') AS "ItemName",
             e."StartedAt" AS "StartedAt",
             {WATCHED_MS_EXPR} AS "WatchedMs",
             {COMPLETED_EXPR} AS "Completed",
             e."PlayMethod" AS "PlayMethod"
           FROM "FerrofinPlayEvents" e
           LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
           WHERE e."UserId" = ?1 AND e."StartedAt" >= ?2 AND e."StartedAt" < ?3
           ORDER BY e."StartedAt" DESC
           LIMIT 50"#
    );
    let recent_rows = sqlx::query(sqlx::AssertSqlSafe(recent_sql))
        .bind(&uid_db)
        .bind(&start)
        .bind(&end)
        .fetch_all(db.pool())
        .await
        .map_err(db_err)?;
    let mut recent = Vec::with_capacity(recent_rows.len());
    for r in recent_rows {
        let item_id_str: String = r.try_get("ItemId").map_err(db_err)?;
        let started_str: String = r.try_get("StartedAt").map_err(db_err)?;
        let completed_int: i64 = r.try_get("Completed").map_err(db_err)?;
        recent.push(PlayRecentDto {
            item_id: parse_uuid_or_nil(&item_id_str),
            item_name: r.try_get("ItemName").map_err(db_err)?,
            started_at: parse_db_datetime(&started_str).unwrap_or_else(Utc::now),
            watched_ms: r.try_get("WatchedMs").map_err(db_err)?,
            completed: completed_int != 0,
            play_method: r.try_get("PlayMethod").map_err(db_err)?,
        });
    }

    Ok(PlayUserDetailDto {
        summary,
        daily,
        recent,
    })
}

#[allow(clippy::too_many_lines)]
pub(crate) async fn items(
    db: &Database,
    q: PlayStatsQuery,
) -> Result<PlayItemPageDto, ServiceError> {
    let (start, end, _) = window_bounds(Utc::now(), q.range_days);
    let (limit, offset) = normalize_page(&q);
    let search_pat = q
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(like_contains_pattern);

    let order_by = match q.sort.as_str() {
        "PlaysDesc" => r#""Plays" DESC, "ItemId" ASC"#,
        "AvgWatchedDesc" => r#""AvgWatchedMs" DESC, "ItemId" ASC"#,
        _ => r#""WatchedMs" DESC, "ItemId" ASC"#,
    };

    let rows_sql = if search_pat.is_some() {
        format!(
            r#"WITH agg AS (
                 SELECT
                   e."ItemId" AS "ItemId",
                   COALESCE(b."Name", '') AS "Name",
                   b."SeriesName" AS "SeriesName",
                   b."RunTimeTicks" AS "RunTimeTicks",
                   COUNT(*) AS "Plays",
                   COUNT(DISTINCT e."UserId") AS "UniqueUsers",
                   COALESCE(SUM({WATCHED_MS_EXPR}), 0) AS "WatchedMs",
                   COALESCE(SUM({COMPLETED_EXPR}), 0) AS "CompletedPlays"
                 FROM "FerrofinPlayEvents" e
                 LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
                 WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
                   AND LOWER(COALESCE(b."Name", '')) LIKE LOWER(?3) ESCAPE '\'
                 GROUP BY e."ItemId"
               )
               SELECT
                 "ItemId", "Name", "SeriesName", "RunTimeTicks",
                 "Plays", "UniqueUsers", "WatchedMs",
                 ("WatchedMs" / "Plays") AS "AvgWatchedMs",
                 "CompletedPlays",
                 COUNT(*) OVER () AS "Total"
               FROM agg
               ORDER BY {order_by}
               LIMIT ?4 OFFSET ?5"#
        )
    } else {
        format!(
            r#"WITH agg AS (
                 SELECT
                   e."ItemId" AS "ItemId",
                   COALESCE(b."Name", '') AS "Name",
                   b."SeriesName" AS "SeriesName",
                   b."RunTimeTicks" AS "RunTimeTicks",
                   COUNT(*) AS "Plays",
                   COUNT(DISTINCT e."UserId") AS "UniqueUsers",
                   COALESCE(SUM({WATCHED_MS_EXPR}), 0) AS "WatchedMs",
                   COALESCE(SUM({COMPLETED_EXPR}), 0) AS "CompletedPlays"
                 FROM "FerrofinPlayEvents" e
                 LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
                 WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
                 GROUP BY e."ItemId"
               )
               SELECT
                 "ItemId", "Name", "SeriesName", "RunTimeTicks",
                 "Plays", "UniqueUsers", "WatchedMs",
                 ("WatchedMs" / "Plays") AS "AvgWatchedMs",
                 "CompletedPlays",
                 COUNT(*) OVER () AS "Total"
               FROM agg
               ORDER BY {order_by}
               LIMIT ?3 OFFSET ?4"#
        )
    };

    let raw_rows = if let Some(pat) = &search_pat {
        sqlx::query(sqlx::AssertSqlSafe(rows_sql))
            .bind(&start)
            .bind(&end)
            .bind(pat)
            .bind(limit)
            .bind(offset)
            .fetch_all(db.pool())
            .await
            .map_err(db_err)?
    } else {
        sqlx::query(sqlx::AssertSqlSafe(rows_sql))
            .bind(&start)
            .bind(&end)
            .bind(limit)
            .bind(offset)
            .fetch_all(db.pool())
            .await
            .map_err(db_err)?
    };

    let total: i64 = if let Some(first) = raw_rows.first() {
        first.try_get("Total").map_err(db_err)?
    } else if offset == 0 {
        0
    } else if let Some(pat) = &search_pat {
        sqlx::query_scalar(
            r#"SELECT COUNT(DISTINCT e."ItemId")
               FROM "FerrofinPlayEvents" e
               LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
               WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
                 AND LOWER(COALESCE(b."Name", '')) LIKE LOWER(?3) ESCAPE '\'"#,
        )
        .bind(&start)
        .bind(&end)
        .bind(pat)
        .fetch_one(db.pool())
        .await
        .map_err(db_err)?
    } else {
        sqlx::query_scalar(
            r#"SELECT COUNT(DISTINCT e."ItemId")
               FROM "FerrofinPlayEvents" e
               WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2"#,
        )
        .bind(&start)
        .bind(&end)
        .fetch_one(db.pool())
        .await
        .map_err(db_err)?
    };

    let mut items = Vec::with_capacity(raw_rows.len());
    for r in raw_rows {
        let item_id_str: String = r.try_get("ItemId").map_err(db_err)?;
        let plays: i64 = r.try_get("Plays").map_err(db_err)?;
        let watched_ms: i64 = r.try_get("WatchedMs").map_err(db_err)?;
        let completed: i64 = r.try_get("CompletedPlays").map_err(db_err)?;
        let runtime_ticks: Option<i64> = r.try_get("RunTimeTicks").map_err(db_err)?;
        let series_name: Option<String> = r
            .try_get::<Option<String>, _>("SeriesName")
            .map_err(db_err)?
            .filter(|s| !s.is_empty());
        items.push(PlayItemRowDto {
            item_id: parse_uuid_or_nil(&item_id_str),
            name: r.try_get("Name").map_err(db_err)?,
            series_name,
            runtime_ms: runtime_ticks_to_ms(runtime_ticks),
            plays,
            unique_users: r.try_get("UniqueUsers").map_err(db_err)?,
            watched_ms,
            avg_watched_ms: if plays > 0 { watched_ms / plays } else { 0 },
            completion_rate: round_rate_2(completed, plays),
            live_now: 0,
        });
    }

    Ok(PlayItemPageDto { total, items })
}

#[allow(clippy::too_many_lines)]
pub(crate) async fn item_detail(
    db: &Database,
    item_id: Uuid,
    range_days: i64,
) -> Result<PlayItemDetailDto, ServiceError> {
    let (start, end, dates) = window_bounds(Utc::now(), range_days);
    let iid_db = guid_to_db(item_id);

    let meta: Option<(Option<String>, Option<String>, Option<i64>)> = sqlx::query_as(
        r#"SELECT "Name", "SeriesName", "RunTimeTicks" FROM "BaseItems" WHERE "Id" = ?1"#,
    )
    .bind(&iid_db)
    .fetch_optional(db.pool())
    .await
    .map_err(db_err)?;

    let (name, series_name, runtime_ticks) = meta.unwrap_or((None, None, None));

    let summary_sql = format!(
        r#"SELECT
             COUNT(*) AS "Plays",
             COUNT(DISTINCT e."UserId") AS "UniqueUsers",
             COALESCE(SUM({WATCHED_MS_EXPR}), 0) AS "WatchedMs",
             COALESCE(SUM({COMPLETED_EXPR}), 0) AS "CompletedPlays"
           FROM "FerrofinPlayEvents" e
           LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
           WHERE e."ItemId" = ?1 AND e."StartedAt" >= ?2 AND e."StartedAt" < ?3"#
    );
    let srow = sqlx::query(sqlx::AssertSqlSafe(summary_sql))
        .bind(&iid_db)
        .bind(&start)
        .bind(&end)
        .fetch_one(db.pool())
        .await
        .map_err(db_err)?;

    let plays: i64 = srow.try_get("Plays").map_err(db_err)?;
    let watched_ms: i64 = srow.try_get("WatchedMs").map_err(db_err)?;
    let completed: i64 = srow.try_get("CompletedPlays").map_err(db_err)?;

    let summary = PlayItemRowDto {
        item_id,
        name: name.unwrap_or_default(),
        series_name: series_name.filter(|s| !s.is_empty()),
        runtime_ms: runtime_ticks_to_ms(runtime_ticks),
        plays,
        unique_users: srow.try_get("UniqueUsers").map_err(db_err)?,
        watched_ms,
        avg_watched_ms: if plays > 0 { watched_ms / plays } else { 0 },
        completion_rate: round_rate_2(completed, plays),
        live_now: 0,
    };

    let daily_sql = format!(
        r#"SELECT
             {SHANGHAI_DATE_EXPR} AS "Day",
             COUNT(*) AS "Plays",
             COALESCE(SUM({WATCHED_MS_EXPR}), 0) AS "WatchedMs"
           FROM "FerrofinPlayEvents" e
           LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
           WHERE e."ItemId" = ?1 AND e."StartedAt" >= ?2 AND e."StartedAt" < ?3
           GROUP BY "Day""#
    );
    let daily_rows: Vec<(String, i64, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(daily_sql))
        .bind(&iid_db)
        .bind(&start)
        .bind(&end)
        .fetch_all(db.pool())
        .await
        .map_err(db_err)?;
    let daily = fill_daily(dates, daily_rows);

    let per_user_sql = format!(
        r#"SELECT
             e."UserId" AS "UserId",
             COALESCE(u."Username", '') AS "Name",
             COUNT(*) AS "Plays",
             COALESCE(SUM({WATCHED_MS_EXPR}), 0) AS "WatchedMs"
           FROM "FerrofinPlayEvents" e
           LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
           LEFT JOIN "Users" u ON u."Id" = e."UserId"
           WHERE e."ItemId" = ?1 AND e."StartedAt" >= ?2 AND e."StartedAt" < ?3
           GROUP BY e."UserId"
           ORDER BY "WatchedMs" DESC, e."UserId" ASC
           LIMIT 50"#
    );
    let user_rows = sqlx::query(sqlx::AssertSqlSafe(per_user_sql))
        .bind(&iid_db)
        .bind(&start)
        .bind(&end)
        .fetch_all(db.pool())
        .await
        .map_err(db_err)?;
    let mut per_user = Vec::with_capacity(user_rows.len());
    for r in user_rows {
        let uid_str: String = r.try_get("UserId").map_err(db_err)?;
        per_user.push(PlayItemUserDto {
            user_id: parse_uuid_or_nil(&uid_str),
            name: r.try_get("Name").map_err(db_err)?,
            plays: r.try_get("Plays").map_err(db_err)?,
            watched_ms: r.try_get("WatchedMs").map_err(db_err)?,
        });
    }

    Ok(PlayItemDetailDto {
        summary,
        daily,
        per_user,
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::playback_stats::FerrofinPlaybackStats;
    use ferrofin_traits::playback_stats::PlaybackStats;

    async fn test_db() -> Database {
        let db = Database::connect_in_memory().await.expect("connect");
        db.run_migrations().await.expect("migrate");
        db
    }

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
        .expect("seed user");
    }

    async fn seed_item(
        db: &Database,
        id: Uuid,
        name: &str,
        series_name: Option<&str>,
        runtime_ticks: Option<i64>,
    ) {
        sqlx::query(
            r#"INSERT INTO "BaseItems"
               ("Id","Type","Name","SeriesName","RunTimeTicks",
                "IsFolder","IsInMixedFolder","IsLocked","IsMovie","IsSeries",
                "IsRepeat","IsVirtualItem")
               VALUES (?1,'MediaBrowser.Controller.Entities.Movies.Movie',?2,?3,?4,
                       0,0,0,1,0,0,0)"#,
        )
        .bind(guid_to_db(id))
        .bind(name)
        .bind(series_name)
        .bind(runtime_ticks)
        .execute(db.writer())
        .await
        .expect("seed item");
    }

    type PlayEventCheckRow = (i64, i64, Option<i64>, Option<String>, String);

    async fn await_status(
        db: &Database,
        play_key: &str,
        expected_status: &str,
    ) -> PlayEventCheckRow {
        for _ in 0..200 {
            let row: Option<PlayEventCheckRow> = sqlx::query_as(
                r#"SELECT "StartPositionTicks","MaxPositionTicks","EndPositionTicks","StoppedAt","Status"
                   FROM "FerrofinPlayEvents" WHERE "PlayKey" = ?1"#,
            )
            .bind(play_key)
            .fetch_optional(db.pool())
            .await
            .unwrap();
            if let Some(row) = row
                && row.4 == expected_status
            {
                return row;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("play event {play_key} never reached status {expected_status}");
    }

    #[tokio::test]
    async fn start_progress_stop_and_idempotent_start_lifecycle() {
        let db = test_db().await;
        let user = Uuid::from_u128(0xA1);
        let item = Uuid::from_u128(0xB1);
        seed_user(&db, user, "alice").await;
        seed_item(&db, item, "Movie A", None, Some(600_000_000)).await;

        let stats = FerrofinPlaybackStats::new(db.clone());
        let t0 = Utc::now();

        stats
            .on_start(PlayStart {
                profile: None,
                play_key: "pk-1".to_owned(),
                user_id: user,
                item_id: item,
                position_ticks: 100_000_000,
                play_method: Some("DirectPlay".to_owned()),
                client: Some("Web".to_owned()),
                device_id: Some("dev-1".to_owned()),
                at: t0,
            })
            .await
            .unwrap();
        // Duplicate start on same PlayKey updates in place, no duplicate row.
        stats
            .on_start(PlayStart {
                profile: None,
                play_key: "pk-1".to_owned(),
                user_id: user,
                item_id: item,
                position_ticks: 100_000_000,
                play_method: Some("DirectPlay".to_owned()),
                client: Some("Web".to_owned()),
                device_id: Some("dev-1".to_owned()),
                at: t0 + TimeDelta::seconds(1),
            })
            .await
            .unwrap();
        stats
            .on_progress(PlayProgress {
                profile: None,
                play_key: "pk-1".to_owned(),
                position_ticks: 300_000_000,
                is_paused: false,
                user_id: Some(user),
                item_id: Some(item),
                play_method: Some("DirectPlay".to_owned()),
                client: Some("Web".to_owned()),
                device_id: Some("dev-1".to_owned()),
                at: t0 + TimeDelta::seconds(10),
            })
            .await
            .unwrap();
        // Seeking backward does not reduce MaxPositionTicks.
        stats
            .on_progress(PlayProgress {
                profile: None,
                play_key: "pk-1".to_owned(),
                position_ticks: 200_000_000,
                is_paused: false,
                user_id: Some(user),
                item_id: Some(item),
                play_method: None,
                client: None,
                device_id: None,
                at: t0 + TimeDelta::seconds(15),
            })
            .await
            .unwrap();
        stats
            .on_stop(PlayStop {
                profile: None,
                play_key: "pk-1".to_owned(),
                position_ticks: Some(250_000_000),
                user_id: Some(user),
                item_id: Some(item),
                client: None,
                device_id: None,
                at: t0 + TimeDelta::seconds(20),
            })
            .await
            .unwrap();

        let row = await_status(&db, "pk-1", "stopped").await;
        assert_eq!(row.0, 100_000_000);
        assert_eq!(row.1, 300_000_000);
        assert_eq!(row.2, Some(250_000_000));
        assert!(row.3.is_some());

        let count: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "FerrofinPlayEvents""#)
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn progress_only_and_stop_only_fallback_insert_and_sweep_marks_abandoned() {
        let db = test_db().await;
        let user = Uuid::from_u128(0xA2);
        let item = Uuid::from_u128(0xB2);
        seed_user(&db, user, "bob").await;
        seed_item(&db, item, "Movie B", None, Some(1_000_000_000)).await;

        let stats = FerrofinPlaybackStats::new(db.clone());
        let old = Utc::now() - TimeDelta::minutes(STALE_MINUTES + 2);
        let fresh = Utc::now() - TimeDelta::seconds(30);

        stats
            .on_progress(PlayProgress {
                profile: None,
                play_key: "pk-prog-old".to_owned(),
                position_ticks: 400_000_000,
                is_paused: false,
                user_id: Some(user),
                item_id: Some(item),
                play_method: Some("DirectPlay".to_owned()),
                client: None,
                device_id: None,
                at: old,
            })
            .await
            .unwrap();
        stats
            .on_progress(PlayProgress {
                profile: None,
                play_key: "pk-prog-fresh".to_owned(),
                position_ticks: 100_000_000,
                is_paused: false,
                user_id: Some(user),
                item_id: Some(item),
                play_method: Some("DirectPlay".to_owned()),
                client: None,
                device_id: None,
                at: fresh,
            })
            .await
            .unwrap();
        stats
            .on_stop(PlayStop {
                profile: None,
                play_key: "pk-stop-only".to_owned(),
                position_ticks: Some(500_000_000),
                user_id: Some(user),
                item_id: Some(item),
                client: None,
                device_id: None,
                at: fresh,
            })
            .await
            .unwrap();

        let p_row = await_status(&db, "pk-prog-old", "playing").await;
        assert_eq!(p_row.0, 400_000_000);
        assert_eq!(p_row.1, 400_000_000);
        let _ = await_status(&db, "pk-prog-fresh", "playing").await;
        let s_row = await_status(&db, "pk-stop-only", "stopped").await;
        assert_eq!(s_row.0, 500_000_000);
        assert_eq!(s_row.1, 500_000_000);

        let swept = sweep_stale_at(&db, Utc::now()).await.unwrap();
        assert_eq!(swept, 1);

        let old_after = await_status(&db, "pk-prog-old", "abandoned").await;
        assert!(old_after.3.is_some());
        let fresh_after = await_status(&db, "pk-prog-fresh", "playing").await;
        assert!(fresh_after.3.is_none());
    }

    #[tokio::test]
    async fn full_queue_drops_events_without_blocking() {
        let db = test_db().await;
        let stats = FerrofinPlaybackStats::with_queue_depth(db, 1);
        for i in 0..5_000 {
            stats
                .on_progress(PlayProgress {
                    profile: None,
                    play_key: format!("pk-{i}"),
                    position_ticks: i,
                    is_paused: false,
                    user_id: None,
                    item_id: None,
                    play_method: None,
                    client: None,
                    device_id: None,
                    at: Utc::now(),
                })
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn empty_db_returns_zero_overview_and_empty_pages() {
        let db = test_db().await;
        let stats = FerrofinPlaybackStats::new(db);

        let ov = stats.overview(7).await.unwrap();
        assert_eq!(ov.plays, 0);
        assert_eq!(ov.watched_ms, 0);
        assert_eq!(ov.avg_watched_ms, 0);
        assert_eq!(ov.active_users, 0);
        assert_eq!(ov.top_items.len(), 0);
        assert_eq!(ov.top_users.len(), 0);

        let up = stats
            .users(PlayStatsQuery {
                range_days: 30,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(up.total, 0);
        assert_eq!(up.items.len(), 0);

        let ip = stats
            .items(PlayStatsQuery {
                range_days: 30,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(ip.total, 0);
        assert_eq!(ip.items.len(), 0);

        let ud = stats.user_detail(Uuid::from_u128(1), 7).await.unwrap();
        assert_eq!(ud.daily.len(), 7);
        assert_eq!(ud.summary.plays, 0);

        let id = stats.item_detail(Uuid::from_u128(2), 7).await.unwrap();
        assert_eq!(id.daily.len(), 7);
        assert!((id.summary.completion_rate - 0.0).abs() < f64::EPSILON);
    }

    #[allow(clippy::too_many_lines)]
    #[tokio::test]
    async fn aggregations_clamping_completion_boundary_sorting_and_daily_fill() {
        let db = test_db().await;
        let u1 = Uuid::from_u128(0x1001);
        let u2 = Uuid::from_u128(0x1002);
        let u3 = Uuid::from_u128(0x1003);
        seed_user(&db, u1, "alice").await;
        seed_user(&db, u2, "bob").await;
        seed_user(&db, u3, "charlie").await; // 0 plays

        // Runtime = 100s = 1_000_000_000 ticks = 100_000 ms
        let i1 = Uuid::from_u128(0x2001);
        let i2 = Uuid::from_u128(0x2002);
        let i3 = Uuid::from_u128(0x2003);
        seed_item(&db, i1, "Alpha", None, Some(1_000_000_000)).await;
        seed_item(&db, i2, "Beta", Some("Show X"), Some(1_000_000_000)).await;
        seed_item(&db, i3, "Gamma", None, Some(1_000_000_000)).await;

        let now = Utc::now();
        let insert_ev =
            |key: &str, u: Uuid, i: Uuid, at: DateTime<Utc>, s: i64, m: i64, st: &str| {
                let db = db.clone();
                let key = key.to_owned();
                let st = st.to_owned();
                async move {
                    let at_s = datetime_to_db(at);
                    sqlx::query(
                        r#"INSERT INTO "FerrofinPlayEvents"
                       ("PlayKey","UserId","ItemId","StartedAt","LastReportAt",
                        "StartPositionTicks","MaxPositionTicks","Status")
                       VALUES (?1,?2,?3,?4,?4,?5,?6,?7)"#,
                    )
                    .bind(key)
                    .bind(guid_to_db(u))
                    .bind(guid_to_db(i))
                    .bind(at_s)
                    .bind(s)
                    .bind(m)
                    .bind(st)
                    .execute(db.writer())
                    .await
                    .unwrap();
                }
            };

        // i1: play 1 = exactly 90% (completed), watched = 90_000 ms
        insert_ev("e1", u1, i1, now, 0, 900_000_000, "stopped").await;
        // i1: play 2 = 89.9% (NOT completed), watched = 89_900 ms
        insert_ev("e2", u2, i1, now, 0, 899_000_000, "playing").await;
        // i2: max exceeds runtime -> clamped to 100_000 ms (completed)
        insert_ev(
            "e3",
            u1,
            i2,
            now - TimeDelta::days(2),
            0,
            1_500_000_000,
            "abandoned",
        )
        .await;
        // i3: start > max -> watched = 0 ms, not completed
        insert_ev("e4", u1, i3, now, 500_000_000, 100_000_000, "stopped").await;
        // Out of 7-day window (10 days ago) -> excluded
        insert_ev(
            "e5-old",
            u2,
            i3,
            now - TimeDelta::days(10),
            0,
            950_000_000,
            "stopped",
        )
        .await;

        let stats = FerrofinPlaybackStats::new(db);

        let ov = stats.overview(7).await.unwrap();
        assert_eq!(ov.plays, 4);
        assert_eq!(ov.active_users, 2);
        assert_eq!(ov.watched_ms, 90_000 + 89_900 + 100_000);
        assert_eq!(ov.top_items[0].item_id, i1);
        assert_eq!(ov.top_users[0].user_id, u1);

        // Users: u1 has 3 plays across 3 distinct items, 2 completed; u2 has 1 play.
        let users = stats
            .users(PlayStatsQuery {
                range_days: 7,
                sort: "PlaysDesc".to_owned(),
                page: 1,
                page_size: 50,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(users.total, 2);
        assert_eq!(users.items[0].user_id, u1);
        assert_eq!(users.items[0].plays, 3);
        assert_eq!(users.items[0].distinct_items, 3);
        assert_eq!(users.items[0].completed_plays, 2);

        // Items sorting: WatchedDesc (i1=179900, i2=100000, i3=0)
        let by_watch = stats
            .items(PlayStatsQuery {
                range_days: 7,
                sort: "WatchedDesc".to_owned(),
                page: 1,
                page_size: 2,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(by_watch.total, 3);
        assert_eq!(by_watch.items.len(), 2);
        assert_eq!(by_watch.items[0].item_id, i1);
        assert!((by_watch.items[0].completion_rate - 0.5).abs() < 1e-9);
        assert_eq!(by_watch.items[1].item_id, i2);
        assert_eq!(by_watch.items[1].series_name.as_deref(), Some("Show X"));
        assert_eq!(by_watch.items[1].watched_ms, 100_000);

        // Page 2 has remaining item i3 without overlap.
        let page2 = stats
            .items(PlayStatsQuery {
                range_days: 7,
                sort: "WatchedDesc".to_owned(),
                page: 2,
                page_size: 2,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(page2.items.len(), 1);
        assert_eq!(page2.items[0].item_id, i3);
        assert_eq!(page2.items[0].watched_ms, 0);

        // AvgWatchedDesc: i2 (100_000) > i1 (89_950) > i3 (0)
        let by_avg = stats
            .items(PlayStatsQuery {
                range_days: 7,
                sort: "AvgWatchedDesc".to_owned(),
                page: 1,
                page_size: 50,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(by_avg.items[0].item_id, i2);
        assert_eq!(by_avg.items[1].item_id, i1);

        // PlaysDesc: i1 (2) > i2 (1, tie-break by ItemId ASC -> i2 < i3)
        let by_plays = stats
            .items(PlayStatsQuery {
                range_days: 7,
                sort: "PlaysDesc".to_owned(),
                page: 1,
                page_size: 50,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(by_plays.items[0].item_id, i1);
        assert_eq!(by_plays.items[1].item_id, i2);
        assert_eq!(by_plays.items[2].item_id, i3);

        // Daily zero-fill length == RangeDays
        let ud = stats.user_detail(u1, 7).await.unwrap();
        assert_eq!(ud.daily.len(), 7);
        assert_eq!(ud.recent.len(), 3);
        let id = stats.item_detail(i1, 7).await.unwrap();
        assert_eq!(id.daily.len(), 7);
        assert_eq!(id.per_user.len(), 2);
    }

    #[tokio::test]
    async fn traffic_rollups_surface_heavy_users_even_without_play_events() {
        let db = test_db().await;
        let u_heavy = Uuid::from_u128(0x101);
        let u_light = Uuid::from_u128(0x102);
        let u_ghost = Uuid::from_u128(0x999);
        seed_user(&db, u_heavy, "heavy_dl").await;
        seed_user(&db, u_light, "light_viewer").await;

        let stats = FerrofinPlaybackStats::new(db.clone());
        let now = Utc::now();

        // Heavy user downloads directly without reporting /Sessions/Playing.
        stats.record_traffic(TrafficSample {
            profile: ferrofin_traits::client_access::classify_client("", "", "aria2/1"),
            user_id: u_heavy,
            bytes_sent: 5_000_000_000,
            media_bytes_sent: 4_800_000_000,
            request_count: 1,
            category: None,
            endpoint: None,
            at: now,
        });
        stats.record_traffic(TrafficSample {
            profile: ferrofin_traits::client_access::classify_client("", "", "aria2/1"),
            user_id: u_heavy,
            bytes_sent: 2_000_000_000,
            media_bytes_sent: 2_000_000_000,
            request_count: 1,
            category: None,
            endpoint: None,
            at: now,
        });
        // Light user generates small traffic.
        stats.record_traffic(TrafficSample {
            profile: ferrofin_traits::client_access::classify_client(
                "infuse-direct",
                "Apple TV",
                "",
            ),
            user_id: u_light,
            bytes_sent: 50_000_000,
            media_bytes_sent: 40_000_000,
            request_count: 3,
            category: None,
            endpoint: None,
            at: now,
        });
        // Non-existent user must be ignored without breaking the batch.
        stats.record_traffic(TrafficSample {
            profile: ClientProfile::default(),
            user_id: u_ghost,
            bytes_sent: 9_999_999,
            media_bytes_sent: 9_999_999,
            request_count: 1,
            category: None,
            endpoint: None,
            at: now,
        });

        // Wait for async writer batch to persist.
        for _ in 0..40 {
            let ov = stats.overview(1).await.unwrap();
            if ov.total_bytes_sent >= 7_050_000_000 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        let ov = stats.overview(1).await.unwrap();
        assert_eq!(ov.total_bytes_sent, 7_050_000_000);
        assert_eq!(ov.media_bytes_sent, 6_840_000_000);
        assert_eq!(ov.top_traffic_users.len(), 2);
        assert_eq!(ov.top_traffic_users[0].user_id, u_heavy);
        assert_eq!(ov.top_traffic_users[0].bytes_sent, 7_000_000_000);

        // Users sorted by BytesDesc must surface traffic-only user first.
        let page = stats
            .users(PlayStatsQuery {
                range_days: 7,
                sort: "BytesDesc".to_owned(),
                page: 1,
                page_size: 50,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(page.total, 2);
        assert_eq!(page.items[0].user_id, u_heavy);
        assert_eq!(page.items[0].plays, 0);
        assert_eq!(page.items[0].bytes_sent, 7_000_000_000);
        assert_eq!(page.items[0].media_bytes_sent, 6_800_000_000);
        assert_eq!(page.items[0].request_count, 2);

        // User detail includes daily bytes_sent for today.
        let detail = stats.user_detail(u_heavy, 7).await.unwrap();
        assert_eq!(detail.summary.bytes_sent, 7_000_000_000);
        assert_eq!(detail.daily.len(), 7);
        assert_eq!(detail.daily.last().unwrap().bytes_sent, 7_000_000_000);

        let settings = ferrofin_model::client_access::ClientAccessSettings::default();
        let distribution = stats.clients(1, &settings).await.unwrap();
        assert_eq!(distribution.apps.len(), 2);
        assert_eq!(distribution.apps[0].name, "aria2");
        assert_eq!(distribution.apps[0].active_users, 1);
        assert_eq!(distribution.apps[0].metrics.bytes_sent, 7_000_000_000);
        assert_eq!(distribution.apps[0].metrics.plays, 0);
        assert_eq!(distribution.platforms[1].name, "tvos");
        let client = stats.client_detail("INFUSE", 1, &settings).await.unwrap();
        assert_eq!(client.users[0].user_id, u_light);
        assert_eq!(client.variants[0].device, "Apple TV");
    }

    #[tokio::test]
    async fn request_frequency_aggregates_endpoints_peak_rpm_and_action_traces() {
        let db = test_db().await;
        let uid = Uuid::from_u128(0x201);
        let movie = Uuid::from_u128(0x202);
        seed_user(&db, uid, "alice").await;
        seed_item(&db, movie, "Demo Movie", None, Some(600_000_000)).await;

        let stats = FerrofinPlaybackStats::new(db.clone());
        let now = Utc::now();
        let profile = ferrofin_traits::client_access::classify_client("Yamby", "Pixel 9", "");

        for (cat, ep, status, dt) in [
            (
                ferrofin_model::playback_stats::RequestCategory::Playback,
                "POST /Items/{id}/PlaybackInfo",
                200,
                0,
            ),
            (
                ferrofin_model::playback_stats::RequestCategory::Playback,
                "GET /Videos/{id}/stream",
                200,
                1,
            ),
            (
                ferrofin_model::playback_stats::RequestCategory::Playback,
                "POST /Sessions/Playing/Progress",
                204,
                2,
            ),
            (
                ferrofin_model::playback_stats::RequestCategory::Images,
                "GET /Items/{id}/Images/Primary",
                404,
                3,
            ),
        ] {
            stats.record_request(ferrofin_traits::playback_stats::RequestSample {
                profile: profile.clone(),
                user_id: Some(uid),
                user_name: None,
                device_id: Some("dev-yamby".to_owned()),
                category: cat,
                endpoint: ep.to_owned(),
                target_item_id: Some(movie),
                status_code: status,
                at: now + TimeDelta::seconds(dt),
            });
        }

        for _ in 0..40 {
            let res = stats
                .requests(ferrofin_traits::playback_stats::RequestStatsQuery {
                    range_days: 1,
                    ..Default::default()
                })
                .await
                .unwrap();
            if res.total_requests >= 4 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        let res = stats
            .requests(ferrofin_traits::playback_stats::RequestStatsQuery {
                range_days: 1,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(res.total_requests, 4);
        assert_eq!(res.error_requests, 1);
        assert_eq!(res.peak_rpm, 4);
        assert_eq!(res.clients.len(), 1);
        assert_eq!(res.clients[0].client_app, "Yamby");
        assert_eq!(res.clients[0].categories.playback, 3);
        assert_eq!(res.clients[0].categories.images, 1);
        assert_eq!(res.recent_traces.len(), 1);
        assert_eq!(res.recent_traces[0].user_name, "alice");
        assert_eq!(res.recent_traces[0].target_name, "Demo Movie");
        assert_eq!(res.recent_traces[0].total_requests, 4);
    }
}
