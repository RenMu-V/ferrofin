//! Package install, restart, typed guest calls, Jellyfin's API, and the NFO
//! saver exercised against the two Rust components built from the host WIT.

mod common;

use axum::{
    Router,
    body::Body,
    http::Request,
    routing::{get, post},
};
use ferrofin_core::plugin_manager::FerrofinPluginManager;
use ferrofin_model::{entities::ImageType, updates::RepositoryInfo};
use ferrofin_traits::{
    error::ServiceError,
    plugins::{PluginArtifactValidator, PluginManager},
    providers::{
        DynamicMetadataLookup, DynamicMetadataLookupContext, DynamicMetadataProvider,
        DynamicMetadataSearchRequest, ProviderManager, RemoteSearchRequest,
    },
};
use ferrofin_wasm::{
    METADATA_ABI, PLUGIN_ABI, WasmArtifactValidator, WasmPluginHost, WasmSettings,
};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
use tower::ServiceExt;
use uuid::Uuid;

const V05: &str = "3f9a2f60-88f1-4f52-b3f4-6f3a1c2d9e01";
const V06: &str = "ce552204-841d-4488-904e-15fb96910006";
const GET_ONLY_V06: &str = "77d67f5b-70d4-4f2e-9f89-0d67481b06f1";

struct Lifecycle;

#[async_trait::async_trait]
impl ferrofin_core::system_manager::LifecycleController for Lifecycle {
    async fn stop(&self, _restart: bool) -> Result<(), ServiceError> {
        Ok(())
    }
    fn has_pending_restart(&self) -> bool {
        false
    }
    fn mark_restart_required(&self) {}
    fn is_shutting_down(&self) -> bool {
        false
    }
}

fn build(origin: &str, required: &str) -> Vec<u8> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/wasm-hello");
    let output = std::process::Command::new("cargo")
        .current_dir(&root)
        .args([
            "build",
            "--release",
            "--locked",
            "--target",
            "wasm32-wasip2",
            "--lib",
            "--example",
            "metadata_v2",
        ])
        .env_remove("CARGO")
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("TMPDIR")
        .env_remove("CARGO_TARGET_DIR")
        .env("FERROFIN_TEST_ORIGIN", origin)
        .env("FERROFIN_TEST_REQUIRED", required)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::read(root.join("target/wasm32-wasip2/release/examples/metadata_v2.wasm")).unwrap()
}

async fn load(path: &Path, settings: &WasmSettings) -> WasmPluginHost {
    let dir = path.to_owned();
    let settings = settings.clone();
    tokio::task::spawn_blocking(move || WasmPluginHost::load(&dir, &settings))
        .await
        .unwrap()
        .unwrap()
}

fn poster() -> Vec<u8> {
    let image = image::RgbImage::from_fn(80, 40, |x, _| {
        if (20..60).contains(&x) {
            image::Rgb([0, 0, 0])
        } else {
            image::Rgb([255, 0, 0])
        }
    });
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

fn arm(host: &WasmPluginHost, plugins: Arc<dyn PluginManager>) {
    host.set_runtime_collaborators(ferrofin_wasm::capabilities::Collaborators {
        lyrics: Arc::new(common::StubLyrics::default()),
        subtitles: Arc::new(common::StubSubtitles::default()),
        collections: Arc::new(common::StubCollections::default()),
        media_streams: Arc::new(common::StubStreams),
        extractor: Arc::new(common::StubExtractor::default()),
        analysis: Arc::new(tokio::sync::Semaphore::new(1)),
        users: Arc::new(common::StubUsers),
        user_data: Arc::new(common::StubUserData),
        tv: Arc::new(common::StubTv),
        handle: tokio::runtime::Handle::current(),
        library: Arc::new(common::OneMovieLibrary {
            seen: std::sync::Mutex::new(None),
        }),
        media_segments: Arc::new(common::RecordingSegments::default()),
        plugins,
    });
}

fn build_get_only(origin: &str) -> Vec<u8> {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v06_get_only");
    let temp = tempfile::tempdir().unwrap();
    std::fs::copy(fixture.join("Cargo.toml"), temp.path().join("Cargo.toml")).unwrap();
    std::fs::create_dir_all(temp.path().join("src")).unwrap();
    std::fs::create_dir_all(temp.path().join("wit")).unwrap();
    std::fs::copy(fixture.join("src/lib.rs"), temp.path().join("src/lib.rs")).unwrap();
    std::fs::copy(
        fixture.join("wit/ferrofin-plugin-v0.6.wit"),
        temp.path().join("wit/ferrofin-plugin-v0.6.wit"),
    )
    .unwrap();
    let output = std::process::Command::new("cargo")
        .current_dir(temp.path())
        .args(["build", "--release", "--target", "wasm32-wasip2", "--lib"])
        .env_remove("CARGO")
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("TMPDIR")
        .env_remove("CARGO_TARGET_DIR")
        .env("FERROFIN_TEST_ORIGIN", origin)
        .env_remove("FERROFIN_TEST_REQUIRED")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::read(
        temp.path()
            .join("target/wasm32-wasip2/release/ferrofin_wasm_v06_get_only.wasm"),
    )
    .unwrap()
}

fn build_config_pages() -> Vec<u8> {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v06_config_pages");
    let temp = tempfile::tempdir().unwrap();
    std::fs::copy(fixture.join("Cargo.toml"), temp.path().join("Cargo.toml")).unwrap();
    std::fs::create_dir_all(temp.path().join("src")).unwrap();
    std::fs::create_dir_all(temp.path().join("wit")).unwrap();
    std::fs::copy(fixture.join("src/lib.rs"), temp.path().join("src/lib.rs")).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("wit/ferrofin-plugin-v0.6.wit"),
        temp.path().join("wit/ferrofin-plugin-v0.6.wit"),
    )
    .unwrap();
    let output = std::process::Command::new("cargo")
        .current_dir(temp.path())
        .args(["build", "--release", "--target", "wasm32-wasip2", "--lib"])
        .env_remove("CARGO")
        .env_remove("RUSTUP_TOOLCHAIN")
        .env_remove("TMPDIR")
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::read(
        temp.path()
            .join("target/wasm32-wasip2/release/ferrofin_wasm_v06_config_pages.wasm"),
    )
    .unwrap()
}

