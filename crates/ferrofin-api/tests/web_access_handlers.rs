//! Handler tests for `/Ferrofin/WebAccess` (`handlers::web_access`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use ferrofin_api::create_router;
use ferrofin_api::test_support::{
    authed_state_with_plugins, fake_state, user_authed_state_with_plugins,
};
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::plugins::DisabledPluginManager;
use ferrofin_traits::web_access::WebAccessPolicy;
use tower::ServiceExt;

struct MemoryPolicy(AtomicBool);

#[async_trait]
impl WebAccessPolicy for MemoryPolicy {
    fn allow_web_login(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    async fn set_allow_web_login(&self, allow: bool) -> Result<bool, ServiceError> {
        self.0.store(allow, Ordering::Relaxed);
        Ok(allow)
    }
}

#[tokio::test]
async fn web_access_routes_require_admin_and_toggle_live() {
    let policy: Arc<dyn WebAccessPolicy> = Arc::new(MemoryPolicy(AtomicBool::new(true)));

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
