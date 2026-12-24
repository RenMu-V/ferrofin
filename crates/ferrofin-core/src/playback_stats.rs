//! [`FerrofinPlaybackStats`] — concrete [`PlaybackStats`] recorder and query
//! engine over SQLite (`FerrofinPlayEvents`).
//!
//! # Why writes are queued and batched
//!
//! Playback start/progress/stop reports arrive on the hot playback path. Just
//! like [`crate::playback_metrics::FerrofinPlaybackMetrics`], every write event
//! is handed to a bounded `tokio::sync::mpsc` channel (`try_send`, never
//! awaiting or failing) and drained in batches of up to 256 events inside a
//! single SQLite writer transaction. Storage or queue failures are logged and
//! swallowed so statistics can never block or break playback.
//!
//! A background sweep runs at startup and every 60 seconds to transition stale
//! `playing` rows (no report for [`STALE_MINUTES`] minutes) to `abandoned` with
//! `StoppedAt = LastReportAt`.

use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeDelta, TimeZone, Utc};
use ferrofin_db::Database;
use ferrofin_db::store::{datetime_to_db, guid_to_db};
use ferrofin_model::playback_stats::{
    PlayDailyDto, PlayItemDetailDto, PlayItemPageDto, PlayItemRowDto, PlayItemUserDto,
    PlayRecentDto, PlayUserDetailDto, PlayUserPageDto, PlayUserRowDto, PlaybackOverviewDto,
    TopItemDto, TopUserDto,
};
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::playback_stats::{
    DEFAULT_QUEUE_DEPTH, PlayProgress, PlayStart, PlayStatsQuery, PlayStop, PlaybackStats,
    STALE_MINUTES, TICKS_PER_MS, TZ_OFFSET_SECS,
};
use sqlx::Row;
use tokio::sync::mpsc;
use tracing::warn;
use uuid::Uuid;

use crate::db_error::db_err;

/// Maximum number of queued write events folded into a single transaction.
const BATCH: usize = 256;

/// Interval between background stale-session sweeps.
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// SQL expression computing progress-based watched duration in milliseconds,
/// clamped to `[0, RunTimeTicks / 10_000]` when `RunTimeTicks > 0`.
const WATCHED_MS_EXPR: &str = r#"MIN(
    CAST(MAX(0, e."MaxPositionTicks" - e."StartPositionTicks") / 10000 AS INTEGER),
    CASE
        WHEN b."RunTimeTicks" IS NOT NULL AND b."RunTimeTicks" > 0
            THEN CAST(b."RunTimeTicks" / 10000 AS INTEGER)
        ELSE 9223372036854775807
    END
)"#;

/// SQL predicate evaluating whether a play event reached the 90% completion bar.
const COMPLETED_EXPR: &str = r#"CASE
    WHEN b."RunTimeTicks" IS NOT NULL
         AND b."RunTimeTicks" > 0
         AND e."MaxPositionTicks" * 10 >= b."RunTimeTicks" * 9
        THEN 1
    ELSE 0
END"#;

/// SQL expression converting UTC `StartedAt` (`YYYY-MM-DD HH:MM:SS[.fff]`) to
/// a `+08:00` calendar date (`YYYY-MM-DD`) without sub-second rounding drift.
const SHANGHAI_DATE_EXPR: &str =
    r#"substr(datetime(substr(e."StartedAt", 1, 19), '+8 hours'), 1, 10)"#;

/// One queued write event, stamped at submission time.
enum Event {
    Start(PlayStart),
    Progress(PlayProgress),
    Stop(PlayStop),
}

/// Concrete SQLite-backed playback statistics recorder and query service.
#[derive(Clone)]
pub struct FerrofinPlaybackStats {
    db: Database,
    tx: mpsc::Sender<Event>,
}

impl std::fmt::Debug for FerrofinPlaybackStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FerrofinPlaybackStats")
            .finish_non_exhaustive()
    }
}