#[tokio::test]
async fn old_get_only_v06_component_loads_after_post_json_is_added() {
    if std::env::var("FERROFIN_WASM_GUEST_TESTS").as_deref() != Ok("1") {
        return;
    }
    assert!(ferrofin_wasm::METADATA_FEATURES.contains(&"http.post-json.v1"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let bytes = build_get_only(&origin);
    let settings = WasmSettings {
        private_http_allow: vec![GET_ONLY_V06.into()],
        ..Default::default()
    };
    let validator = WasmArtifactValidator::new(&settings);
    let validated = validator
        .validate(&bytes)
        .await
        .expect("old get-only artifact validates");
    assert_eq!(validated.abi, METADATA_ABI);
    assert!(
        include_str!("fixtures/v06_get_only/wit/ferrofin-plugin-v0.6.wit")
            .contains("get: func(url: string, credential-id: option<string>)")
    );
    assert!(
        !include_str!("fixtures/v06_get_only/wit/ferrofin-plugin-v0.6.wit").contains("post-json:")
    );
    assert_eq!(
        include_str!("../wit/compat/ferrofin-plugin-v0.6-get-only.wit"),
        include_str!("fixtures/v06_get_only/wit/ferrofin-plugin-v0.6.wit"),
        "the frozen host binding must retain the old fixture's exact four-field watermark world"
    );
    assert!(validator.supports_manifest(Some(METADATA_ABI), &["http.post-json.v1".to_owned()]));

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("get-only.wasm"), bytes).unwrap();
    let host = load(dir.path(), &settings).await;
    assert_eq!(host.plugins().len(), 1);
    assert_eq!(host.plugins()[0].actual_abi, METADATA_ABI);
    assert!(
        !host.plugins()[0]
            .abi_features
            .contains(&"config.pages.v1".to_owned())
    );
    assert_eq!(
        host.plugins()[0].provider_info.as_ref().unwrap().name,
        "GetOnlyDb"
    );
    let registered = host.registered_plugins();
    assert_eq!(registered[0].config_pages.len(), 1);
    assert_eq!(
        registered[0].config_pages[0].name,
        "wasm-settings-77d67f5b-70d4-4f2e-9f89-0d67481b06f1"
    );

    let manager = Arc::new(FerrofinPluginManager::new(
        host.registered_plugins(),
        dir.path().join("manager"),
    ));
    arm(&host, manager);
    let providers = host.metadata_providers();
    let provider = providers
        .iter()
        .find(|provider| provider.name() == "GetOnlyDb")
        .expect("old metadata provider remains registered");
    let lookup = DynamicMetadataLookup {
        kind: "Movie".into(),
        name: "Example".into(),
        ..Default::default()
    };
    let candidates = provider
        .artwork_candidates(&lookup, &[ImageType::Primary])
        .await
        .expect("old four-field artwork result maps to the current provider type");
    assert_eq!(candidates.len(), 2);
    let candidate = &candidates[1];
    assert_eq!(candidate.kind, "Primary");
    assert_eq!(candidate.url, format!("{origin}/poster"));
    let thumbnail = format!("{origin}/thumb");
    assert_eq!(candidate.thumbnail_url.as_deref(), Some(thumbnail.as_str()));
    assert_eq!(candidate.width, Some(80));
    assert_eq!(candidate.height, Some(40));
    assert_eq!(candidate.language.as_deref(), Some("en"));
    assert!(
        candidate
            .community_rating
            .is_some_and(|rating| (rating - 8.5).abs() <= f64::EPSILON)
    );
    assert_eq!(candidate.vote_count, Some(10));
    assert!(candidate.download.is_some());
}

#[tokio::test]
async fn ui_metadata_component_registers_its_config_page() {
    if std::env::var("FERROFIN_WASM_GUEST_TESTS").as_deref() != Ok("1") {
        return;
    }
    let bytes = build_config_pages();
    let settings = WasmSettings::default();
    let validator = WasmArtifactValidator::new(&settings);
    let validated = validator
        .validate(&bytes)
        .await
        .expect("UI metadata artifact validates");
    assert_eq!(validated.abi, METADATA_ABI);
    assert!(validated.features.contains(&"config.pages.v1".to_owned()));

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ui.wasm"), bytes).unwrap();
    let host = load(dir.path(), &settings).await;
    let registered = host.registered_plugins();
    assert_eq!(registered.len(), 1);
    assert!(
        registered[0]
            .abi_features
            .contains(&"config.pages.v1".to_owned())
    );
    assert_eq!(registered[0].config_pages.len(), 1);
    assert_eq!(registered[0].config_pages[0].name, "settings.html");
    assert!(registered[0].config_pages[0].enable_in_main_menu);
    assert_eq!(
        registered[0].config_pages[0].bytes,
        b"<div data-role=\"page\">Fixture settings</div>"
    );
}

const JAVAUTO_ID: &str = "01cc53ec-c415-4108-bbd4-a684a9801a32";

struct JavautoHttpFixture {
    requests: std::sync::Mutex<Vec<String>>,
    poster: Vec<u8>,
}

impl ferrofin_wasm::capabilities::GuestHttpFixture for JavautoHttpFixture {
    fn respond(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<ferrofin_wasm::capabilities::GuestHttpFixtureResponse, String> {
        let parsed = reqwest::Url::parse(url).map_err(|_| "invalid fixture URL")?;
        let authorization = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .map(|(_, value)| value.as_str());
        let expected_auth = if parsed.host_str() == Some("metatube") {
            Some("Bearer metatube-test-token")
        } else if parsed.host_str() == Some("api.openai.com") {
            Some("Bearer openai-test-token")
        } else {
            None
        };
        if expected_auth.is_some_and(|expected| authorization != Some(expected)) {
            return Err("host did not bind the expected private credential".into());
        }
        let path = parsed.path().to_owned();
        self.requests
            .lock()
            .map_err(|_| "request log lock poisoned")?
            .push(format!("{method} {url}"));
        let (status, response_body) = match (method, path.as_str()) {
            ("GET", "/v1/movies/search") => (
                200,
                serde_json::json!({"data":[{
                    "number":"ABP-123", "provider":"javbus", "id":"fixture-42"
                }]})
                .to_string()
                .into_bytes(),
            ),
            ("GET", "/v1/movies/javbus/fixture-42") => (
                200,
                serde_json::json!({"data":{
                    "number":"ABP-123",
                    "title":"Japanese title",
                    "original_title":"Original Japanese title",
                    "overview":"A sufficiently long Japanese synopsis for the translation fixture.",
                    "release_date":"2024-03-04",
                    "studio":"Japanese studio",
                    "series":"Japanese series",
                    "genres":["Drama"],
                    "actors":["Actor One"],
                    "poster":"https://pics.dmm.co.jp/v1/images/primary/javbus/fixture-42",
                    "thumb":"https://pics.dmm.co.jp/v1/images/thumb/javbus/fixture-42"
                }})
                .to_string()
                .into_bytes(),
            ),
            ("GET", path) if path.starts_with("/v1/images/") => {
                if parsed.host_str() != Some("pics.dmm.co.jp") {
                    return Err("image response must come from the declared public CDN".into());
                }
                if authorization.is_some() {
                    return Err("automatic image download must not carry Authorization".into());
                }
                (200, self.poster.clone())
            }
            ("POST", "/v1/chat/completions") => {
                let request: Value = serde_json::from_slice(body.unwrap_or_default())
                    .map_err(|_| "invalid host JSON POST body")?;
                if request["model"] != "gpt-4o-mini" {
                    return Err("guest did not use the configured OpenAI model".into());
                }
                let translated = serde_json::json!({
                    "overview":"简体中文简介",
                    "studio":"简体片商",
                    "series":"简体系列",
                    "genres":["剧情"]
                })
                .to_string();
                (
                    200,
                    serde_json::json!({"choices":[{"message":{"content":translated}}]})
                        .to_string()
                        .into_bytes(),
                )
            }
            _ => (404, Vec::new()),
        };
        Ok(ferrofin_wasm::capabilities::GuestHttpFixtureResponse {
            status,
            headers: vec![("content-type".into(), "application/json".into())],
            body: response_body,
        })
    }
}

fn javauto_fixture_poster() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(1200, 800, image::Rgba([12, 20, 32, 255]));
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

/// Artifact-driven smoke coverage for the real Javauto guest. This fixture
/// exercises host-owned GET/POST credentials, image downloads, the guest's
/// processing plan, and Chinese watermark pixels. It writes only beneath its
/// temporary root. Database/ImageSaver persistence remains a separate full
/// scanner integration.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "Exercise the real guest's HTTP policy, image plan and host watermark together"
)]
async fn real_javautoorganizer_component_uses_host_http_policy_and_processing() {
    let Ok(artifact) = std::env::var("FERROFIN_JAVAUTO_WASM_PLUGIN") else {
        eprintln!("skipping Javauto guest test: FERROFIN_JAVAUTO_WASM_PLUGIN is unset");
        return;
    };
    let artifact = Path::new(&artifact);
    assert!(
        artifact.is_file(),
        "Javauto artifact does not exist: {}",
        artifact.display()
    );

    let root = tempfile::tempdir().unwrap();
    let plugins_dir = root.path().join("plugins");
    let private_dir = root.path().join("plugin-state");
    let plugin_private_dir = private_dir.join(JAVAUTO_ID);
    std::fs::create_dir_all(&plugins_dir).unwrap();
    std::fs::create_dir_all(&plugin_private_dir).unwrap();
    std::fs::copy(artifact, plugins_dir.join("javauto.wasm")).unwrap();
    let private_data = serde_json::json!({
        "httpOrigins":[
            {"origin":"https://metatube", "credentialIds":["metatube"]},
            {"origin":"https://api.openai.com", "credentialIds":["openai"]}
        ],
        "httpCredentials":{
            "metatube":{"origin":"https://metatube", "token":"metatube-test-token"},
            "openai":{"origin":"https://api.openai.com", "token":"openai-test-token"}
        }
    });
    std::fs::write(
        plugin_private_dir.join("private.json"),
        serde_json::to_vec(&private_data).unwrap(),
    )
    .unwrap();
    let fixture = Arc::new(JavautoHttpFixture {
        requests: std::sync::Mutex::new(Vec::new()),
        poster: javauto_fixture_poster(),
    });
    let settings = WasmSettings::default().with_private_data_dir(private_dir.clone());
    let load_dir = plugins_dir.clone();
    let load_settings = settings.clone();
    let load_fixture: Arc<dyn ferrofin_wasm::capabilities::GuestHttpFixture> = fixture.clone();
    let host = tokio::task::spawn_blocking(move || {
        WasmPluginHost::load_with_http_fixture(&load_dir, &load_settings, load_fixture)
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        host.plugins().len(),
        1,
        "the real component must pass 0.6 feature and default-config schema validation"
    );
    assert_eq!(host.plugins()[0].descriptor.id.to_string(), JAVAUTO_ID);

    let manager = Arc::new(FerrofinPluginManager::new(
        host.registered_plugins(),
        private_dir.clone(),
    ));
    let mut config = serde_json::json!({
        "Enabled":true,
        "TranslateEnabled":true,
        "OpenAICredentialId":"openai",
        "OpenAIBaseUrl":"",
        "OpenAIModel":"gpt-4o-mini",
        "GoogleTranslateFallback":false,
        "MetaTubeEnabled":true,
        "MetaTubeBaseUrl":"https://metatube",
        "MetaTubeCredentialId":"metatube",
        "MetaTubeProviderFilter":"",
        "WatermarkEnabled":true,
        "WatermarkText":"中文字幕",
        "WatermarkPosition":"top-left",
        "WatermarkOpacity":1.0,
        "WatermarkMarginPixels":12,
        "SourceConfigs":{
            "javdb":{"Enabled":false},
            "r18dev":{"Enabled":false},
            "javbus":{"Enabled":false}
        }
    });
    manager
        .set_plugin_configuration(
            JAVAUTO_ID.parse().unwrap(),
            serde_json::to_vec(&config).unwrap(),
        )
        .await
        .expect("test config accepted");
    arm(&host, manager.clone());
    let providers = host.metadata_providers();
    let provider = providers
        .iter()
        .find(|provider| provider.name() == "JavautoOrganizer")
        .expect("Javauto provider registered");
    let lookup = DynamicMetadataLookup {
        item_id: Uuid::new_v4(),
        kind: "Movie".into(),
        name: "ABP-123".into(),
        ..Default::default()
    };
    let metadata = provider
        .lookup_v2(&DynamicMetadataLookupContext {
            lookup: lookup.clone(),
            ..Default::default()
        })
        .await
        .expect("lookup call")
        .expect("catalog metadata");
    assert_eq!(metadata.title.as_deref(), Some("Japanese title"));
    assert_eq!(metadata.base.overview.as_deref(), Some("简体中文简介"));
    assert_eq!(metadata.result_language.as_deref(), Some("zh-CN"));
    assert!(
        metadata
            .base
            .provider_ids
            .iter()
            .any(|(name, id)| { name == "JavautoOrganizer" && id == "ABP-123" })
    );

    let wanted = [ImageType::Primary, ImageType::Thumb];
    let candidates = provider
        .artwork_candidates(&lookup, &wanted)
        .await
        .expect("candidate listing");
    assert_eq!(candidates.len(), 2);
    let images = provider
        .images(&lookup, &wanted)
        .await
        .expect("host image downloads");
    assert_eq!(images.len(), 2);
    for (kind, bytes) in &images {
        let pixels = image::load_from_memory(bytes)
            .expect("processed image")
            .into_rgba8();
        let expected_dimensions = match kind {
            ImageType::Primary => (540, 800),
            ImageType::Thumb => (1200, 800),
            _ => panic!("unexpected artwork kind {kind:?}"),
        };
        assert_eq!(pixels.dimensions(), expected_dimensions);
        assert!(
            pixels.enumerate_pixels().any(|(x, y, pixel)| {
                x < 400 && y < 120 && pixel[0] > 220 && pixel[1] > 220 && pixel[2] > 220
            }),
            "the host must apply the Chinese watermark processing plan"
        );
    }
    {
        let requests = fixture.requests.lock().unwrap();
        assert!(
            requests
                .iter()
                .any(|request| request.contains("/v1/movies/search"))
        );
        assert!(
            requests
                .iter()
                .any(|request| request.contains("/v1/chat/completions"))
        );
        assert!(
            requests
                .iter()
                .any(|request| request.contains("/v1/images/primary/"))
        );
        assert!(
            requests
                .iter()
                .any(|request| request.contains("/v1/images/thumb/"))
        );
        let image_requests = requests
            .iter()
            .filter(|request| request.contains("/v1/images/"))
            .collect::<Vec<_>>();
        assert_eq!(image_requests.len(), 2, "one download per selected image");
        assert!(
            image_requests
                .iter()
                .all(|request| { request.starts_with("GET https://pics.dmm.co.jp/v1/images/") }),
            "automatic image downloads must use the declared public CDN: {image_requests:?}"
        );
    }
    assert!(plugin_private_dir.starts_with(root.path()));

    config["WatermarkMode"] = serde_json::json!("automatic");
    manager
        .set_plugin_configuration(
            JAVAUTO_ID.parse().unwrap(),
            serde_json::to_vec(&config).unwrap(),
        )
        .await
        .expect("automatic watermark config accepted");
    let provider = host.metadata_providers().pop().expect("Javauto provider");
    let mut lookup = DynamicMetadataLookup {
        path: Some("/movies/ABP-123-8K.strm".to_owned()),
        ..lookup
    };
    let mut posters = Vec::new();
    for dimensions in [
        None,
        Some((1920, 1080)),
        Some((2560, 1440)),
        Some((3840, 1600)),
        Some((4320, 7680)),
    ] {
        lookup.video_dimensions = dimensions;
        let mut images = provider
            .images(&lookup, &[ImageType::Primary])
            .await
            .expect("resolution-aware artwork call");
        posters.push(images.pop().expect("resolution-aware poster").1);
    }
    assert_eq!(posters[0], posters[1], "1080p adds no resolution badge");
    assert_ne!(posters[1], posters[2], "2K adds a badge");
    assert_eq!(posters[2], posters[3], "2K and 4K use the same badge");
    assert_ne!(posters[3], posters[4], "8K uses a different badge");
}

async fn assert_api(manager: Arc<FerrofinPluginManager>) {
    let router = ferrofin_api::create_router(
        ferrofin_api::test_support::authed_state_with_plugins(manager),
    );
    let response = router
        .oneshot(
            Request::builder()
                .uri("/Plugins")
                .header("Authorization", "Token abc")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let response: Vec<Value> = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    for (name, abi, feature) in [
        ("Metadata v2", METADATA_ABI, "metadata.lookup.v2"),
        ("Hello Ferrofin", PLUGIN_ABI, "metadata.lookup.v1"),
    ] {
        let entry = response.iter().find(|p| p["Name"] == name).unwrap();
        assert_eq!(entry["ActualAbi"], abi);
        assert!(
            entry["AbiFeatures"]
                .as_array()
                .unwrap()
                .contains(&json!(feature))
        );
    }
}

async fn assert_config(manager: &FerrofinPluginManager, root: &Path) {
    let id = V06.parse().unwrap();
    let dir = root.join(V06);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("config.json");
    let marker = dir.join("config-schema-version");
    let original = br#"{"Name":"Legacy"}"#;
    std::fs::write(&file, original).unwrap();
    // A missing marker means version 0. This guest deliberately refuses it.
    assert!(manager.get_plugin_configuration(id).await.is_err());
    assert!(!marker.exists());
    assert_eq!(std::fs::read(&file).unwrap(), original);
    std::fs::write(&marker, "3").unwrap();
    assert!(
        manager
            .set_plugin_configuration(id, br#"{"Title":"New"}"#.to_vec())
            .await
            .is_err()
    );
    assert_eq!(std::fs::read(&file).unwrap(), original);
    std::fs::write(&marker, "1").unwrap();
    for original in ["bad json", r#"{"Name":1}"#, r#"{"Name":"X"}"#] {
        std::fs::write(&file, original).unwrap();
        assert!(manager.get_plugin_configuration(id).await.is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "1");
    }
    std::fs::write(&file, r#"{"Name":"Migrated"}"#).unwrap();
    let (first, second) = tokio::join!(
        manager.get_plugin_configuration(id),
        manager.get_plugin_configuration(id)
    );
    let expected = br#"{"Title":"Migrated"}"#;
    assert_eq!(first.unwrap(), expected);
    assert_eq!(second.unwrap(), expected);
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "2");
    for invalid in [r#"{"Title":"X"}"#, r#"{"Title":"OK","unknown":true}"#, "{}"] {
        assert!(
            manager
                .set_plugin_configuration(id, invalid.as_bytes().to_vec())
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&file).unwrap(), expected);
    }
}

async fn assert_calls(provider: &dyn DynamicMetadataProvider) {
    let mut ctx = DynamicMetadataLookupContext {
        lookup: DynamicMetadataLookup {
            item_id: Uuid::new_v4(),
            name: "Example".into(),
            kind: "Movie".into(),
            path: Some("/private/movie.mkv".into()),
            ..Default::default()
        },
        preferred_language: Some("ja-JP".into()),
        ..Default::default()
    };
    let m = provider.lookup_v2(&ctx).await.unwrap().unwrap();
    assert_eq!(m.title.as_deref(), Some("Localized title"));
    assert_eq!(m.original_title.as_deref(), Some("Original title"));
    assert_eq!(m.premiere_date.as_deref(), Some("2024-03-02"));
    assert_eq!(m.people[0].name, "Actor One");
    assert_eq!(m.base.provider_ids, [("Tmdb".into(), "42".into())]);
    assert_eq!(m.result_language.as_deref(), Some("ja-JP"));
    assert_eq!(m.base.tagline.as_deref(), Some("movie.mkv"));
    assert_eq!(m.base.overview.as_deref(), Some(r#"{"Title":"Migrated"}"#));
    assert_eq!(
        provider.identify(&ctx).await.unwrap()[0].title,
        format!("identified {}", ctx.lookup.item_id)
    );
    let query = DynamicMetadataSearchRequest {
        title: Some("Film".into()),
        limit: 5,
        ..Default::default()
    };
    assert_eq!(
        provider.search(&query).await.unwrap()[0].title,
        "search Film"
    );
    ctx.lookup.name = "trap".into();
    assert!(provider.lookup_v2(&ctx).await.is_err());
    ctx.lookup.name = "translate".into();
    assert_eq!(
        provider
            .lookup_v2(&ctx)
            .await
            .unwrap()
            .unwrap()
            .base
            .overview
            .as_deref()
            .map(|value| serde_json::from_str::<Value>(value).unwrap()),
        Some(json!({"title":"译名","overview":"译文"}))
    );
    ctx.lookup.name = "network".into();
    assert_eq!(
        provider
            .lookup_v2(&ctx)
            .await
            .unwrap()
            .unwrap()
            .base
            .overview
            .as_deref(),
        Some("remote plot")
    );
    let wanted = [ImageType::Primary];
    let listed = provider
        .artwork_candidates(&ctx.lookup, &wanted)
        .await
        .unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[1].vote_count, Some(10));
    let selected = listed[1]
        .download
        .as_ref()
        .expect("manual selection keeps its host-owned download");
    let selected_bytes = selected.download().await.unwrap();
    let selected_image = image::load_from_memory(&selected_bytes)
        .unwrap()
        .into_rgb8();
    assert_eq!(selected_image.dimensions(), (32, 32));
    assert!(selected_image.pixels().all(|p| p[0] == p[1]));
    let images = provider.images(&ctx.lookup, &wanted).await.unwrap();
    assert_eq!(images.len(), 1);
    let pixels = image::load_from_memory(&images[0].1).unwrap().into_rgb8();
    assert_eq!(pixels.dimensions(), (32, 32));
    assert!(
        pixels.pixels().all(|p| p[0] == p[1]),
        "red sides cropped away"
    );
    assert!(
        pixels
            .enumerate_pixels()
            .any(|(x, y, p)| x < 17 && y < 9 && p[0] == 255),
        "white glyph"
    );
    assert_eq!(pixels.get_pixel(31, 31)[0], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)]
async fn real_metadata_provider_installs_and_round_trips() {
    if std::env::var("FERROFIN_WASM_GUEST_TESTS").as_deref() != Ok("1") {
        return;
    }
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let settings = WasmSettings {
        private_http_allow: vec![V06.into()],
        ..Default::default()
    };
    let validator = Arc::new(WasmArtifactValidator::new(&settings));
    let root = tempfile::tempdir().unwrap();
    let wasm_dir = root.path().join("wasm");
    std::fs::create_dir_all(&wasm_dir).unwrap();
    let bad = build(&origin, "future.required");
    let error = validator.validate(&bad).await.unwrap_err();
    assert!(error.to_string().contains("required"), "{error}");
    std::fs::write(wasm_dir.join("bad.wasm"), bad).unwrap();
    assert!(load(&wasm_dir, &settings).await.plugins().is_empty());
    std::fs::remove_file(wasm_dir.join("bad.wasm")).unwrap();
    let modern = build(&origin, "metadata.lookup.v2");
    let legacy =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(
            "../../examples/wasm-hello/target/wasm32-wasip2/release/ferrofin_wasm_hello.wasm",
        ))
        .unwrap();
    let pkg = |id: &str, name: &str, bytes: &[u8], abi: &str, feature: &str| {
        let version = |v: &str, required: &str| {
            json!({"version":v,"targetAbi":abi,"sourceUrl":format!("{origin}/{name}"),
            "checksum":ferrofin_common::extensions::md5_hex(bytes),"requiredFeatures":[required],"optionalFeatures":["future.optional"]})
        };
        json!({"name":name,"guid":id,"versions":[version("9.0.0","future.required"),version("2.0.0",feature),version("1.0.0",feature)]})
    };
    let mut manifest = json!([
        pkg(V06, "modern", &modern, METADATA_ABI, "metadata.lookup.v2"),
        pkg(V05, "legacy", &legacy, PLUGIN_ABI, "metadata.lookup.v1")
    ]);
    // The repository mislabels a real 0.6 artifact as an otherwise valid
    // 0.5 release. Its ID and checksum match, so only typed ABI validation
    // can catch the mismatch.
    let mut mismatch = manifest[0]["versions"][2].clone();
    mismatch["version"] = json!("0.9.0");
    mismatch["targetAbi"] = json!(PLUGIN_ABI);
    mismatch["requiredFeatures"] = json!(["metadata.lookup.v1"]);
    manifest[0]["versions"]
        .as_array_mut()
        .unwrap()
        .push(mismatch);
    let app = Router::new()
        .route("/catalog", get(move || async move { axum::Json(manifest) }))
        .route("/modern", get(move || async move { modern }))
        .route("/legacy", get(move || async move { legacy }))
        .route("/metadata", get(|| async { "remote plot" }))
        .route(
            "/translate",
            post(
                |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                    assert_eq!(
                        headers.get(axum::http::header::CONTENT_TYPE).unwrap(),
                        "application/json"
                    );
                    assert_eq!(body["title"], "原题");
                    axum::Json(json!({"title":"译名","overview":"译文"}))
                },
            ),
        )
        .route(
            "/missing",
            get(|| async { axum::response::Redirect::temporary("/poster") }),
        )
        .route("/poster", get(|| async { poster() }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let manager = |plugins| {
        FerrofinPluginManager::new(plugins, root.path().to_owned()).with_installer(
            wasm_dir.clone(),
            validator.clone(),
            Arc::new(Lifecycle),
        )
    };
    let before = manager(vec![]);
    before
        .set_repositories(vec![RepositoryInfo {
            name: Some("test".into()),
            url: Some(format!("{origin}/catalog")),
            enabled: true,
        }])
        .await
        .unwrap();
    let catalog = before.list_packages().await.unwrap();
    assert_eq!(catalog.len(), 2);
    assert!(
        catalog
            .iter()
            .flat_map(|p| &p.versions)
            .all(|v| v.version != "9.0.0")
    );
    let error = before
        .install_package("modern", None, Some("0.9.0"), None)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("but exports"), "{error}");
    assert!(!wasm_dir.join(format!("{V06}.wasm")).exists());
    for name in ["modern", "legacy"] {
        assert!(
            before
                .install_package(name, None, Some("9.0.0"), None)
                .await
                .is_err()
        );
        before
            .install_package(name, None, Some("1.0.0"), None)
            .await
            .unwrap();
    }
    let host = load(&wasm_dir, &settings).await;
    assert_eq!(host.plugins().len(), 2);
    let manager = Arc::new(manager(host.registered_plugins()));
    let updates = manager.available_plugin_updates().await.unwrap();
    assert_eq!(updates.len(), 2);
    for update in updates {
        assert_eq!(update.version, "2.0.0");
        manager
            .install_package(&update.name, Some(update.id), Some(&update.version), None)
            .await
            .unwrap();
    }
    assert_eq!(
        manager.available_plugin_updates().await.unwrap(),
        Vec::new()
    );
    assert_api(manager.clone()).await;
    assert_config(&manager, root.path()).await;
    arm(&host, manager);
    let providers = host.metadata_providers();
    let legacy = providers.iter().find(|p| p.name() == "HelloDb").unwrap();
    let demo = DynamicMetadataLookup {
        kind: "Movie".into(),
        name: "Big Buck Bunny".into(),
        ..Default::default()
    };
    assert_eq!(
        legacy.lookup(&demo).await.unwrap().unwrap().production_year,
        Some(2008)
    );
    let old_art = legacy
        .artwork_candidates(&demo, &[ImageType::Primary])
        .await
        .unwrap();
    assert_eq!(old_art[0].width, Some(1920));
    let modern = providers.iter().find(|p| p.name() == "ExampleDb").unwrap();
    assert_calls(modern.as_ref()).await;
    assert_scan(root.path(), modern.clone()).await;
    server.abort();
}

// A higher ranked foreign-language plot must yield to the localized
// guest answer. This also proves that the NFO receives the selected plot.
struct Fallback;
#[async_trait::async_trait]
impl DynamicMetadataProvider for Fallback {
    fn name(&self) -> &'static str {
        "Fallback"
    }
    async fn lookup(
        &self,
        _: &DynamicMetadataLookup,
    ) -> Result<Option<ferrofin_traits::providers::DynamicMetadataResult>, ServiceError> {
        unreachable!("scans must dispatch the contextual lookup")
    }
    async fn lookup_v2(
        &self,
        _: &DynamicMetadataLookupContext,
    ) -> Result<Option<ferrofin_traits::providers::DynamicMetadataResultV2>, ServiceError> {
        Ok(Some(ferrofin_traits::providers::DynamicMetadataResultV2 {
            base: ferrofin_traits::providers::DynamicMetadataResult {
                overview: Some("Fallback plot".into()),
                ..Default::default()
            },
            result_language: Some("fr-FR".into()),
            ..Default::default()
        }))
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "Verify metadata, NFO persistence and manual search in one scanner fixture"
)]
async fn assert_scan(root: &Path, guest: Arc<dyn DynamicMetadataProvider>) {
    use ferrofin_core::{
        FerrofinFileSystem, FerrofinItemPersistenceService, FerrofinServerApplicationPaths,
        FerrofinServerConfigurationManager, FerrofinVirtualFolderManager, LibraryScanner,
        item_repository::FerrofinItemRepository, item_type_lookup::ItemTypeLookup,
        media_stream_repository::FerrofinMediaStreamRepository,
        people_repository::FerrofinPeopleRepository,
    };
    use ferrofin_model::{
        configuration::{LibraryOptions, MediaPathInfo},
        entities::CollectionTypeOptions,
    };
    use ferrofin_traits::{library::VirtualFolderManager, providers::ItemUpdateType};
    let movies = root.join("movies");
    let folder = movies.join("Example (2024)");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("Example (2024).mkv"), b"").unwrap();
    let db = ferrofin_db::database::Database::connect_in_memory()
        .await
        .unwrap();
    db.run_migrations().await.unwrap();
    let persistence = Arc::new(FerrofinItemPersistenceService::new(db.clone()));
    let people = Arc::new(FerrofinPeopleRepository::new(db.clone()));
    let folders = Arc::new(
        FerrofinVirtualFolderManager::new(root.join("default"))
            .with_item_store(persistence.clone()),
    );
    folders
        .add_virtual_folder(
            "Movies",
            Some(CollectionTypeOptions::movies),
            &LibraryOptions {
                path_infos: vec![MediaPathInfo {
                    path: movies.to_string_lossy().into_owned(),
                }],
                metadata_savers: Some(vec!["Nfo".into()]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let scanner = LibraryScanner::new(
        folders.clone(),
        Arc::new(FerrofinFileSystem::new()),
        persistence.clone(),
    )
    .with_default_metadata_language("ja-JP")
    .with_people(people.clone())
    .with_dynamic_providers(vec![Arc::new(Fallback), guest.clone()]);
    scanner.scan_all().await.unwrap();
    let (id, name, original): (String, String, String) = sqlx::query_as(
        r#"SELECT "Id","Name","OriginalTitle" FROM "BaseItems" WHERE "Type" LIKE '%Movies.Movie'"#,
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(name, "Localized title");
    assert_eq!(original, "Original title");
    let provider_manager = ferrofin_providers::provider_manager::LocalProviderManager::default()
        .with_dynamic_image_providers(vec![guest]);
    let mut search = RemoteSearchRequest {
        item_kind: ferrofin_model::data::BaseItemKind::Movie,
        ..Default::default()
    };
    search.search_info.name = Some("Example".to_owned());
    let hits = provider_manager.remote_search(&search).await.unwrap();
    assert_eq!(hits[0].name.as_deref(), Some("search Example"));
    search.item_id = id.parse().unwrap();
    let identified = provider_manager.remote_search(&search).await.unwrap();
    assert_eq!(
        identified[0].name,
        Some(format!("identified {}", search.item_id))
    );

    let paths = Arc::new(FerrofinServerApplicationPaths::new(
        root,
        root.join("log"),
        root.join("config"),
        root.join("cache"),
        root.join("web"),
    ));
    let saver = ferrofin_providers::nfo_save::NfoSaver::new(
        Arc::new(FerrofinItemRepository::new(
            db.clone(),
            Arc::new(ItemTypeLookup::new()),
        )),
        persistence,
        people,
        Arc::new(FerrofinMediaStreamRepository::new(db.clone())),
        folders,
        Arc::new(
            FerrofinServerConfigurationManager::load(paths)
                .await
                .unwrap(),
        ),
    );
    saver
        .save(id.parse().unwrap(), ItemUpdateType::MetadataEdit)
        .await
        .unwrap();
    let xml = std::fs::read_to_string(folder.join("movie.nfo")).unwrap();
    assert!(!xml.contains("Fallback plot"));
    for field in [
        "<title>Localized title</title>",
        "<originaltitle>Original title</originaltitle>",
        "2024-03-02",
        "Actor One",
        "Lead",
        "<tmdbid>42</tmdbid>",
        "Migrated",
    ] {
        assert!(xml.contains(field), "missing {field} in {xml}");
    }
}
