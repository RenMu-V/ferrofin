//! Handler tests for `/Ferrofin/LibraryCover/*` (`handlers::cover_generator`).

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use ferrofin_api::create_router;
use ferrofin_api::test_support::{
    authed_state_with_plugins, fake_state, user_authed_state_with_plugins,
};
use ferrofin_model::cover_generator::{
    CoverCatalogDto, CoverFontDto, CoverGenerateRequestDto, CoverGenerateResultDto, CoverStyleDto,
};
use ferrofin_traits::cover_generator::CoverGenerator;
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::plugins::DisabledPluginManager;
use tower::ServiceExt;
use uuid::Uuid;

struct StubCoverGen;

#[async_trait]
impl CoverGenerator for StubCoverGen {
    fn catalog(&self) -> CoverCatalogDto {
        CoverCatalogDto {
            styles: vec![CoverStyleDto {
                index: 1,
                name: "序幕".to_owned(),
                description: "desc".to_owned(),
                motion: "motion".to_owned(),
                slots: 6,
                poster: true,
            }],
            fonts: vec![CoverFontDto {
                key: "auto".to_owned(),
                label: "跟随风格".to_owned(),
                cjk: true,
            }],
        }
    }

    async fn get_config(&self, _: Uuid) -> Result<CoverGenerateRequestDto, ServiceError> {
        Ok(CoverGenerateRequestDto::default())
    }

    async fn save_config(
        &self,
        _: Uuid,
        req: CoverGenerateRequestDto,
    ) -> Result<CoverGenerateRequestDto, ServiceError> {
        Ok(req)
    }

    async fn preview(
        &self,
        _: Uuid,
        req: CoverGenerateRequestDto,
    ) -> Result<CoverGenerateResultDto, ServiceError> {
        Ok(CoverGenerateResultDto {
            mime_type: "image/jpeg".to_owned(),
            data_base64: "AQID".to_owned(),
            size_bytes: 3,
            source_count: 6,
            style_index: req.style_index,
            style_name: "序幕".to_owned(),
            animated: false,
            applied: false,
            seed: 42,
            sampled_item_ids: Vec::new(),
            pool_count: 6,
        })
    }

    async fn generate_and_apply(
        &self,
        _: Uuid,
        req: CoverGenerateRequestDto,
    ) -> Result<CoverGenerateResultDto, ServiceError> {
        Ok(CoverGenerateResultDto {
            mime_type: "image/webp".to_owned(),
            data_base64: "AQID".to_owned(),
            size_bytes: 3,
            source_count: 6,
            style_index: req.style_index,
            style_name: "序幕".to_owned(),
            animated: req.animated,
            applied: true,
            seed: 42,
            sampled_item_ids: Vec::new(),
            pool_count: 6,
        })
    }
}

#[tokio::test]
async fn library_cover_routes_require_admin_and_serve_catalog_and_generate() {
    let generator: Arc<dyn CoverGenerator> = Arc::new(StubCoverGen);
    let lib = Uuid::from_u128(0xABCD);

    let anon = create_router(fake_state().with_cover_generator(Arc::clone(&generator)));
    for (method, path) in [
        ("GET", "/Ferrofin/LibraryCover/Styles".to_owned()),
        ("GET", format!("/Ferrofin/LibraryCover/{lib}/Config")),
        ("POST", format!("/Ferrofin/LibraryCover/{lib}/Config")),
        ("POST", format!("/Ferrofin/LibraryCover/{lib}/Preview")),
        ("POST", format!("/Ferrofin/LibraryCover/{lib}/Generate")),
    ] {
        let req = Request::builder()
            .method(method)
            .uri(&path)
            .header("Content-Type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let resp = anon.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{method} {path}");
    }

    let user = create_router(
        user_authed_state_with_plugins(Arc::new(DisabledPluginManager))
            .with_cover_generator(Arc::clone(&generator)),
    );
    let resp = user
        .oneshot(
            Request::get("/Ferrofin/LibraryCover/Styles")
                .header("X-Emby-Token", "user-tok")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let admin = create_router(
        authed_state_with_plugins(Arc::new(DisabledPluginManager)).with_cover_generator(generator),
    );
    let styles = admin
        .clone()
        .oneshot(
            Request::get("/Ferrofin/LibraryCover/Styles")
                .header("X-Emby-Token", "admin-tok")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(styles.status(), StatusCode::OK);
    let body = to_bytes(styles.into_body(), 16 * 1024).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["Styles"][0]["Name"], "序幕");

    let saved = admin
        .clone()
        .oneshot(
            Request::post(format!("/Ferrofin/LibraryCover/{lib}/Config"))
                .header("X-Emby-Token", "admin-tok")
                .header("Content-Type", "application/json")
                .body(Body::from(r#"{"StyleIndex":3,"AutoRotateDays":7}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::OK);
    let body = to_bytes(saved.into_body(), 16 * 1024).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["AutoRotateDays"], 7);

    let generated = admin
        .oneshot(
            Request::post(format!("/Ferrofin/LibraryCover/{lib}/Generate"))
                .header("X-Emby-Token", "admin-tok")
                .header("Content-Type", "application/json")
                .body(Body::from(r#"{"StyleIndex":1,"Animated":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(generated.status(), StatusCode::OK);
    let body = to_bytes(generated.into_body(), 16 * 1024).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["Applied"], true);
    assert_eq!(v["Animated"], true);
}
