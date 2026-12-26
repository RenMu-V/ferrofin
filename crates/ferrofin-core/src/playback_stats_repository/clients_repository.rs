//! Client traffic rollups and playback aggregates.

use std::collections::{HashMap, HashSet};

use chrono::Utc;
use ferrofin_db::Database;
use ferrofin_db::store::{datetime_to_db, guid_to_db};
use ferrofin_model::client_access::{ClientAccessDecision, ClientAccessSettings, ClientPlatform};
use ferrofin_model::playback_stats::{
    ClientDetailDto, ClientDistributionDto, ClientMetricsDto, ClientSummaryDto, ClientUserDto,
    ClientVariantDto,
};
use ferrofin_traits::client_access::{ClientProfile, allows, classify_client};
use ferrofin_traits::error::ServiceError;
use futures_util::TryStreamExt;
use sqlx::Row;
use uuid::Uuid;

use super::{TrafficRollup, WATCHED_MS_EXPR, parse_db_datetime, parse_uuid_or_nil, window_bounds};
use crate::db_error::db_err;

pub(super) async fn apply_traffic(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    user_id: Uuid,
    day: &str,
    profile: &ClientProfile,
    rollup: TrafficRollup,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "FerrofinClientStatsDaily"
           ("UserId", "Day", "Platform", "ClientApp", "RawClient", "Device", "UserAgent",
            "BytesSent", "MediaBytesSent", "RequestCount", "LastSeenAt")
           SELECT "Id", ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11 FROM "Users" WHERE "Id" = ?1
           ON CONFLICT DO UPDATE SET
             "BytesSent" = "BytesSent" + excluded."BytesSent",
             "MediaBytesSent" = "MediaBytesSent" + excluded."MediaBytesSent",
             "RequestCount" = "RequestCount" + excluded."RequestCount",
             "LastSeenAt" = MAX("LastSeenAt", excluded."LastSeenAt")"#,
    )
    .bind(guid_to_db(user_id))
    .bind(day)
    .bind(profile.platform.as_str())
    .bind(&profile.app)
    .bind(&profile.raw_client)
    .bind(&profile.device)
    .bind(&profile.user_agent)
    .bind(rollup.bytes)
    .bind(rollup.media)
    .bind(rollup.requests)
    .bind(datetime_to_db(rollup.at))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

struct Observation {
    user_id: Uuid,
    username: String,
    profile: ClientProfile,
    metrics: ClientMetricsDto,
}

