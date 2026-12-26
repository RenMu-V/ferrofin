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
//! `playing` rows (no report for `STALE_MINUTES` minutes) to `abandoned` with
//! `StoppedAt = LastReportAt`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use ferrofin_db::Database;
use ferrofin_model::client_access::ClientAccessSettings;
use ferrofin_model::playback_stats::{
    ClientDetailDto, ClientDistributionDto, PlayItemDetailDto, PlayItemPageDto, PlayUserDetailDto,
    PlayUserPageDto, PlaybackDayLogDto, PlaybackOverviewDto, PlaybackPruneResultDto,
    PlaybackReportDto, PlaybackStatsSettingsDto, RequestFrequencyDto,
    UpdatePlaybackStatsSettingsDto,
};
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::playback_stats::{
    DEFAULT_QUEUE_DEPTH, PlayProgress, PlayStart, PlayStatsQuery, PlayStop, PlaybackDayLogQuery,
    PlaybackReportQuery, PlaybackStats, RequestSample, RequestStatsQuery, TrafficSample,
};
use tokio::sync::mpsc;
use tracing::warn;
use uuid::Uuid;

use crate::playback_stats_repository::{self as repo, Event};
use crate::request_tracker::RequestTracker;

/// Maximum number of queued write events folded into a single transaction.
const BATCH: usize = 256;

/// Interval between background stale-session sweeps.
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// Concrete SQLite-backed playback statistics recorder and query service.
#[derive(Clone)]
pub struct FerrofinPlaybackStats {
    db: Database,
    tx: mpsc::Sender<Event>,
    tracker: Arc<RequestTracker>,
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
        Self {
            db,
            tx,
            tracker: Arc::new(RequestTracker::default()),
        }
    }

    fn enqueue(&self, event: Event) {
        if self.tx.try_send(event).is_err() {
            warn!("playback-stats queue full or closed; dropping one event");
        }
    }
}

/// Periodically marks stale `playing` rows as `abandoned` (runs once immediately
/// at startup, then every [`SWEEP_INTERVAL`]), and enforces configured history
/// retention once every 24 hours.
async fn sweep_loop(db: Database) {
    let mut ticker = tokio::time::interval(SWEEP_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ticks: u64 = 0;
    loop {
        ticker.tick().await;
        if let Err(err) = repo::sweep_stale_at(&db, Utc::now()).await {
            warn!(%err, "failed to sweep stale playback-stats sessions");
        }
        if ticks.is_multiple_of(24 * 60)
            && let Err(err) = repo::reports_repository::prune_history(&db, None).await
        {
            warn!(%err, "failed to enforce playback-stats retention");
        }
        ticks = ticks.wrapping_add(1);
    }
}

/// Drains queued events in batches of up to [`BATCH`] inside one writer
/// transaction per batch.
async fn drain(db: Database, mut rx: mpsc::Receiver<Event>) {
    let mut batch: Vec<Event> = Vec::with_capacity(BATCH);
    while rx.recv_many(&mut batch, BATCH).await > 0 {
        if let Err(err) = repo::apply_batch(&db, &batch).await {
            warn!(%err, count = batch.len(), "failed to persist playback stats batch");
        }
        batch.clear();
    }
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

    fn record_traffic(&self, ev: TrafficSample) {
        if ev.bytes_sent <= 0 || ev.user_id.is_nil() {
            return;
        }
        if let Some(category) = ev.category {
            self.tracker
                .add_bytes(ev.user_id, &ev.profile.app, category, ev.at, ev.bytes_sent);
        }
        self.enqueue(Event::Traffic(ev));
    }

    fn record_request(&self, ev: RequestSample) {
        let rpm = self.tracker.observe(&ev);
        self.enqueue(Event::Request(ev, rpm));
    }

    async fn requests(&self, q: RequestStatsQuery) -> Result<RequestFrequencyDto, ServiceError> {
        let raw_traces =
            self.tracker
                .snapshot(q.client_app.as_deref(), q.user_id, q.action_kind, 60);
        repo::requests_repository::query(&self.db, &q, raw_traces).await
    }

    async fn overview(&self, range_days: i64) -> Result<PlaybackOverviewDto, ServiceError> {
        repo::overview(&self.db, range_days).await
    }

    async fn clients(
        &self,
        range_days: i64,
        settings: &ClientAccessSettings,
    ) -> Result<ClientDistributionDto, ServiceError> {
        repo::clients_repository::distribution(&self.db, range_days, settings).await
    }

    async fn client_detail(
        &self,
        app: &str,
        range_days: i64,
        settings: &ClientAccessSettings,
    ) -> Result<ClientDetailDto, ServiceError> {
        repo::clients_repository::detail(&self.db, app, range_days, settings).await
    }

    async fn users(&self, q: PlayStatsQuery) -> Result<PlayUserPageDto, ServiceError> {
        repo::users(&self.db, q).await
    }

    async fn user_detail(
        &self,
        user_id: Uuid,
        range_days: i64,
    ) -> Result<PlayUserDetailDto, ServiceError> {
        repo::user_detail(&self.db, user_id, range_days).await
    }

    async fn items(&self, q: PlayStatsQuery) -> Result<PlayItemPageDto, ServiceError> {
        repo::items(&self.db, q).await
    }

    async fn item_detail(
        &self,
        item_id: Uuid,
        range_days: i64,
    ) -> Result<PlayItemDetailDto, ServiceError> {
        repo::item_detail(&self.db, item_id, range_days).await
    }

    async fn report(&self, q: PlaybackReportQuery) -> Result<PlaybackReportDto, ServiceError> {
        repo::reports_repository::report(&self.db, &q).await
    }

    async fn day_log(&self, q: PlaybackDayLogQuery) -> Result<PlaybackDayLogDto, ServiceError> {
        repo::reports_repository::day_log(&self.db, &q).await
    }

    async fn get_settings(&self) -> Result<PlaybackStatsSettingsDto, ServiceError> {
        repo::reports_repository::get_settings(&self.db).await
    }

    async fn update_settings(
        &self,
        req: UpdatePlaybackStatsSettingsDto,
    ) -> Result<PlaybackStatsSettingsDto, ServiceError> {
        repo::reports_repository::update_settings(&self.db, req).await
    }

    async fn prune_history(
        &self,
        older_than_days: Option<i64>,
    ) -> Result<PlaybackPruneResultDto, ServiceError> {
        repo::reports_repository::prune_history(&self.db, older_than_days).await
    }

    async fn export_tsv(&self, range_days: i64) -> Result<String, ServiceError> {
        repo::reports_repository::export_tsv(&self.db, range_days).await
    }
}
