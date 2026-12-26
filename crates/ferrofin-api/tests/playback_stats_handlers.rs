//! Handler tests for `/Ferrofin/Playback/*` (`handlers::playback_stats`).
//!
//! Verifies RequireAdmin enforcement (admin 200, plain user 403, anonymous 401),
//! RangeDays validation (400 on invalid values), zero/empty responses, and live
//! session overlay from `SessionManager`.

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use ferrofin_api::create_router;
use ferrofin_api::test_support::{
    authed_state_with_plugins, fake_state, user_authed_state_with_plugins,
};
use ferrofin_db::entities::security::DeviceEntity;
use ferrofin_db::entities::users::UserEntity;
use ferrofin_model::dto::{BaseItemDto, SessionInfoDto};
use ferrofin_model::playback_stats::{
    PlayItemDetailDto, PlayItemPageDto, PlayItemRowDto, PlayUserDetailDto, PlayUserPageDto,
    PlayUserRowDto, PlaybackOverviewDto, RequestFrequencyDto,
};
use ferrofin_model::session::{
    ClientCapabilities, GeneralCommand, MessageCommand, PlayMethod, PlayRequest,
    PlaybackProgressInfo, PlaybackStartInfo, PlaybackStopInfo, PlayerStateInfo, PlaystateRequest,
    SessionMessageType, TranscodingInfo,
};
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::playback_stats::{
    PlayProgress, PlayStart, PlayStatsQuery, PlayStop, PlaybackStats, RequestStatsQuery,
};
use ferrofin_traits::plugins::DisabledPluginManager;
use ferrofin_traits::session::{AuthenticationRequest, AuthenticationResultData, SessionManager};
use tower::ServiceExt;
use uuid::Uuid;

struct EmptyStats;

#[async_trait]
impl PlaybackStats for EmptyStats {
    async fn on_start(&self, _: PlayStart) -> Result<(), ServiceError> {
        Ok(())
    }
    async fn on_progress(&self, _: PlayProgress) -> Result<(), ServiceError> {
        Ok(())
    }
    async fn on_stop(&self, _: PlayStop) -> Result<(), ServiceError> {
        Ok(())
    }
    async fn overview(&self, _: i64) -> Result<PlaybackOverviewDto, ServiceError> {
        Ok(PlaybackOverviewDto::default())
    }
    async fn requests(&self, _: RequestStatsQuery) -> Result<RequestFrequencyDto, ServiceError> {
        Ok(RequestFrequencyDto::default())
    }
    async fn users(&self, _: PlayStatsQuery) -> Result<PlayUserPageDto, ServiceError> {
        Ok(PlayUserPageDto::default())
    }
    async fn user_detail(&self, user_id: Uuid, _: i64) -> Result<PlayUserDetailDto, ServiceError> {
        Ok(PlayUserDetailDto {
            summary: PlayUserRowDto {
                user_id,
                name: String::new(),
                plays: 0,
                distinct_items: 0,
                watched_ms: 0,
                avg_watched_ms: 0,
                completed_plays: 0,
                live_now: 0,
                last_played_at: None,
                bytes_sent: 0,
                media_bytes_sent: 0,
                request_count: 0,
                last_item_name: None,
                last_client: None,
            },
            daily: Vec::new(),
            recent: Vec::new(),
        })
    }
    async fn items(&self, _: PlayStatsQuery) -> Result<PlayItemPageDto, ServiceError> {
        Ok(PlayItemPageDto::default())
    }
    async fn item_detail(&self, item_id: Uuid, _: i64) -> Result<PlayItemDetailDto, ServiceError> {
        Ok(PlayItemDetailDto {
            summary: PlayItemRowDto {
                item_id,
                name: String::new(),
                series_name: None,
                runtime_ms: None,
                plays: 0,
                unique_users: 0,
                watched_ms: 0,
                avg_watched_ms: 0,
                completion_rate: 0.0,
                live_now: 0,
            },
            daily: Vec::new(),
            per_user: Vec::new(),
        })
    }
}

struct StubSessions(Vec<SessionInfoDto>);