async fn for_each_observation(
    db: &Database,
    days: i64,
    mut consume: impl FnMut(Observation),
) -> Result<(), ServiceError> {
    let (start, end, dates) = window_bounds(Utc::now(), days);
    let sql = format!(
        r#"SELECT o.*, COALESCE(u."Username", '') AS "Username" FROM (
             SELECT e."UserId", e."Platform", e."ClientApp", COALESCE(e."Client", '') AS "RawClient",
                    COALESCE(e."Device", '') AS "Device", COALESCE(e."UserAgent", '') AS "UserAgent",
                    COUNT(*) AS "Plays", SUM({WATCHED_MS_EXPR}) AS "WatchedMs", 0 AS "BytesSent",
                    0 AS "MediaBytesSent", 0 AS "RequestCount", MAX(e."LastReportAt") AS "LastSeenAt"
             FROM "FerrofinPlayEvents" e LEFT JOIN "BaseItems" b ON b."Id" = e."ItemId"
             WHERE e."StartedAt" >= ?1 AND e."StartedAt" < ?2
             GROUP BY e."UserId", e."Platform", e."ClientApp", e."Client", e."Device", e."UserAgent"
             UNION ALL
             SELECT "UserId", "Platform", "ClientApp", "RawClient", "Device", "UserAgent",
                    0, 0, SUM("BytesSent"), SUM("MediaBytesSent"), SUM("RequestCount"), MAX("LastSeenAt")
             FROM "FerrofinClientStatsDaily" WHERE "Day" BETWEEN ?3 AND ?4
             GROUP BY "UserId", "Platform", "ClientApp", "RawClient", "Device", "UserAgent"
           ) o INNER JOIN "Users" u ON u."Id" = o."UserId""#,
    );
    let mut rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(start)
        .bind(end)
        .bind(dates.first())
        .bind(dates.last())
        .try_map(|row: sqlx::sqlite::SqliteRow| {
            let raw_client: String = row.try_get("RawClient")?;
            let device: String = row.try_get("Device")?;
            let user_agent: String = row.try_get("UserAgent")?;
            let reclassified = classify_client(&raw_client, &device, &user_agent);
            let stored_platform = row
                .try_get::<Option<String>, _>("Platform")?
                .map(|platform| ClientPlatform::from_key(&platform));
            let stored_app = row
                .try_get::<Option<String>, _>("ClientApp")?
                .filter(|app| !app.is_empty());
            let platform = if reclassified.platform != ClientPlatform::Other {
                reclassified.platform
            } else {
                stored_platform.unwrap_or(ClientPlatform::Other)
            };
            let app = if !raw_client.is_empty() || !user_agent.is_empty() {
                reclassified.app
            } else {
                stored_app.unwrap_or(reclassified.app)
            };
            let profile = ClientProfile {
                platform,
                app,
                raw_client,
                device,
                user_agent,
            };
            Ok(Observation {
                user_id: parse_uuid_or_nil(row.try_get("UserId")?),
                username: row.try_get("Username")?,
                profile,
                metrics: ClientMetricsDto {
                    plays: row.try_get("Plays")?,
                    watched_ms: row.try_get("WatchedMs")?,
                    bytes_sent: row.try_get("BytesSent")?,
                    media_bytes_sent: row.try_get("MediaBytesSent")?,
                    request_count: row.try_get("RequestCount")?,
                    last_seen_at: parse_db_datetime(row.try_get("LastSeenAt")?),
                },
            })
        })
        .fetch(db.pool());
    while let Some(observation) = rows.try_next().await.map_err(db_err)? {
        consume(observation);
    }
    Ok(())
}

fn accumulate(metrics: &mut ClientMetricsDto, source: &ClientMetricsDto) {
    metrics.plays = metrics.plays.saturating_add(source.plays);
    metrics.watched_ms = metrics.watched_ms.saturating_add(source.watched_ms);
    metrics.bytes_sent = metrics.bytes_sent.saturating_add(source.bytes_sent);
    metrics.media_bytes_sent = metrics
        .media_bytes_sent
        .saturating_add(source.media_bytes_sent);
    metrics.request_count = metrics.request_count.saturating_add(source.request_count);
    metrics.last_seen_at = metrics.last_seen_at.max(source.last_seen_at);
}

#[derive(Default)]
struct Group {
    name: String,
    platforms: HashSet<ClientPlatform>,
    users: HashSet<Uuid>,
    metrics: ClientMetricsDto,
    allowed: bool,
    blocked: bool,
}

impl Group {
    fn add(&mut self, name: &str, observation: &Observation, allowed: bool) {
        if self.name.is_empty() || name < self.name.as_str() {
            name.clone_into(&mut self.name);
        }
        self.platforms.insert(observation.profile.platform);
        self.users.insert(observation.user_id);
        self.allowed |= allowed;
        self.blocked |= !allowed;
        accumulate(&mut self.metrics, &observation.metrics);
    }

    fn summary(self, totals: &ClientMetricsDto) -> ClientSummaryDto {
        let mut platforms: Vec<_> = self.platforms.into_iter().collect();
        platforms.sort_by_key(|platform| platform.as_str());
        ClientSummaryDto {
            name: self.name,
            platforms,
            active_users: self.users.len(),
            traffic_share: share(self.metrics.bytes_sent, totals.bytes_sent),
            play_share: share(self.metrics.plays, totals.plays),
            metrics: self.metrics,
            access: match (self.allowed, self.blocked) {
                (true, true) => ClientAccessDecision::Mixed,
                (false, true) => ClientAccessDecision::Blocked,
                _ => ClientAccessDecision::Allowed,
            },
        }
    }
}

