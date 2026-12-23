//! Idle background `.strm` media-info prober.
//!
//! Library scans intentionally index `.strm` items with NFO and local artwork
//! first without running `ffprobe` over slow cloud/FUSE mounts. Once a scan
//! finishes and the server is idle (no active playback, no library scan
//! running), [`IdleStrmProbeTask`] gently probes unprobed `.strm` items one at
//! a time using a probe-only refresh (`ValidationOnly` + no image refresh +
//! `enable_remote_content_probe: true`) so streams, resolution and duration are
//! cached in SQLite ahead of playback without re-scraping metadata or tripping
//! cloud storage rate limits.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ferrofin_db::Database;
use ferrofin_model::tasks::{TaskTriggerInfo, TaskTriggerInfoType};
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::library::{LibraryManager, ScanTarget};
use ferrofin_traits::providers::{MetadataRefreshMode, MetadataRefreshOptions};
use ferrofin_traits::session::SessionManager;

use crate::db_error::db_err;

use super::{ScheduledTask, TaskProgress, interval_hours};

const DEFAULT_GRACE_SECS: u64 = 15;
const DEFAULT_DELAY_MS: u64 = 2_000;
const DEFAULT_MAX_BUSY_WAIT_SECS: u64 = 300;
const DEFAULT_BUSY_POLL_SECS: u64 = 10;
const FAILED_RETRY_COOLDOWN: Duration = Duration::from_secs(24 * 3600);

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(default)
}

/// Probes uncached `.strm` video/audio items in the background when the server
/// has no active playback and no running library scan.
pub struct IdleStrmProbeTask {
    db: Database,
    sessions: Arc<dyn SessionManager>,
    library: Arc<dyn LibraryManager>,
    grace: Duration,
    between_probes: Duration,
    max_busy_wait: Duration,
    busy_poll: Duration,
    failed_recently: Mutex<HashMap<String, Instant>>,
}

impl IdleStrmProbeTask {
    /// Stable task key for scheduling and API lookups.
    pub const KEY: &str = "IdleStrmProbeTask";

    /// Builds the idle `.strm` probe task with environment-tunable pacing.
    #[must_use]
    pub fn new(
        db: Database,
        sessions: Arc<dyn SessionManager>,
        library: Arc<dyn LibraryManager>,
    ) -> Self {
        Self {
            db,
            sessions,
            library,
            grace: Duration::from_secs(env_u64(
                "FERROFIN_IDLE_PROBE_GRACE_SECS",
                DEFAULT_GRACE_SECS,
            )),
            between_probes: Duration::from_millis(env_u64(
                "FERROFIN_IDLE_PROBE_DELAY_MS",
                DEFAULT_DELAY_MS,
            )),
            max_busy_wait: Duration::from_secs(DEFAULT_MAX_BUSY_WAIT_SECS),
            busy_poll: Duration::from_secs(DEFAULT_BUSY_POLL_SECS),
            failed_recently: Mutex::new(HashMap::new()),
        }
    }

    /// Overrides timings for deterministic tests.
    #[cfg(test)]
    #[must_use]
    pub fn with_timings(
        mut self,
        grace: Duration,
        between_probes: Duration,
        max_busy_wait: Duration,
        busy_poll: Duration,
    ) -> Self {
        self.grace = grace;
        self.between_probes = between_probes;
        self.max_busy_wait = max_busy_wait;
        self.busy_poll = busy_poll;
        self
    }

