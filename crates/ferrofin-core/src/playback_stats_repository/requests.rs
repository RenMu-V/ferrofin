//! SQLite persistence and aggregation queries for client request frequency analytics.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use ferrofin_db::Database;
use ferrofin_db::store::{datetime_to_db, guid_to_db};
use ferrofin_model::client_access::ClientPlatform;
use ferrofin_model::playback_stats::{
    ActionRequestTraceDto, ClientRequestFrequencyDto, RequestCategory, RequestCategoryCountsDto,
    RequestCategorySummaryDto, RequestEndpointSummaryDto, RequestFrequencyDto,
};
use ferrofin_traits::client_access::classify_client;
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::playback_stats::RequestStatsQuery;
use futures_util::TryStreamExt;
use sqlx::Row;
use uuid::Uuid;

use super::{parse_db_datetime, window_bounds};
use crate::db_error::db_err;
use crate::request_tracker::RawActionTrace;

/// In-memory batch rollup for `FerrofinRequestStatsDaily`.
#[derive(Clone, Copy, Default)]
pub(super) struct RequestRollup {
    pub requests: i64,
    pub errors: i64,
    pub bytes: i64,
    pub at: DateTime<Utc>,
}

/// In-memory batch rollup for `FerrofinClientRateDaily`.
#[derive(Clone, Copy, Default)]
pub(super) struct RateRollup {
    pub peak_rpm: i64,
    pub peak_at: DateTime<Utc>,
    pub requests: i64,
    pub errors: i64,
    pub at: DateTime<Utc>,
}

/// Composite batch rollup key for `FerrofinRequestStatsDaily`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct RequestRollupKey {
    pub day: String,
    pub user_id: Option<Uuid>,
    pub platform: ClientPlatform,
    pub client_app: String,
    pub category: RequestCategory,
    pub endpoint: String,
}

/// Composite batch rollup key for `FerrofinClientRateDaily`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct RateRollupKey {
    pub day: String,
    pub platform: ClientPlatform,
    pub client_app: String,
}