impl FerrofinPlaybackStats {
    /// Creates the service with [`DEFAULT_QUEUE_DEPTH`] and spawns both the
    /// batch writer task and the 60-second stale-session sweep task.
    ///
    /// Must be called from within a Tokio runtime.
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self::with_queue_depth(db, DEFAULT_QUEUE_DEPTH)
    }

    /// Creates the service with an explicit queue capacity (`0` falls back to
    /// [`DEFAULT_QUEUE_DEPTH`]).
    #[must_use]
    pub fn with_queue_depth(db: Database, depth: usize) -> Self {
        let capacity = if depth == 0 {
            DEFAULT_QUEUE_DEPTH
        } else {
            depth
        };
        let (tx, rx) = mpsc::channel(capacity);
        tokio::spawn(drain(db.clone(), rx));
        tokio::spawn(sweep_loop(db.clone()));
        Self { db, tx }
    }

    fn enqueue(&self, event: Event) {
        if self.tx.try_send(event).is_err() {
            warn!("playback-stats queue full or closed; dropping one event");
        }
    }

    /// Marks stale `playing` sessions (older than [`STALE_MINUTES`] before `now`)
    /// as `abandoned` with `StoppedAt = LastReportAt`.
    pub(crate) async fn sweep_stale_at(
        db: &Database,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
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
}

/// Periodically marks stale `playing` rows as `abandoned` (runs once immediately
/// at startup, then every [`SWEEP_INTERVAL`]).
async fn sweep_loop(db: Database) {
    let mut ticker = tokio::time::interval(SWEEP_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        if let Err(err) = FerrofinPlaybackStats::sweep_stale_at(&db, Utc::now()).await {
            warn!(%err, "failed to sweep stale playback-stats sessions");
        }
    }
}

/// Drains queued events in batches of up to [`BATCH`] inside one writer
/// transaction per batch.
async fn drain(db: Database, mut rx: mpsc::Receiver<Event>) {
    let mut batch: Vec<Event> = Vec::with_capacity(BATCH);
    while rx.recv_many(&mut batch, BATCH).await > 0 {
        if let Err(err) = apply_batch(&db, &batch).await {
            warn!(%err, count = batch.len(), "failed to persist playback stats batch");
        }
        batch.clear();
    }
}

async fn apply_batch(db: &Database, batch: &[Event]) -> Result<(), sqlx::Error> {
    let mut tx = db.writer().begin().await?;
    for event in batch {
        match event {
            Event::Start(ev) => {
                if ev.user_id.is_nil() {
                    warn!(play_key = %ev.play_key, "skipping play start with nil user id");
                    continue;
                }
                let at = datetime_to_db(ev.at);
                let pos = ev.position_ticks.max(0);
                sqlx::query(
                    r#"INSERT INTO "FerrofinPlayEvents"
                       ("PlayKey","UserId","ItemId","StartedAt","LastReportAt",
                        "StartPositionTicks","MaxPositionTicks","PlayMethod",
                        "Client","DeviceId","Status")
                       VALUES (?1,?2,?3,?4,?4,?5,?5,?6,?7,?8,'playing')
                       ON CONFLICT("PlayKey") DO UPDATE SET
                         "StartedAt"          = excluded."StartedAt",
                         "StartPositionTicks" = excluded."StartPositionTicks",
                         "MaxPositionTicks"   = MAX("FerrofinPlayEvents"."MaxPositionTicks", excluded."MaxPositionTicks"),
                         "PlayMethod"         = excluded."PlayMethod",
                         "Client"             = excluded."Client",
                         "DeviceId"           = excluded."DeviceId",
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
                .bind(&ev.client)
                .bind(&ev.device_id)
                .execute(&mut *tx)
                .await?;
            }
            Event::Progress(ev) => {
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
                .execute(&mut *tx)
                .await?;
                if res.rows_affected() == 0 {
                    if let (Some(user_id), Some(item_id)) = (ev.user_id, ev.item_id)
                        && !user_id.is_nil()
                    {
                        sqlx::query(
                            r#"INSERT INTO "FerrofinPlayEvents"
                               ("PlayKey","UserId","ItemId","StartedAt","LastReportAt",
                                "StartPositionTicks","MaxPositionTicks","PlayMethod",
                                "Client","DeviceId","Status")
                               VALUES (?1,?2,?3,?4,?4,?5,?5,?6,?7,?8,'playing')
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
                        .bind(&ev.client)
                        .bind(&ev.device_id)
                        .execute(&mut *tx)
                        .await?;
                    } else {
                        warn!(
                            play_key = %ev.play_key,
                            "skipping orphan playback progress without user/item identity"
                        );
                    }
                }
            }
            Event::Stop(ev) => {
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
                .execute(&mut *tx)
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
                                "Client","DeviceId","Status")
                               VALUES (?1,?2,?3,?4,?4,?4,?5,?5,?6,?7,?8,'stopped')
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
                        .bind(&ev.client)
                        .bind(&ev.device_id)
                        .execute(&mut *tx)
                        .await?;
                    } else {
                        warn!(
                            play_key = %ev.play_key,
                            "skipping orphan playback stop without user/item identity"
                        );
                    }
                }
            }
        }
    }
    tx.commit().await
}

