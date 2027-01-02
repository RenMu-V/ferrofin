//! Handler tests for `/Ferrofin/WebAccess` (`handlers::web_access`).

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use ferrofin_api::create_router;
use ferrofin_api::test_support::{
    FixedAuth, authed_state_with_plugins, authenticated_user_info, fake_state,
    plugin_state_with_context, user_authed_state_with_plugins,
};
use ferrofin_model::client_access::ClientAccessSettings;
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::plugins::DisabledPluginManager;
use ferrofin_traits::web_access::WebAccessPolicy;
use tower::ServiceExt;

#[derive(Default)]
struct MemoryPolicy(Mutex<ClientAccessSettings>);

#[async_trait]
impl WebAccessPolicy for MemoryPolicy {
    fn allow_web_login(&self) -> bool {
        self.0.lock().unwrap().allow_web_login
    }

    async fn set_allow_web_login(&self, allow: bool) -> Result<bool, ServiceError> {
        self.0.lock().unwrap().allow_web_login = allow;
        Ok(allow)
    }

    fn client_settings(&self) -> ClientAccessSettings {
        self.0.lock().unwrap().clone()
    }

    async fn set_client_settings(
        &self,
        settings: ClientAccessSettings,
    ) -> Result<ClientAccessSettings, ServiceError> {
        *self.0.lock().unwrap() = settings.clone();
        Ok(settings)
    }
}

#[tokio::test]
async fn web_access_routes_require_admin_and_toggle_live() {
    let policy: Arc<dyn WebAccessPolicy> = Arc::new(MemoryPolicy::default());

    let anon = create_router(fake_state().with_web_access(Arc::clone(&policy)));
    let resp = anon
        .oneshot(
            Request::get("/Ferrofin/WebAccess")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let user = create_router(
        user_authed_state_with_plugins(Arc::new(DisabledPluginManager))
            .with_web_access(Arc::clone(&policy)),
    );
    let resp = user
        .oneshot(
            Request::get("/Ferrofin/WebAccess")
                .header("X-Emby-Token", "user-tok")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let admin = create_router(
        authed_state_with_plugins(Arc::new(DisabledPluginManager)).with_web_access(policy),
    );
    let get_initial = admin
        .clone()
        .oneshot(
            Request::get("/Ferrofin/WebAccess")
                .header("X-Emby-Token", "admin-tok")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_initial.status(), StatusCode::OK);
    let body = to_bytes(get_initial.into_body(), 1024).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["AllowWebLogin"], true);

    let post_off = admin
        .clone()
        .oneshot(
            Request::post("/Ferrofin/WebAccess")
                .header("X-Emby-Token", "admin-tok")
                .header("Content-Type", "application/json")
                .body(Body::from(r#"{"AllowWebLogin":false}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(post_off.status(), StatusCode::OK);
    let body = to_bytes(post_off.into_body(), 1024).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["AllowWebLogin"], false);

    let get_after = admin
        .oneshot(
            Request::get("/Ferrofin/WebAccess")
                .header("X-Emby-Token", "admin-tok")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_after.status(), StatusCode::OK);
    let body = to_bytes(get_after.into_body(), 1024).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["AllowWebLogin"], false);
}

#[tokio::test]
async fn client_rules_apply_to_existing_tokens_and_exempt_both_admin_credentials() {
    let policy: Arc<dyn WebAccessPolicy> = Arc::new(MemoryPolicy::default());
    let api_key = create_router(
        authed_state_with_plugins(Arc::new(DisabledPluginManager))
            .with_web_access(Arc::clone(&policy)),
    );
    let mut auth = authenticated_user_info();
    auth.client = Some("Yamby".to_owned());
    auth.registered_client = Some("Infuse".to_owned());
    auth.device = Some("iPhone".to_owned());
    let user = create_router(
        plugin_state_with_context(
            Arc::new(DisabledPluginManager),
            Arc::new(FixedAuth(auth.clone())),
        )
        .with_web_access(Arc::clone(&policy)),
    );
    let user_request = || Request::get("/Users/Me").body(Body::empty()).unwrap();
    assert_eq!(
        user.clone().oneshot(user_request()).await.unwrap().status(),
        StatusCode::OK
    );
    for path in [
        "/Ferrofin/ClientAccess",
        "/Ferrofin/Playback/Clients",
        "/Ferrofin/Playback/Clients/Detail?ClientApp=Infuse",
    ] {
        let response = user
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    let settings = r#"{
        "Mode":"blacklist","AllowWebLogin":true,"AllowUnknown":false,
        "Blacklist":[{"Kind":"app","Value":"Infuse"}],"Whitelist":[]
    }"#;
    let response = api_key
        .clone()
        .oneshot(
            Request::post("/Ferrofin/ClientAccess")
                .header("Content-Type", "application/json")
                .body(Body::from(settings))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        user.oneshot(user_request()).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    let mut admin_policy = auth.user_policy.as_deref().unwrap().clone();
    admin_policy.is_administrator = true;
    auth.user_policy = Some(Arc::new(admin_policy));
    let admin = create_router(
        plugin_state_with_context(Arc::new(DisabledPluginManager), Arc::new(FixedAuth(auth)))
            .with_web_access(Arc::clone(&policy)),
    );
    for router in [admin, api_key] {
        let response = router
            .oneshot(
                Request::get("/Ferrofin/ClientAccess")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    let public = create_router(fake_state().with_web_access(policy));
    let response = public
        .oneshot(
            Request::get("/Videos/00112233445566778899aabbccddeeff/stream")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn concurrent_stream_limit_blocks_second_device_until_first_stops() {
    let policy: Arc<dyn WebAccessPolicy> = Arc::new(MemoryPolicy::default());
    policy
        .set_client_settings(ClientAccessSettings {
            max_concurrent_streams: 1,
            ..Default::default()
        })
        .await
        .unwrap();

    let mut auth_a = authenticated_user_info();
    auth_a.device_id = Some("device-a".to_owned());
    let mut auth_b = auth_a.clone();
    auth_b.device_id = Some("device-b".to_owned());

    let shared_state = plugin_state_with_context(
        Arc::new(DisabledPluginManager),
        Arc::new(FixedAuth(auth_a.clone())),
    )
    .with_web_access(Arc::clone(&policy));
    let shared_limiter = Arc::clone(&shared_state.stream_limiter);

    let item_id = uuid::Uuid::parse_str("00112233-4455-6677-8899-aabbccddeeff").unwrap();
    // Device A starts playback (equivalent to active video stream).
    let lease_a = shared_limiter
        .acquire_stream(&auth_a, None, item_id, 1)
        .unwrap();
    assert!(lease_a.is_some());

    // Device B is strictly blocked while device A is playing.
    assert!(
        shared_limiter
            .acquire_stream(&auth_b, None, item_id, 1)
            .is_err()
    );
    // Device A stops playback -> slot freed immediately -> device B is admitted.
    drop(lease_a);
    shared_limiter.release_device(&auth_a, item_id);
    assert!(
        shared_limiter
            .acquire_stream(&auth_b, None, item_id, 1)
            .is_ok()
    );

    // Verify /Ferrofin/ClientAccess round-trips MaxConcurrentStreams.
    let admin = create_router(
        authed_state_with_plugins(Arc::new(DisabledPluginManager))
            .with_web_access(Arc::clone(&policy)),
    );
    let resp = admin
        .oneshot(
            Request::get("/Ferrofin/ClientAccess")
                .header("X-Emby-Token", "admin-tok")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), 4096).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["MaxConcurrentStreams"], 1);
}