pub(super) async fn apply_request_rollup(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    key: &RequestRollupKey,
    rollup: RequestRollup,
) -> Result<(), sqlx::Error> {
    if let Some(uid) = key.user_id {
        sqlx::query(
            r#"INSERT INTO "FerrofinRequestStatsDaily"
               ("Day", "UserKey", "UserId", "Platform", "ClientApp", "Category", "Endpoint",
                "RequestCount", "ErrorCount", "BytesSent", "LastSeenAt")
               SELECT ?1, u."Id", u."Id", ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10
               FROM "Users" u WHERE u."Id" = ?2
               ON CONFLICT("Day", "UserKey", "Platform", "ClientApp", "Category", "Endpoint")
               DO UPDATE SET
                 "RequestCount" = "FerrofinRequestStatsDaily"."RequestCount" + excluded."RequestCount",
                 "ErrorCount"   = "FerrofinRequestStatsDaily"."ErrorCount"   + excluded."ErrorCount",
                 "BytesSent"    = "FerrofinRequestStatsDaily"."BytesSent"    + excluded."BytesSent",
                 "LastSeenAt"   = MAX("FerrofinRequestStatsDaily"."LastSeenAt", excluded."LastSeenAt")"#,
        )
        .bind(&key.day)
        .bind(guid_to_db(uid))
        .bind(key.platform.as_str())
        .bind(&key.client_app)
        .bind(key.category.as_str())
        .bind(&key.endpoint)
        .bind(rollup.requests)
        .bind(rollup.errors)
        .bind(rollup.bytes)
        .bind(datetime_to_db(rollup.at))
        .execute(&mut **tx)
        .await?;
    } else {
        sqlx::query(
            r#"INSERT INTO "FerrofinRequestStatsDaily"
               ("Day", "UserKey", "UserId", "Platform", "ClientApp", "Category", "Endpoint",
                "RequestCount", "ErrorCount", "BytesSent", "LastSeenAt")
               VALUES (?1, '', NULL, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
               ON CONFLICT("Day", "UserKey", "Platform", "ClientApp", "Category", "Endpoint")
               DO UPDATE SET
                 "RequestCount" = "FerrofinRequestStatsDaily"."RequestCount" + excluded."RequestCount",
                 "ErrorCount"   = "FerrofinRequestStatsDaily"."ErrorCount"   + excluded."ErrorCount",
                 "BytesSent"    = "FerrofinRequestStatsDaily"."BytesSent"    + excluded."BytesSent",
                 "LastSeenAt"   = MAX("FerrofinRequestStatsDaily"."LastSeenAt", excluded."LastSeenAt")"#,
        )
        .bind(&key.day)
        .bind(key.platform.as_str())
        .bind(&key.client_app)
        .bind(key.category.as_str())
        .bind(&key.endpoint)
        .bind(rollup.requests)
        .bind(rollup.errors)
        .bind(rollup.bytes)
        .bind(datetime_to_db(rollup.at))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

pub(super) async fn apply_rate_rollup(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    key: &RateRollupKey,
    rollup: RateRollup,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "FerrofinClientRateDaily"
           ("Day", "Platform", "ClientApp", "PeakRpm", "PeakMinuteAt",
            "TotalRequests", "ErrorRequests", "LastSeenAt")
           VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
           ON CONFLICT("Day", "Platform", "ClientApp") DO UPDATE SET
             "PeakMinuteAt" = CASE
                 WHEN excluded."PeakRpm" > "FerrofinClientRateDaily"."PeakRpm"
                     THEN excluded."PeakMinuteAt"
                 ELSE "FerrofinClientRateDaily"."PeakMinuteAt"
             END,
             "PeakRpm"       = MAX("FerrofinClientRateDaily"."PeakRpm", excluded."PeakRpm"),
             "TotalRequests" = "FerrofinClientRateDaily"."TotalRequests" + excluded."TotalRequests",
             "ErrorRequests" = "FerrofinClientRateDaily"."ErrorRequests" + excluded."ErrorRequests",
             "LastSeenAt"    = MAX("FerrofinClientRateDaily"."LastSeenAt", excluded."LastSeenAt")"#,
    )
    .bind(&key.day)
    .bind(key.platform.as_str())
    .bind(&key.client_app)
    .bind(rollup.peak_rpm)
    .bind(datetime_to_db(rollup.peak_at))
    .bind(rollup.requests)
    .bind(rollup.errors)
    .bind(datetime_to_db(rollup.at))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[allow(clippy::cast_precision_loss)]
fn share(value: i64, total: i64) -> f64 {
    if total > 0 {
        value as f64 / total as f64
    } else {
        0.0
    }
}

#[allow(clippy::cast_precision_loss)]
fn per_play(requests: i64, plays: i64) -> f64 {
    if plays > 0 {
        ((requests as f64 / plays as f64) * 10.0).round() / 10.0
    } else {
        0.0
    }
}

#[derive(Default)]
struct ClientAgg {
    app: String,
    platforms: HashSet<ClientPlatform>,
    total_requests: i64,
    error_requests: i64,
    bytes_sent: i64,
    categories: RequestCategoryCountsDto,
    last_seen_at: Option<DateTime<Utc>>,
}

#[derive(Default)]
struct EndpointAgg {
    category: RequestCategory,
    endpoint: String,
    requests: i64,
    errors: i64,
    bytes_sent: i64,
    by_app: HashMap<String, i64>,
}

#[allow(clippy::too_many_lines)]
pub(crate) async fn query(
    db: &Database,
    q: &RequestStatsQuery,
    raw_traces: Vec<RawActionTrace>,
) -> Result<RequestFrequencyDto, ServiceError> {
    let (start_ts, end_ts, dates) = window_bounds(Utc::now(), q.range_days);
    let first_day = dates.first().map_or("", String::as_str);
    let last_day = dates.last().map_or("", String::as_str);
    let app_filter = q
        .client_app
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let user_filter = q.user_id.map(guid_to_db);

    // 1. Aggregate daily request rows.
    let mut total_requests: i64 = 0;
    let mut error_requests: i64 = 0;
    let mut cat_totals: HashMap<RequestCategory, (i64, i64, i64)> = HashMap::new();
    let mut client_aggs: HashMap<String, ClientAgg> = HashMap::new();
    let mut endpoint_aggs: HashMap<(RequestCategory, String), EndpointAgg> = HashMap::new();

    let mut rows = sqlx::query(
        r#"SELECT "Platform", "ClientApp", "Category", "Endpoint",
                  SUM("RequestCount") AS "Requests",
                  SUM("ErrorCount") AS "Errors",
                  SUM("BytesSent") AS "BytesSent",
                  MAX("LastSeenAt") AS "LastSeenAt"
           FROM "FerrofinRequestStatsDaily"
           WHERE "Day" BETWEEN ?1 AND ?2
             AND (?3 IS NULL OR LOWER("ClientApp") = ?3)
             AND (?4 IS NULL OR "UserKey" = ?4)
           GROUP BY "Platform", "ClientApp", "Category", "Endpoint""#,
    )
    .bind(first_day)
    .bind(last_day)
    .bind(app_filter.as_deref())
    .bind(user_filter.as_deref())
    .fetch(db.pool());

    while let Some(row) = rows.try_next().await.map_err(db_err)? {
        let platform_str: String = row.try_get("Platform").map_err(db_err)?;
        let platform = ClientPlatform::from_key(&platform_str);
        let app: String = row.try_get("ClientApp").map_err(db_err)?;
        let category_str: String = row.try_get("Category").map_err(db_err)?;
        let category = RequestCategory::from_key(&category_str);
        let endpoint: String = row.try_get("Endpoint").map_err(db_err)?;
        let requests: i64 = row.try_get("Requests").map_err(db_err)?;
        let errors: i64 = row.try_get("Errors").map_err(db_err)?;
        let bytes_sent: i64 = row.try_get("BytesSent").map_err(db_err)?;
        let last_seen = parse_db_datetime(row.try_get("LastSeenAt").map_err(db_err)?);

        total_requests = total_requests.saturating_add(requests);
        error_requests = error_requests.saturating_add(errors);

        let cat = cat_totals.entry(category).or_insert((0, 0, 0));
        cat.0 = cat.0.saturating_add(requests);
        cat.1 = cat.1.saturating_add(errors);
        cat.2 = cat.2.saturating_add(bytes_sent);

        let app_key = app.to_ascii_lowercase();
        let client = client_aggs.entry(app_key).or_insert_with(|| ClientAgg {
            app: app.clone(),
            ..ClientAgg::default()
        });
        if app < client.app {
            client.app.clone_from(&app);
        }
        client.platforms.insert(platform);
        client.total_requests = client.total_requests.saturating_add(requests);
        client.error_requests = client.error_requests.saturating_add(errors);
        client.bytes_sent = client.bytes_sent.saturating_add(bytes_sent);
        client.categories.add(category, requests);
        client.last_seen_at = client.last_seen_at.max(last_seen);

        let ep = endpoint_aggs
            .entry((category, endpoint.clone()))
            .or_insert_with(|| EndpointAgg {
                category,
                endpoint,
                ..EndpointAgg::default()
            });
        ep.requests = ep.requests.saturating_add(requests);
        ep.errors = ep.errors.saturating_add(errors);
        ep.bytes_sent = ep.bytes_sent.saturating_add(bytes_sent);
        *ep.by_app.entry(app).or_insert(0) += requests;
    }

    // 2. Peak RPM per client app from `FerrofinClientRateDaily`.
    let mut peak_rpm_by_app: HashMap<String, i64> = HashMap::new();
    let mut global_peak_rpm: i64 = 0;
    let mut rate_rows = sqlx::query(
        r#"SELECT "ClientApp", MAX("PeakRpm") AS "PeakRpm"
           FROM "FerrofinClientRateDaily"
           WHERE "Day" BETWEEN ?1 AND ?2
             AND (?3 IS NULL OR LOWER("ClientApp") = ?3)
           GROUP BY "ClientApp""#,
    )
    .bind(first_day)
    .bind(last_day)
    .bind(app_filter.as_deref())
    .fetch(db.pool());

    while let Some(row) = rate_rows.try_next().await.map_err(db_err)? {
        let app: String = row.try_get("ClientApp").map_err(db_err)?;
        let peak: i64 = row.try_get("PeakRpm").map_err(db_err)?;
        let key = app.to_ascii_lowercase();
        let slot = peak_rpm_by_app.entry(key).or_insert(0);
        *slot = (*slot).max(peak);
        global_peak_rpm = global_peak_rpm.max(peak);
    }

    // 3. Play counts per client app so we can report average requests per play.
    let mut plays_by_app: HashMap<String, i64> = HashMap::new();
    let mut total_plays: i64 = 0;
    let mut play_rows = sqlx::query(
        r#"SELECT e."ClientApp", COALESCE(e."Client", '') AS "RawClient",
                  COALESCE(e."Device", '') AS "Device", COALESCE(e."UserAgent", '') AS "UserAgent",
                  COUNT(*) AS "Plays"
           FROM "FerrofinPlayEvents" e
           WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
             AND (?3 IS NULL OR e."UserId" = ?3)
           GROUP BY e."ClientApp", e."Client", e."Device", e."UserAgent""#,
    )
    .bind(&start_ts)
    .bind(&end_ts)
    .bind(user_filter.as_deref())
    .fetch(db.pool());

    while let Some(row) = play_rows.try_next().await.map_err(db_err)? {
        let stored_app: Option<String> = row.try_get("ClientApp").map_err(db_err)?;
        let raw_client: String = row.try_get("RawClient").map_err(db_err)?;
        let device: String = row.try_get("Device").map_err(db_err)?;
        let user_agent: String = row.try_get("UserAgent").map_err(db_err)?;
        let plays: i64 = row.try_get("Plays").map_err(db_err)?;
        let app = stored_app
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| classify_client(&raw_client, &device, &user_agent).app);
        let key = app.to_ascii_lowercase();
        if app_filter.as_ref().is_some_and(|filter| *filter != key) {
            continue;
        }
        *plays_by_app.entry(key).or_insert(0) += plays;
        total_plays = total_plays.saturating_add(plays);
    }

    // 4. Assemble categories, clients, and top endpoints.
    let categories: Vec<RequestCategorySummaryDto> = RequestCategory::ALL
        .into_iter()
        .map(|category| {
            let (requests, errors, bytes_sent) =
                cat_totals.get(&category).copied().unwrap_or((0, 0, 0));
            RequestCategorySummaryDto {
                category,
                requests,
                errors,
                share: share(requests, total_requests),
                bytes_sent,
            }
        })
        .collect();

    let mut clients: Vec<ClientRequestFrequencyDto> = client_aggs
        .into_iter()
        .map(|(key, agg)| {
            let mut platforms: Vec<ClientPlatform> = agg.platforms.into_iter().collect();
            platforms.sort_by_key(|p| p.as_str());
            let plays = plays_by_app.get(&key).copied().unwrap_or(0);
            let peak_rpm = peak_rpm_by_app.get(&key).copied().unwrap_or(0);
            ClientRequestFrequencyDto {
                client_app: agg.app,
                platforms,
                total_requests: agg.total_requests,
                error_requests: agg.error_requests,
                peak_rpm,
                plays,
                avg_requests_per_play: per_play(agg.total_requests, plays),
                categories: agg.categories,
                bytes_sent: agg.bytes_sent,
                last_seen_at: agg.last_seen_at,
            }
        })
        .collect();
    clients.sort_by(|a, b| {
        b.total_requests
            .cmp(&a.total_requests)
            .then_with(|| b.peak_rpm.cmp(&a.peak_rpm))
            .then_with(|| a.client_app.cmp(&b.client_app))
    });

    let mut top_endpoints: Vec<RequestEndpointSummaryDto> = endpoint_aggs
        .into_values()
        .map(|ep| {
            let top_client_app = ep
                .by_app
                .into_iter()
                .max_by(|(name_a, count_a), (name_b, count_b)| {
                    count_a.cmp(count_b).then_with(|| name_b.cmp(name_a))
                })
                .map_or_else(String::new, |(name, _)| name);
            RequestEndpointSummaryDto {
                category: ep.category,
                endpoint: ep.endpoint,
                request_count: ep.requests,
                error_count: ep.errors,
                share: share(ep.requests, total_requests),
                bytes_sent: ep.bytes_sent,
                top_client_app,
            }
        })
        .collect();
    top_endpoints.sort_by(|a, b| {
        b.request_count
            .cmp(&a.request_count)
            .then_with(|| b.error_count.cmp(&a.error_count))
            .then_with(|| a.endpoint.cmp(&b.endpoint))
    });
    top_endpoints.truncate(30);

    // 5. Resolve usernames and target item/library titles for recent live bursts.
    let recent_traces = resolve_traces(db, raw_traces).await?;

    Ok(RequestFrequencyDto {
        total_requests,
        error_requests,
        peak_rpm: global_peak_rpm,
        plays: total_plays,
        avg_requests_per_play: per_play(total_requests, total_plays),
        categories,
        clients,
        top_endpoints,
        recent_traces,
    })
}

async fn resolve_traces(
    db: &Database,
    raw_traces: Vec<RawActionTrace>,
) -> Result<Vec<ActionRequestTraceDto>, ServiceError> {
    if raw_traces.is_empty() {
        return Ok(Vec::new());
    }

    let user_ids: HashSet<Uuid> = raw_traces
        .iter()
        .filter(|t| t.user_name.is_none())
        .filter_map(|t| t.user_id)
        .collect();
    let item_ids: HashSet<Uuid> = raw_traces.iter().filter_map(|t| t.target_id).collect();

    let mut user_names: HashMap<String, String> = HashMap::new();
    if !user_ids.is_empty() {
        let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> =
            sqlx::QueryBuilder::new(r#"SELECT "Id", "Username" FROM "Users" WHERE "Id" IN ("#);
        let mut sep = qb.separated(", ");
        for uid in &user_ids {
            sep.push_bind(guid_to_db(*uid));
        }
        qb.push(")");
        let rows = qb.build().fetch_all(db.pool()).await.map_err(db_err)?;
        for row in rows {
            let id: String = row.try_get("Id").map_err(db_err)?;
            let name: String = row.try_get("Username").map_err(db_err)?;
            user_names.insert(id, name);
        }
    }

    let mut item_names: HashMap<String, String> = HashMap::new();
    if !item_ids.is_empty() {
        let mut qb: sqlx::QueryBuilder<sqlx::Sqlite> = sqlx::QueryBuilder::new(
            r#"SELECT "Id", COALESCE("Name", '') AS "Name" FROM "BaseItems" WHERE "Id" IN ("#,
        );
        let mut sep = qb.separated(", ");
        for iid in &item_ids {
            sep.push_bind(guid_to_db(*iid));
        }
        qb.push(")");
        let rows = qb.build().fetch_all(db.pool()).await.map_err(db_err)?;
        for row in rows {
            let id: String = row.try_get("Id").map_err(db_err)?;
            let name: String = row.try_get("Name").map_err(db_err)?;
            item_names.insert(id, name);
        }
    }

    Ok(raw_traces
        .into_iter()
        .map(|t| {
            let user_name = t
                .user_name
                .or_else(|| {
                    t.user_id
                        .and_then(|uid| user_names.get(&guid_to_db(uid)).cloned())
                })
                .unwrap_or_default();
            let target_name = t
                .target_id
                .and_then(|iid| item_names.get(&guid_to_db(iid)).cloned())
                .unwrap_or_default();
            let duration_ms = (t.last_at - t.started_at).num_milliseconds().max(0);
            ActionRequestTraceDto {
                kind: t.kind,
                user_id: t.user_id,
                user_name,
                client_app: t.client_app,
                platform: t.platform,
                device: t.device,
                target_id: t.target_id,
                target_name,
                started_at: t.started_at,
                last_at: t.last_at,
                duration_ms,
                total_requests: t.total_requests,
                error_requests: t.error_requests,
                bytes_sent: t.bytes_sent,
                endpoints: t.endpoints,
            }
        })
        .collect())
}