fn shanghai_offset() -> FixedOffset {
    FixedOffset::east_opt(TZ_OFFSET_SECS).expect("+08:00 fixed offset is valid")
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
    let mut by_date: HashMap<String, (i64, i64)> = HashMap::with_capacity(rows.len());
    for (date, plays, watched_ms) in rows {
        by_date.insert(date, (plays, watched_ms));
    }
    dates
        .into_iter()
        .map(|date| {
            let (plays, watched_ms) = by_date.get(&date).copied().unwrap_or((0, 0));
            PlayDailyDto {
                date,
                plays,
                watched_ms,
            }
        })
        .collect()
}

fn runtime_ticks_to_ms(ticks: Option<i64>) -> Option<i64> {
    ticks.filter(|t| *t > 0).map(|t| t / TICKS_PER_MS)
}

#[async_trait]
impl PlaybackStats for FerrofinPlaybackStats {
    async fn on_start(&self, ev: PlayStart) -> Result<(), ServiceError> {
        self.enqueue(Event::Start(ev));
        Ok(())
    }

    async fn on_progress(&self, ev: PlayProgress) -> Result<(), ServiceError> {
        self.enqueue(Event::Progress(ev));
        Ok(())
    }

    async fn on_stop(&self, ev: PlayStop) -> Result<(), ServiceError> {
        self.enqueue(Event::Stop(ev));
        Ok(())
    }

    async fn overview(&self, range_days: i64) -> Result<PlaybackOverviewDto, ServiceError> {
        let (start, end, _) = window_bounds(Utc::now(), range_days);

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
            .fetch_one(self.db.pool())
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
            .fetch_all(self.db.pool())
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
            .fetch_all(self.db.pool())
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

        Ok(PlaybackOverviewDto {
            live_sessions: 0,
            live_users: 0,
            plays,
            watched_ms,
            avg_watched_ms,
            active_users,
            top_items,
            top_users,
        })
    }