#[allow(clippy::cast_precision_loss)]
fn share(value: i64, total: i64) -> f64 {
    if total > 0 {
        value as f64 / total as f64
    } else {
        0.0
    }
}

fn summarize<G>(groups: HashMap<G, Group>, totals: &ClientMetricsDto) -> Vec<ClientSummaryDto> {
    let mut result: Vec<_> = groups
        .into_values()
        .map(|group| group.summary(totals))
        .collect();
    result.sort_by(|a, b| {
        b.metrics
            .bytes_sent
            .cmp(&a.metrics.bytes_sent)
            .then_with(|| b.metrics.plays.cmp(&a.metrics.plays))
            .then_with(|| a.name.cmp(&b.name))
    });
    result
}

pub(crate) async fn distribution(
    db: &Database,
    days: i64,
    settings: &ClientAccessSettings,
) -> Result<ClientDistributionDto, ServiceError> {
    let mut platforms = HashMap::<ClientPlatform, Group>::new();
    let mut apps = HashMap::<String, Group>::new();
    let mut totals = ClientMetricsDto::default();
    for_each_observation(db, days, |observation| {
        let profile = &observation.profile;
        let allowed = allows(settings, profile);
        platforms.entry(profile.platform).or_default().add(
            profile.platform.as_str(),
            &observation,
            allowed,
        );
        apps.entry(profile.app.to_ascii_lowercase())
            .or_default()
            .add(&profile.app, &observation, allowed);
        accumulate(&mut totals, &observation.metrics);
    })
    .await?;
    Ok(ClientDistributionDto {
        platforms: summarize(platforms, &totals),
        apps: summarize(apps, &totals),
    })
}

pub(crate) async fn detail(
    db: &Database,
    app: &str,
    days: i64,
    settings: &ClientAccessSettings,
) -> Result<ClientDetailDto, ServiceError> {
    let mut group = Group::default();
    let mut totals = ClientMetricsDto::default();
    let mut users = HashMap::<Uuid, ClientUserDto>::new();
    let mut variants = HashSet::new();
    for_each_observation(db, days, |observation| {
        accumulate(&mut totals, &observation.metrics);
        let profile = &observation.profile;
        if !profile.app.eq_ignore_ascii_case(app) {
            return;
        }
        let allowed = allows(settings, profile);
        group.add(&profile.app, &observation, allowed);
        let user = users
            .entry(observation.user_id)
            .or_insert_with(|| ClientUserDto {
                user_id: observation.user_id,
                name: observation.username,
                metrics: ClientMetricsDto::default(),
            });
        accumulate(&mut user.metrics, &observation.metrics);
        variants.insert(observation.profile);
    })
    .await?;
    if users.is_empty() {
        return Err(ServiceError::not_found("所选时段内没有该客户端的活动记录"));
    }
    let mut users: Vec<_> = users.into_values().collect();
    users.sort_by(|a, b| {
        b.metrics
            .bytes_sent
            .cmp(&a.metrics.bytes_sent)
            .then_with(|| b.metrics.plays.cmp(&a.metrics.plays))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.user_id.cmp(&b.user_id))
    });
    let mut variants: Vec<_> = variants
        .into_iter()
        .map(|profile| {
            let allowed = allows(settings, &profile);
            ClientVariantDto {
                platform: profile.platform,
                raw_client: profile.raw_client,
                device: profile.device,
                user_agent: profile.user_agent,
                access: if allowed {
                    ClientAccessDecision::Allowed
                } else {
                    ClientAccessDecision::Blocked
                },
            }
        })
        .collect();
    variants.sort_by(|a, b| {
        (&a.raw_client, &a.device, a.platform.as_str(), &a.user_agent).cmp(&(
            &b.raw_client,
            &b.device,
            b.platform.as_str(),
            &b.user_agent,
        ))
    });
    Ok(ClientDetailDto {
        summary: group.summary(&totals),
        users,
        variants,
    })
}