    async fn unprobed_strm_items(&self) -> Result<Vec<(String, String)>, ServiceError> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            r#"SELECT "Id", "Path"
               FROM "BaseItems"
               WHERE "IsFolder" = 0
                 AND COALESCE("IsVirtualItem", 0) = 0
                 AND "MediaType" IN ('Video', 'Audio')
                 AND "Path" IS NOT NULL
                 AND LOWER("Path") LIKE '%.strm'
                 AND NOT EXISTS (
                     SELECT 1 FROM "MediaStreamInfos" m WHERE m."ItemId" = "BaseItems"."Id"
                 )
               ORDER BY "DateCreated" DESC"#,
        )
        .fetch_all(self.db.pool())
        .await
        .map_err(db_err)?;

        let now = Instant::now();
        let mut failed = self
            .failed_recently
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        failed.retain(|_, failed_at| now.saturating_duration_since(*failed_at) < FAILED_RETRY_COOLDOWN);
        Ok(rows
            .into_iter()
            .filter(|(_, path)| !failed.contains_key(path))
            .collect())
    }

    async fn has_cached_streams(&self, item_id: &str) -> Result<bool, ServiceError> {
        let exists: i64 = sqlx::query_scalar(
            r#"SELECT EXISTS(SELECT 1 FROM "MediaStreamInfos" WHERE "ItemId" = ?1)"#,
        )
        .bind(item_id)
        .fetch_one(self.db.pool())
        .await
        .map_err(db_err)?;
        Ok(exists != 0)
    }

    async fn is_idle(&self) -> Result<bool, ServiceError> {
        if self.library.is_scan_running() {
            return Ok(false);
        }
        Ok(!self.sessions.has_active_playback().await?)
    }

    /// Waits until the server is idle, or returns `Ok(IdleWait::Yield)` when it
    /// stays busy past `max_busy_wait`, or `Ok(IdleWait::Cancelled)` on stop.
    async fn wait_until_idle(
        &self,
        progress: &TaskProgress,
        remaining: usize,
    ) -> Result<IdleWait, ServiceError> {
        if self.is_idle().await? {
            return Ok(IdleWait::Ready);
        }
        tracing::info!(
            remaining,
            "pausing idle .strm probe: playback or library scan is active"
        );
        let started = Instant::now();
        loop {
            if progress.stop_requested() {
                return Ok(IdleWait::Cancelled);
            }
            if started.elapsed() >= self.max_busy_wait {
                return Ok(IdleWait::Yield);
            }
            let step = self.busy_poll.min(
                self.max_busy_wait
                    .saturating_sub(started.elapsed())
                    .max(Duration::from_millis(1)),
            );
            if progress
                .cancel_token()
                .unless_cancelled(tokio::time::sleep(step))
                .await
                .is_none()
            {
                return Ok(IdleWait::Cancelled);
            }
            if self.is_idle().await? {
                tracing::info!(remaining, "resuming idle .strm probe: server is idle");
                return Ok(IdleWait::Ready);
            }
        }
    }

    fn record_failed(&self, path: String) {
        let mut failed = self
            .failed_recently
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        failed.insert(path, Instant::now());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IdleWait {
    Ready,
    Yield,
    Cancelled,
}

#[allow(clippy::unnecessary_literal_bound)]
#[async_trait]
impl ScheduledTask for IdleStrmProbeTask {
    fn key(&self) -> &str {
        Self::KEY
    }

    fn is_configurable(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "空闲探测 .strm 媒体信息"
    }

    fn description(&self) -> &str {
        "扫库完成且无播放、无扫库空闲时，使用 ffprobe 低速后台探测未缓存流信息的 .strm 影片并写入数据库，加速后续起播。"
    }

    fn category(&self) -> &str {
        "媒体库"
    }

    fn is_localized(&self) -> bool {
        false
    }

    fn default_triggers(&self) -> Vec<TaskTriggerInfo> {
        vec![
            TaskTriggerInfo {
                type_: TaskTriggerInfoType::StartupTrigger,
                ..TaskTriggerInfo::default()
            },
            interval_hours(1),
        ]
    }

    async fn execute(&self, progress: &TaskProgress) -> Result<(), ServiceError> {
        if progress.stop_requested() {
            progress.stopped();
            return Ok(());
        }

        let candidates = self.unprobed_strm_items().await?;
        if candidates.is_empty() {
            return Ok(());
        }

        let total = candidates.len();
        progress.report(0.0);

        // Give newly finished scans or startup boot a brief settle window so
        // posters/UI requests land before background ffprobe starts. Manual
        // Dashboard runs (`api`) begin immediately once idle.
        if progress.trigger() != "api"
            && !self.grace.is_zero()
            && progress
                .cancel_token()
                .unless_cancelled(tokio::time::sleep(self.grace))
                .await
                .is_none()
        {
            progress.stopped();
            return Ok(());
        }

        let probe_options = MetadataRefreshOptions {
            metadata_refresh_mode: MetadataRefreshMode::ValidationOnly,
            image_refresh_mode: MetadataRefreshMode::None,
            enable_remote_content_probe: true,
            ..MetadataRefreshOptions::default()
        };

        let mut probed = 0_usize;
        let mut skipped = 0_usize;
        let mut failed = 0_usize;

        for (index, (item_id, path)) in candidates.into_iter().enumerate() {
            if progress.stop_requested() {
                progress.stopped();
                return Ok(());
            }

            let remaining = total.saturating_sub(index);
            match self.wait_until_idle(progress, remaining).await? {
                IdleWait::Ready => {}
                IdleWait::Cancelled => {
                    progress.stopped();
                    return Ok(());
                }
                IdleWait::Yield => {
                    tracing::info!(
                        probed,
                        skipped,
                        failed,
                        remaining,
                        "yielding idle .strm probe: server stayed busy"
                    );
                    return Ok(());
                }
            }

            if self.has_cached_streams(&item_id).await? {
                skipped += 1;
            } else {
                let run = progress
                    .cancel_token()
                    .unless_cancelled(
                        self.library
                            .run_refresh_scan(ScanTarget::Items(vec![path.clone()]), &probe_options),
                    )
                    .await;
                match run {
                    None => {
                        progress.stopped();
                        return Ok(());
                    }
                    Some(Ok(_)) => {
                        if self.has_cached_streams(&item_id).await? {
                            probed += 1;
                        } else {
                            self.record_failed(path);
                            failed += 1;
                        }
                    }
                    Some(Err(err)) => {
                        tracing::warn!(%err, item_id, "idle .strm probe failed for item");
                        self.record_failed(path);
                        failed += 1;
                    }
                }
            }

            let tenths = u32::try_from((index + 1).saturating_mul(1000) / total).unwrap_or(1000);
            progress.report(f64::from(tenths.min(1000)) / 10.0);

            if index + 1 < total
                && !self.between_probes.is_zero()
                && progress
                    .cancel_token()
                    .unless_cancelled(tokio::time::sleep(self.between_probes))
                    .await
                    .is_none()
            {
                progress.stopped();
                return Ok(());
            }
        }

        tracing::info!(probed, skipped, failed, total, "idle .strm probe finished");
        progress.report(100.0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use ferrofin_db::entities::base_items::{BaseItemEntity, MediaStreamInfoEntity};
    use ferrofin_db::entities::security::DeviceEntity;
    use ferrofin_db::entities::users::UserEntity;
    use ferrofin_model::dto::{
        ClientCapabilities, GeneralCommand, MessageCommand, PlayRequest, PlaybackProgressInfo,
        PlaybackStartInfo, PlaybackStopInfo, PlaystateRequest, SessionInfoDto, SessionMessageType,
        TranscodingInfo,
    };
    use ferrofin_traits::persistence::{ItemPersistenceService, MediaStreamRepository};
    use ferrofin_traits::session::{AuthenticationRequest, AuthenticationResultData};
    use uuid::Uuid;

    use super::*;
    use crate::item_persistence_service::FerrofinItemPersistenceService;
    use crate::media_stream_repository::FerrofinMediaStreamRepository;

    struct FakePlaybackSessions(bool);

    #[allow(unused_variables)]
    #[async_trait]
    impl ferrofin_traits::session::SessionManager for FakePlaybackSessions {
        async fn has_active_playback(&self) -> Result<bool, ServiceError> {
            Ok(self.0)
        }
        async fn log_session_activity(
            &self,
            app_name: &str,
            app_version: &str,
            device_id: &str,
            device_name: &str,
            remote_endpoint: &str,
            user: Option<&UserEntity>,
        ) -> Result<SessionInfoDto, ServiceError> {
            unreachable!()
        }
        async fn on_playback_start(&self, info: &PlaybackStartInfo) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn on_playback_progress(
            &self,
            info: &PlaybackProgressInfo,
            is_automated: bool,
        ) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn on_playback_stopped(&self, info: &PlaybackStopInfo) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn report_session_ended(&self, session_id: &str) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn send_general_command(
            &self,
            controlling_session_id: &str,
            session_id: &str,
            command: &GeneralCommand,
        ) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn send_message_command(
            &self,
            controlling_session_id: &str,
            session_id: &str,
            command: &MessageCommand,
        ) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn send_play_command(
            &self,
            controlling_session_id: &str,
            session_id: &str,
            command: &PlayRequest,
        ) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn send_playstate_command(
            &self,
            controlling_session_id: &str,
            session_id: &str,
            command: &PlaystateRequest,
        ) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn send_message_to_admin_sessions(
            &self,
            message_type: SessionMessageType,
            data: &str,
        ) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn send_message_to_user_sessions(
            &self,
            user_ids: &[Uuid],
            message_type: SessionMessageType,
            data: &str,
        ) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn send_restart_required_notification(&self) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn add_additional_user(
            &self,
            session_id: &str,
            user_id: Uuid,
        ) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn remove_additional_user(
            &self,
            session_id: &str,
            user_id: Uuid,
        ) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn report_now_viewing_item(
            &self,
            session_id: &str,
            item_id: &str,
        ) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn authenticate_new_session(
            &self,
            request: &AuthenticationRequest,
        ) -> Result<AuthenticationResultData, ServiceError> {
            unreachable!()
        }
        async fn authenticate_direct(
            &self,
            request: &AuthenticationRequest,
        ) -> Result<AuthenticationResultData, ServiceError> {
            unreachable!()
        }
        async fn report_capabilities(
            &self,
            session_id: &str,
            capabilities: &ClientCapabilities,
        ) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn report_transcoding_info(
            &self,
            device_id: &str,
            info: &TranscodingInfo,
        ) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn clear_transcoding_info(&self, device_id: &str) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn get_sessions(
            &self,
            user_id: Uuid,
            device_id: Option<&str>,
            active_within_seconds: Option<i32>,
            controllable_user_to_check: Option<Uuid>,
            is_api_key: bool,
        ) -> Result<Vec<SessionInfoDto>, ServiceError> {
            unreachable!()
        }
        async fn get_session_by_authentication_token(
            &self,
            token: &str,
            device_id: &str,
            remote_endpoint: &str,
        ) -> Result<SessionInfoDto, ServiceError> {
            unreachable!()
        }
        async fn logout(&self, access_token: &str) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn logout_device(&self, device: &DeviceEntity) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn revoke_user_tokens(
            &self,
            user_id: Uuid,
            current_access_token: &str,
        ) -> Result<(), ServiceError> {
            unreachable!()
        }
        async fn close_live_stream_if_needed(
            &self,
            live_stream_id: &str,
            session_or_play_session_id: &str,
        ) -> Result<(), ServiceError> {
            unreachable!()
        }
    }

    async fn seed_movie(db: &Database, id: Uuid, path: &str, with_stream: bool) {
        let mut item = BaseItemEntity::new(id, "MediaBrowser.Controller.Entities.Movies.Movie");
        item.path = Some(path.to_owned());
        item.media_type = Some("Video".to_owned());
        item.is_folder = false;
        FerrofinItemPersistenceService::new(db.clone())
            .save_item(&item)
            .await
            .unwrap();
        if with_stream {
            FerrofinMediaStreamRepository::new(db.clone())
                .save_media_streams(
                    id,
                    &[MediaStreamInfoEntity {
                        stream_type: 1,
                        codec: Some("hevc".to_owned()),
                        ..Default::default()
                    }],
                )
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn lists_only_unprobed_strm_and_yields_when_playing_or_scanning() {
        let db = Database::connect_in_memory().await.unwrap();
        db.run_migrations().await.unwrap();
        let unprobed = Uuid::from_u128(0x101);
        let already = Uuid::from_u128(0x102);
        let regular = Uuid::from_u128(0x103);
        seed_movie(&db, unprobed, "/lib/a.strm", false).await;
        seed_movie(&db, already, "/lib/b.strm", true).await;
        seed_movie(&db, regular, "/lib/c.mp4", false).await;

        let playing_task = IdleStrmProbeTask::new(
            db.clone(),
            Arc::new(FakePlaybackSessions(true)),
            crate::test_support::library_manager_over(db.clone()),
        )
        .with_timings(
            Duration::ZERO,
            Duration::ZERO,
            Duration::from_millis(30),
            Duration::from_millis(10),
        );
        let candidates = playing_task.unprobed_strm_items().await.unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].1, "/lib/a.strm");

        let progress = TaskProgress::default();
        assert_eq!(
            playing_task.wait_until_idle(&progress, 1).await.unwrap(),
            IdleWait::Yield
        );

        let scanning_task = IdleStrmProbeTask::new(
            db.clone(),
            Arc::new(FakePlaybackSessions(false)),
            crate::test_support::library_manager_mid_scan(db.clone()).await,
        )
        .with_timings(
            Duration::ZERO,
            Duration::ZERO,
            Duration::from_millis(30),
            Duration::from_millis(10),
        );
        assert_eq!(
            scanning_task.wait_until_idle(&progress, 1).await.unwrap(),
            IdleWait::Yield
        );
    }
}
