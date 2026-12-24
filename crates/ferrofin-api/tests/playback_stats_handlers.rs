//! Handler tests for `/Ferrofin/Playback/*` (`handlers::playback_stats`).
//!
//! Verifies RequireAdmin enforcement (admin 200, plain user 403, anonymous 401),
//! RangeDays validation (400 on invalid values), and zero/empty responses.

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use ferrofin_api::create_router;
use ferrofin_api::test_support::{
    authed_state_with_plugins, fake_state, user_authed_state_with_plugins,
};
use ferrofin_model::playback_stats::{
    PlayItemDetailDto, PlayItemPageDto, PlayItemRowDto, PlayUserDetailDto, PlayUserPageDto,
    PlayUserRowDto, PlaybackOverviewDto,
};
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::playback_stats::{
    PlayProgress, PlayStart, PlayStatsQuery, PlayStop, PlaybackStats,
};
use ferrofin_traits::plugins::DisabledPluginManager;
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
    async fn users(&self, _: PlayStatsQuery) -> Result<PlayUserPageDto, ServiceError> {
        Ok(PlayUserPageDto::default())
    }
    async fn user_detail(
        &self,
        user_id: Uuid,
        _: i64,
    ) -> Result<PlayUserDetailDto, ServiceError> {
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
            },
            daily: Vec::new(),
            recent: Vec::new(),
        })
    }
    async fn items(&self, _: PlayStatsQuery) -> Result<PlayItemPageDto, ServiceError> {
        Ok(PlayItemPageDto::default())
    }
    async fn item_detail(
        &self,
        item_id: Uuid,
        _: i64,
    ) -> Result<PlayItemDetailDto, ServiceError> {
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

fn routes() -> [String; 6] {
    let uid = Uuid::from_u128(0x11);
    let iid = Uuid::from_u128(0x22);
    [
        "/Ferrofin/Playback/Overview".to_owned(),
        "/Ferrofin/Playback/Live".to_owned(),
        "/Ferrofin/Playback/Users".to_owned(),
        format!("/Ferrofin/Playback/Users/{uid}"),
        "/Ferrofin/Playback/Items".to_owned(),
        format!("/Ferrofin/Playback/Items/{iid}"),
    ]
}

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

    // Admin -> 200 on all 6 endpoints
    let admin_app = create_router(
        authed_state_with_plugins(Arc::new(DisabledPluginManager)).with_playback_stats(stats),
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