    async fn users(&self, q: PlayStatsQuery) -> Result<PlayUserPageDto, ServiceError> {
        let (start, end, _) = window_bounds(Utc::now(), q.range_days);
        let (limit, offset) = normalize_page(&q);
        let search_pat = q
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(like_contains_pattern);

        let order_clause = match q.sort.as_str() {
            "WatchedDesc" => r#""WatchedMs" DESC, e."UserId" ASC"#,
            "LastPlayedDesc" => r#""LastPlayedAt" DESC, e."UserId" ASC"#,
            _ => r#""Plays" DESC, e."UserId" ASC"#,
        };

        let total: i64 = if let Some(pat) = &search_pat {
            sqlx::query_scalar(
                r#"SELECT COUNT(DISTINCT e."UserId")
                   FROM "FerrofinPlayEvents" e
                   LEFT JOIN "Users" u ON u."Id" = e."UserId"
                   WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
                     AND LOWER(COALESCE(u."Username", '')) LIKE LOWER(?3) ESCAPE '\'"#,
            )
            .bind(&start)
            .bind(&end)
            .bind(pat)
            .fetch_one(self.db.pool())
            .await
            .map_err(db_err)?
        } else {
            sqlx::query_scalar(
                r#"SELECT COUNT(DISTINCT e."UserId")
                   FROM "FerrofinPlayEvents" e
                   WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2"#,
            )
            .bind(&start)
            .bind(&end)
            .fetch_one(self.db.pool())
            .await
            .map_err(db_err)?
        };

        if total == 0 {
            return Ok(PlayUserPageDto {
                total: 0,
                items: Vec::new(),
            });
        }

        let rows_sql = if search_pat.is_some() {
            format!(
                r#"SELECT
                     e."UserId" AS "UserId",
                     COALESCE(u."Username", '') AS "Name",
                     COUNT(*) AS "Plays",
                     COUNT(DISTINCT e."ItemId") AS "DistinctItems",
                     COALESCE(SUM({WATCHED_MS_EXPR}), 0) AS "WatchedMs",
                     COALESCE(SUM({COMPLETED_EXPR}), 0) AS "CompletedPlays",
                     MAX(e."StartedAt") AS "LastPlayedAt"
                   FROM "FerrofinPlayEvents" e
                   LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
                   LEFT JOIN "Users" u ON u."Id" = e."UserId"
                   WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
                     AND LOWER(COALESCE(u."Username", '')) LIKE LOWER(?3) ESCAPE '\'
                   GROUP BY e."UserId"
                   ORDER BY {order_clause}
                   LIMIT ?4 OFFSET ?5"#
            )
        } else {
            format!(
                r#"SELECT
                     e."UserId" AS "UserId",
                     COALESCE(u."Username", '') AS "Name",
                     COUNT(*) AS "Plays",
                     COUNT(DISTINCT e."ItemId") AS "DistinctItems",
                     COALESCE(SUM({WATCHED_MS_EXPR}), 0) AS "WatchedMs",
                     COALESCE(SUM({COMPLETED_EXPR}), 0) AS "CompletedPlays",
                     MAX(e."StartedAt") AS "LastPlayedAt"
                   FROM "FerrofinPlayEvents" e
                   LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
                   LEFT JOIN "Users" u ON u."Id" = e."UserId"
                   WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
                   GROUP BY e."UserId"
                   ORDER BY {order_clause}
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
                .fetch_all(self.db.pool())
                .await
                .map_err(db_err)?
        } else {
            sqlx::query(sqlx::AssertSqlSafe(rows_sql))
                .bind(&start)
                .bind(&end)
                .bind(limit)
                .bind(offset)
                .fetch_all(self.db.pool())
                .await
                .map_err(db_err)?
        };

        let mut items = Vec::with_capacity(raw_rows.len());
        for r in raw_rows {
            let user_id_str: String = r.try_get("UserId").map_err(db_err)?;
            let plays: i64 = r.try_get("Plays").map_err(db_err)?;
            let watched_ms: i64 = r.try_get("WatchedMs").map_err(db_err)?;
            let last_str: Option<String> = r.try_get("LastPlayedAt").map_err(db_err)?;
            items.push(PlayUserRowDto {
                user_id: parse_uuid_or_nil(&user_id_str),
                name: r.try_get("Name").map_err(db_err)?,
                plays,
                distinct_items: r.try_get("DistinctItems").map_err(db_err)?,
                watched_ms,
                avg_watched_ms: if plays > 0 { watched_ms / plays } else { 0 },
                completed_plays: r.try_get("CompletedPlays").map_err(db_err)?,
                live_now: 0,
                last_played_at: last_str.as_deref().and_then(parse_db_datetime),
            });
        }

        Ok(PlayUserPageDto { total, items })
    }

    async fn user_detail(
        &self,
        user_id: Uuid,
        range_days: i64,
    ) -> Result<PlayUserDetailDto, ServiceError> {
        let (start, end, dates) = window_bounds(Utc::now(), range_days);
        let uid_db = guid_to_db(user_id);

        let username: Option<String> =
            sqlx::query_scalar(r#"SELECT "Username" FROM "Users" WHERE "Id" = ?1"#)
                .bind(&uid_db)
                .fetch_optional(self.db.pool())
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
            .fetch_one(self.db.pool())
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
            .fetch_all(self.db.pool())
            .await
            .map_err(db_err)?;
        let daily = fill_daily(dates, daily_rows);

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
            .fetch_all(self.db.pool())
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

    async fn items(&self, q: PlayStatsQuery) -> Result<PlayItemPageDto, ServiceError> {
        let (start, end, _) = window_bounds(Utc::now(), q.range_days);
        let (limit, offset) = normalize_page(&q);
        let search_pat = q
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(like_contains_pattern);

        let total: i64 = if let Some(pat) = &search_pat {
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
            .fetch_one(self.db.pool())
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
            .fetch_one(self.db.pool())
            .await
            .map_err(db_err)?
        };

        if total == 0 {
            return Ok(PlayItemPageDto {
                total: 0,
                items: Vec::new(),
            });
        }

        let order_by = match q.sort.as_str() {
            "PlaysDesc" => r#""Plays" DESC, "ItemId" ASC"#,
            "AvgWatchedDesc" => r#""AvgWatchedMs" DESC, "ItemId" ASC"#,
            _ => r#""WatchedMs" DESC, "ItemId" ASC"#,
        };

        let rows_sql = if search_pat.is_some() {
            format!(
                r#"SELECT
                     e."ItemId" AS "ItemId",
                     COALESCE(b."Name", '') AS "Name",
                     b."SeriesName" AS "SeriesName",
                     b."RunTimeTicks" AS "RunTimeTicks",
                     COUNT(*) AS "Plays",
                     COUNT(DISTINCT e."UserId") AS "UniqueUsers",
                     COALESCE(SUM({WATCHED_MS_EXPR}), 0) AS "WatchedMs",
                     CAST(COALESCE(SUM({WATCHED_MS_EXPR}), 0) / COUNT(*) AS INTEGER) AS "AvgWatchedMs",
                     COALESCE(SUM({COMPLETED_EXPR}), 0) AS "CompletedPlays"
                   FROM "FerrofinPlayEvents" e
                   LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
                   WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
                     AND LOWER(COALESCE(b."Name", '')) LIKE LOWER(?3) ESCAPE '\'
                   GROUP BY e."ItemId"
                   ORDER BY {order_by}
                   LIMIT ?4 OFFSET ?5"#
            )
        } else {
            format!(
                r#"SELECT
                     e."ItemId" AS "ItemId",
                     COALESCE(b."Name", '') AS "Name",
                     b."SeriesName" AS "SeriesName",
                     b."RunTimeTicks" AS "RunTimeTicks",
                     COUNT(*) AS "Plays",
                     COUNT(DISTINCT e."UserId") AS "UniqueUsers",
                     COALESCE(SUM({WATCHED_MS_EXPR}), 0) AS "WatchedMs",
                     CAST(COALESCE(SUM({WATCHED_MS_EXPR}), 0) / COUNT(*) AS INTEGER) AS "AvgWatchedMs",
                     COALESCE(SUM({COMPLETED_EXPR}), 0) AS "CompletedPlays"
                   FROM "FerrofinPlayEvents" e
                   LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
                   WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
                   GROUP BY e."ItemId"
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
                .fetch_all(self.db.pool())
                .await
                .map_err(db_err)?
        } else {
            sqlx::query(sqlx::AssertSqlSafe(rows_sql))
                .bind(&start)
                .bind(&end)
                .bind(limit)
                .bind(offset)
                .fetch_all(self.db.pool())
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

    async fn item_detail(
        &self,
        item_id: Uuid,
        range_days: i64,
    ) -> Result<PlayItemDetailDto, ServiceError> {
        let (start, end, dates) = window_bounds(Utc::now(), range_days);
        let iid_db = guid_to_db(item_id);

        let meta: Option<(Option<String>, Option<String>, Option<i64>)> = sqlx::query_as(
            r#"SELECT "Name", "SeriesName", "RunTimeTicks" FROM "BaseItems" WHERE "Id" = ?1"#,
        )
        .bind(&iid_db)
        .fetch_optional(self.db.pool())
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
            .fetch_one(self.db.pool())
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
            .fetch_all(self.db.pool())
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
            .fetch_all(self.db.pool())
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
}

#[cfg(test)]
mod tests {
    use super::*;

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

    async fn await_status(
        db: &Database,
        play_key: &str,
        expected_status: &str,
    ) -> (i64, i64, Option<i64>, Option<String>, String) {
        for _ in 0..200 {
            let row: Option<(i64, i64, Option<i64>, Option<String>, String)> = sqlx::query_as(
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

        let swept = FerrofinPlaybackStats::sweep_stale_at(&db, Utc::now())
            .await
            .unwrap();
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
        assert!(ov.top_items.is_empty());
        assert!(ov.top_users.is_empty());

        let up = stats
            .users(PlayStatsQuery {
                range_days: 30,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(up.total, 0);
        assert!(up.items.is_empty());

        let ip = stats
            .items(PlayStatsQuery {
                range_days: 30,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(ip.total, 0);
        assert!(ip.items.is_empty());

        let ud = stats.user_detail(Uuid::from_u128(1), 7).await.unwrap();
        assert_eq!(ud.daily.len(), 7);
        assert_eq!(ud.summary.plays, 0);

        let id = stats.item_detail(Uuid::from_u128(2), 7).await.unwrap();
        assert_eq!(id.daily.len(), 7);
        assert!((id.summary.completion_rate - 0.0).abs() < f64::EPSILON);
    }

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
}