#[async_trait]
impl SessionManager for StubSessions {
    async fn log_session_activity(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&UserEntity>,
    ) -> Result<SessionInfoDto, ServiceError> {
        unimplemented!("stub")
    }
    async fn on_playback_start(&self, _: &PlaybackStartInfo) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn on_playback_progress(
        &self,
        _: &PlaybackProgressInfo,
        _: bool,
    ) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn on_playback_stopped(&self, _: &PlaybackStopInfo) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn report_session_ended(&self, _: &str) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn close_if_needed(&self, _: &str) -> Result<(), ServiceError> {
        Ok(())
    }
    async fn send_general_command(
        &self,
        _: &str,
        _: &str,
        _: &GeneralCommand,
    ) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn send_message_command(
        &self,
        _: &str,
        _: &str,
        _: &MessageCommand,
    ) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn send_play_command(
        &self,
        _: &str,
        _: &str,
        _: &PlayRequest,
    ) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn send_playstate_command(
        &self,
        _: &str,
        _: &str,
        _: &PlaystateRequest,
    ) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn send_message_to_admin_sessions(
        &self,
        _: SessionMessageType,
        _: &str,
    ) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn send_message_to_user_sessions(
        &self,
        _: &[Uuid],
        _: SessionMessageType,
        _: &str,
    ) -> Result<(), ServiceError> {
        Ok(())
    }
    async fn send_restart_required_notification(&self) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn add_additional_user(&self, _: &str, _: Uuid) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn remove_additional_user(&self, _: &str, _: Uuid) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn report_now_viewing_item(&self, _: &str, _: &str) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn authenticate_new_session(
        &self,
        _: &AuthenticationRequest,
    ) -> Result<AuthenticationResultData, ServiceError> {
        unimplemented!("stub")
    }
    async fn authenticate_direct(
        &self,
        _: &AuthenticationRequest,
    ) -> Result<AuthenticationResultData, ServiceError> {
        unimplemented!("stub")
    }
    async fn report_capabilities(
        &self,
        _: &str,
        _: &ClientCapabilities,
    ) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn report_transcoding_info(
        &self,
        _: &str,
        _: &TranscodingInfo,
    ) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn clear_transcoding_info(&self, _: &str) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn get_sessions(
        &self,
        _: Uuid,
        _: Option<&str>,
        _: Option<i32>,
        _: Option<Uuid>,
        _: bool,
    ) -> Result<Vec<SessionInfoDto>, ServiceError> {
        Ok(self.0.clone())
    }
    async fn get_session_by_authentication_token(
        &self,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<SessionInfoDto, ServiceError> {
        unimplemented!("stub")
    }
    async fn logout(&self, _: &str) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn logout_device(&self, _: &DeviceEntity) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn revoke_user_tokens(&self, _: Uuid, _: &str) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
    async fn close_live_stream_if_needed(&self, _: &str, _: &str) -> Result<(), ServiceError> {
        unimplemented!("stub")
    }
}

fn routes() -> [String; 7] {
    let uid = Uuid::from_u128(0x11);
    let iid = Uuid::from_u128(0x22);
    [
        "/Ferrofin/Playback/Overview".to_owned(),
        "/Ferrofin/Playback/Live".to_owned(),
        "/Ferrofin/Playback/Users".to_owned(),
        format!("/Ferrofin/Playback/Users/{uid}"),
        "/Ferrofin/Playback/Items".to_owned(),
        format!("/Ferrofin/Playback/Items/{iid}"),
        "/Ferrofin/Playback/Requests".to_owned(),
    ]
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn playback_stats_routes_require_admin_and_validate_range_days() {
    let stats: Arc<dyn PlaybackStats> = Arc::new(EmptyStats);

    // Anonymous -> 401 on all 6 endpoints
    let anon_app = create_router(fake_state().with_playback_stats(Arc::clone(&stats)));
    for path in routes() {
        let resp = anon_app
            .clone()
            .oneshot(Request::get(&path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{path}");
    }

    // Non-admin user -> 403 on all 6 endpoints
    let user_app = create_router(
        user_authed_state_with_plugins(Arc::new(DisabledPluginManager))
            .with_playback_stats(Arc::clone(&stats)),
    );
    for path in routes() {
        let resp = user_app
            .clone()
            .oneshot(
                Request::get(&path)
                    .header("X-Emby-Token", "user-tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{path}");
    }

    // Admin with 1 live session -> 200 on all 6 endpoints + live counts overlaid
    let live_session = SessionInfoDto {
        user_id: Uuid::from_u128(0x11),
        user_name: Some("alice".to_owned()),
        client: Some("Yamby".to_owned()),
        device_id: Some("dev-1".to_owned()),
        now_playing_item: Some(BaseItemDto {
            id: Uuid::from_u128(0x22),
            name: Some("Test Movie".to_owned()),
            run_time_ticks: Some(600_000_000),
            ..BaseItemDto::default()
        }),
        play_state: Some(PlayerStateInfo {
            position_ticks: Some(120_000_000),
            is_paused: false,
            play_method: Some(PlayMethod::DirectPlay),
            ..PlayerStateInfo::default()
        }),
        ..SessionInfoDto::default()
    };
    let admin_app = create_router(
        authed_state_with_plugins(Arc::new(DisabledPluginManager))
            .with_sessions(Arc::new(StubSessions(vec![live_session])))
            .with_playback_stats(stats),
    );
    for path in routes() {
        let resp = admin_app
            .clone()
            .oneshot(
                Request::get(&path)
                    .header("X-Emby-Token", "admin-tok")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{path}");
    }

    let ov_resp = admin_app
        .clone()
        .oneshot(
            Request::get("/Ferrofin/Playback/Overview")
                .header("X-Emby-Token", "admin-tok")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let ov_body = to_bytes(ov_resp.into_body(), 64 * 1024).await.unwrap();
    let ov_json: serde_json::Value = serde_json::from_slice(&ov_body).unwrap();
    assert_eq!(ov_json["LiveSessions"], 1);
    assert_eq!(ov_json["LiveUsers"], 1);

    // Invalid RangeDays -> 400
    let bad = admin_app
        .oneshot(
            Request::get("/Ferrofin/Playback/Overview?RangeDays=15")
                .header("X-Emby-Token", "admin-tok")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
}
