use super::*;
use std::cell::RefCell;

#[derive(Default)]
struct MockTransport {
    get_routes: Vec<(String, Response)>,
    get_errors: Vec<(String, String)>,
    post_routes: Vec<(String, Response)>,
    requests: RefCell<Vec<(String, Option<String>, Vec<u8>)>>,
}

impl MockTransport {
    fn get(routes: Vec<(&str, u16, &[u8])>) -> Self {
        Self {
            get_routes: routes.into_iter().map(|(needle, status, body)| {
                (needle.into(), Response { status, body: body.to_vec() })
            }).collect(),
            ..Default::default()
        }
    }

    fn with_get_error(mut self, needle: &str, error: &str) -> Self {
        self.get_errors.push((needle.into(), error.into()));
        self
    }

    fn with_post(mut self, needle: &str, status: u16, body: &[u8]) -> Self {
        self.post_routes.push((needle.into(), Response { status, body: body.to_vec() }));
        self
    }
}

impl Transport for MockTransport {
    fn get(&self, url: &str, credential_id: Option<&str>) -> Result<Response, String> {
        self.requests.borrow_mut().push((url.into(), credential_id.map(str::to_owned), Vec::new()));
        if let Some((_, error)) = self.get_errors.iter().find(|(needle, _)| url.contains(needle)) {
            return Err(error.clone());
        }
        self.get_routes.iter().find(|(needle, _)| url.contains(needle))
            .map(|(_, response)| response.clone())
            .ok_or_else(|| "mock route missing".into())
    }

    fn post_json(&self, url: &str, credential_id: Option<&str>, body: &[u8]) -> Result<Response, String> {
        self.requests.borrow_mut().push((url.into(), credential_id.map(str::to_owned), body.to_vec()));
        self.post_routes.iter().find(|(needle, _)| url.contains(needle))
            .map(|(_, response)| response.clone())
            .ok_or_else(|| "mock route missing".into())
    }
}

const JAVBUS_HTML: &[u8] = r#"
<html><body>
<h3>ABP-123 Sample Japanese title</h3>
<div class="bigImage"><img src="https://www.javbus.com/cover.jpg"></div>
<div class="col-md-3 info">
<p>发行日期：2024-03-04</p>
<p>制作商：<a>Studio One</a></p>
<p>系列：<a>Series One</a></p>
<p>演员：<a>Actor One</a></p>
</div>
<div class="movieinfo">A long synopsis from the catalog fixture.</div>
<span class="genre"><a>Drama</a></span>
</body></html>
"#.as_bytes();

const JAVDB_SEARCH_HTML: &[u8] = r#"
<div class="movie-list"><div class="item"><a class="box" href="/v/ABP-123"><strong>ABP-123</strong></a></div></div>
"#.as_bytes();
const JAVDB_DETAIL_HTML: &[u8] = r#"
<h2 class="title"><strong class="current-title">ABP-123 JavDB title</strong></h2>
<img class="video-cover" src="https://c0.jdbstatic.com/cover.jpg">
"#.as_bytes();
const R18_JSON: &[u8] = r#"{"dvd_id":"ABP-123","title_ja":"R18 title"}"#.as_bytes();

fn source_only_config(source: &str, base_url: &str, credential_id: &str) -> Config {
    let mut config = Config::default();
    for name in ["javbus", "javdb", "r18dev"] {
        config.source_configs.insert(name.into(), SourceConfig {
            enabled: Some(name == source),
            credential_id: (name == source).then(|| credential_id.to_owned()),
            base_url: (name == source).then(|| base_url.to_owned()),
            retries: Some(0),
        });
    }
    config
}

fn recorded_requests(engine: &Engine<MockTransport>) -> Vec<(String, Option<String>, Vec<u8>)> {
    engine.transport.requests.borrow().clone()
}

#[test]
fn recognizes_common_numbers_and_returns_miss_without_one() {
    assert_eq!(extract_number("ABP-123.mkv").as_deref(), Some("ABP-123"));
    assert_eq!(extract_number("FC2_PPv_1234567").as_deref(), Some("FC2-PPV-1234567"));
    assert_eq!(extract_number("x264.H265.1080p"), None);
    assert_eq!(item_number("Movie", Some("/media/ABP-123.mkv"), &[]).as_deref(), Some("ABP-123"));
    let mut config = Config::default();
    for source in ["javbus", "javdb", "r18dev"] {
        config.source_configs.insert(source.into(), SourceConfig { enabled: Some(false), ..Default::default() });
    }
    assert!(Engine::new(MockTransport::default()).scrape(&config, "not-a-jav-code").unwrap().is_none());
}

#[test]
fn scraper_failure_does_not_block_a_later_source() {
    let metadata = Engine::new(MockTransport::get(vec![("www.javbus.com/ABP-123", 200, JAVBUS_HTML)]))
        .scrape(&Config::default(), "ABP-123").unwrap().unwrap();
    assert_eq!(metadata.title, "Sample Japanese title");
    assert_eq!(metadata.release_date, "2024-03-04");
    assert_eq!(metadata.studio, "Studio One");
    assert_eq!(metadata.actors[0].name, "Actor One");
    assert!(metadata.genres.contains(&"Drama".into()));
    assert!(metadata.external_ids.iter().any(|(provider, id)| provider == "JavBus" && id == "ABP-123"));
}

#[test]
fn credential_grants_are_globally_unique_and_bound_to_expected_origins() {
    let mut ids = std::collections::BTreeMap::new();
    let mut origins = std::collections::BTreeSet::new();
    for (origin, credential_ids) in HTTP_ORIGIN_GRANTS.iter().copied() {
        assert!(origins.insert(origin), "duplicate origin grant {origin}");
        for id in credential_ids {
            assert!(ids.insert(*id, origin).is_none(), "credential id {id} has multiple origins");
        }
    }
    assert_eq!(ids.len(), 7);
    for (id, origin) in [
        ("javbus", "https://www.javbus.com"),
        ("javbus_alt", "https://javbus.com"),
        ("javdb", "https://javdb.com"),
        ("javdb_www", "https://www.javdb.com"),
        ("r18dev", "https://r18.dev"),
        ("openai", "https://api.openai.com"),
        ("metatube", "https://metatube"),
    ] {
        assert_eq!(ids.get(id).copied(), Some(origin), "unexpected binding for {id}");
    }
}

#[test]
fn source_requests_use_the_credential_for_each_current_origin() {
    for (base, credential, needle) in [
        (JAVBUS, "javbus", "www.javbus.com/ABP-123"),
        ("https://javbus.com", "javbus_alt", "javbus.com/ABP-123"),
    ] {
        let config = source_only_config("javbus", base, credential);
        let engine = Engine::new(MockTransport::get(vec![(needle, 200, JAVBUS_HTML)]));
        assert!(engine.scrape(&config, "ABP-123").unwrap().is_some());
        let requests = recorded_requests(&engine);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0, format!("{base}/ABP-123"));
        assert_eq!(requests[0].1.as_deref(), Some(credential));
    }

    for (base, credential) in [
        (JAVDB, "javdb"),
        ("https://www.javdb.com", "javdb_www"),
    ] {
        let config = source_only_config("javdb", base, credential);
        let transport = MockTransport {
            get_routes: vec![
                (format!("{base}/search?"), Response { status: 200, body: JAVDB_SEARCH_HTML.to_vec() }),
                (format!("{base}/v/ABP-123"), Response { status: 200, body: JAVDB_DETAIL_HTML.to_vec() }),
            ],
            ..Default::default()
        };
        let engine = Engine::new(transport);
        assert!(engine.scrape(&config, "ABP-123").unwrap().is_some());
        let requests = recorded_requests(&engine);
        assert_eq!(requests.len(), 2, "search and detail must both be fetched");
        for request in requests {
            assert!(request.0.starts_with(base), "request escaped {base}");
            assert_eq!(request.1.as_deref(), Some(credential), "wrong credential for {}", request.0);
        }
    }

    let config = source_only_config("r18dev", R18DEV, "r18dev");
    let engine = Engine::new(MockTransport::get(vec![("r18.dev/videos/", 200, R18_JSON)]));
    assert!(engine.scrape(&config, "ABP-123").unwrap().is_some());
    let requests = recorded_requests(&engine);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].1.as_deref(), Some("r18dev"));
}

#[test]
fn mismatched_source_credentials_are_diagnosed_and_fall_back_to_anonymous() {
    for (source, origin, request_url, configured, expected) in [
        ("javbus", "https://javbus.com", "https://javbus.com/ABP-123", "javbus", "javbus_alt"),
        ("javbus", JAVBUS, "https://www.javbus.com/ABP-123", "javdb", "javbus"),
        ("javdb", "https://www.javdb.com", "https://www.javdb.com/search?q=ABP-123", "javdb", "javdb_www"),
    ] {
        let config = source_only_config(source, origin, configured);
        let selected = config.source_credential(source, &Url::parse(request_url).unwrap());
        assert_eq!(selected.id, None, "{configured} must not cross to {request_url}");
        let diagnostic = selected.diagnostic.unwrap();
        assert!(diagnostic.contains(expected));
        assert!(diagnostic.contains("private credential"));
        assert!(diagnostic.contains("anonymous access"));
    }

    let config = source_only_config("javbus", "https://javbus.com", "javbus");
    let engine = Engine::new(MockTransport::get(vec![("javbus.com/ABP-123", 200, JAVBUS_HTML)]));
    assert!(engine.scrape(&config, "ABP-123").unwrap().is_some());
    let requests = recorded_requests(&engine);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].1, None, "the www token must not cross to the apex origin");
}

#[test]
fn alternate_origin_without_a_private_credential_can_scrape_anonymously() {
    let config = source_only_config("javbus", "https://javbus.com", "");
    let engine = Engine::new(MockTransport::get(vec![("javbus.com/ABP-123", 200, JAVBUS_HTML)]));
    assert!(engine.scrape(&config, "ABP-123").unwrap().is_some());
    let requests = recorded_requests(&engine);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].1, None);
}

#[test]
fn metatube_transport_errors_are_sanitized_and_not_retried() {
    let mut config = Config::default();
    config.metatube_enabled = true;
    for source in ["javbus", "javdb", "r18dev"] {
        config.source_configs.insert(source.into(), SourceConfig { enabled: Some(false), ..Default::default() });
    }
    for (host_error, expected) in [
        ("missing credentials", "private credentials missing"),
        ("host did not bind the expected private credential", "host credential binding rejected"),
        ("unclassified host detail that must stay hidden", "transport error"),
    ] {
        let engine = Engine::new(MockTransport::default().with_get_error("/v1/movies/search", host_error));
        let error = engine.scrape(&config, "ABP-123").unwrap_err();
        assert!(error.contains(&format!("metatube:{expected}")), "{error}");
        assert!(!error.contains(host_error), "raw host details must not be echoed: {error}");
        let requests = recorded_requests(&engine);
        assert_eq!(requests.len(), 1, "a transport error must not be retried");
        assert_eq!(requests[0].1.as_deref(), Some("metatube"));
    }
}

#[test]
fn poster_is_kept_when_description_is_missing() {
    let html = r#"<div class="bigImage"><img src="https://www.javbus.com/cover.jpg"></div>"#.as_bytes();
    let metadata = Engine::new(MockTransport::get(vec![("www.javbus.com/ABP-123", 200, html)]))
        .scrape(&Config::default(), "ABP-123").unwrap().unwrap();
    assert!(!metadata.poster_url.is_empty());
    assert!(!metadata.has_descriptive_metadata());
}

#[test]
fn openai_compatible_post_uses_credential_reference_and_translates_fields() {
    let reply = r#"{"choices":[{"message":{"content":"{\"overview\":\"简体简介\",\"studio\":\"简体片商\",\"series\":\"简体系列\",\"genres\":[\"剧情\"]}"}}]}"#.as_bytes();
    let transport = MockTransport::default().with_post("api.openai.com/v1/chat/completions", 200, reply);
    let metadata = CatalogMetadata {
        overview: "日本語概要".into(), studio: "日本語片商".into(),
        series: "日本語系列".into(), genres: vec!["ドラマ".into()], ..Default::default()
    };
    let engine = Engine::new(transport);
    let mut translated = metadata;
    engine.translate(&Config { google_translate_fallback: false, ..Default::default() }, &mut translated);
    assert_eq!(translated.overview, "简体简介");
    assert_eq!(translated.genres, ["剧情"]);
}

#[test]
fn google_translation_is_a_fallback() {
    let google = r#"[[["Google译文","source"]],null,"ja"]"#.as_bytes();
    let engine = Engine::new(MockTransport::get(vec![("translate.googleapis.com", 200, google)]));
    let mut metadata = CatalogMetadata { overview: "Japanese synopsis".into(), ..Default::default() };
    engine.translate(&Config::default(), &mut metadata);
    assert_eq!(metadata.overview, "Google译文");
}

#[test]
fn provider_filter_is_sorted_and_deduplicated() {
    assert_eq!(provider_filter(" javbus, javdb, JAVBUS, bad value "), ["javbus", "javdb"]);
}

#[test]
fn migration_drops_legacy_openai_secret_and_keeps_credential_reference() {
    let migrated = migrate_config_json(1, r#"{"OpenAIAPIKey":"secret"}"#).unwrap();
    assert!(!migrated.contains("secret"));
    assert!(migrated.contains("OpenAICredentialId"));
}

#[test]
fn chinese_watermark_configuration_survives_and_stays_bounded() {
    let config = Config::default();
    let plan = watermark_spec(&config).unwrap();
    assert_eq!(plan.text, "无码");
    assert_eq!(plan.position, WatermarkPosition::TopLeft);
    assert!(plan.text.chars().count() <= 64);
    assert!(plan.opacity > 0.0 && plan.opacity <= 1.0);
}

#[test]
fn public_image_allowlist_rejects_non_artwork_hosts() {
    assert!(is_allowed_image_url(&Url::parse("https://pics.dmm.co.jp/cover.jpg").unwrap()));
    assert!(!is_allowed_image_url(&Url::parse("https://api.openai.com/cover.jpg").unwrap()));
    assert!(!is_allowed_public_url(&Url::parse("http://www.javbus.com/cover.jpg").unwrap()));
}

#[test]
fn dashboard_configuration_page_uses_grouped_form_and_never_exposes_legacy_secret() {
    let page = include_str!("../web/javauto-organizer.html");
    for group in ["基础", "来源", "翻译", "MetaTube", "图片/水印"] {
        assert!(page.contains(group), "missing settings group {group}");
    }
    for key in [
        "Enabled", "SourceConfigs", "TranslateEnabled", "OpenAICredentialId",
        "OpenAIBaseUrl", "OpenAIModel", "GoogleTranslateFallback",
        "GoogleTranslateBaseUrl", "MetaTubeEnabled", "MetaTubeBaseUrl",
        "MetaTubeCredentialId", "MetaTubeProviderFilter", "WatermarkEnabled",
        "WatermarkText", "WatermarkPosition", "WatermarkOpacity",
        "WatermarkMarginPixels",
    ] {
        assert!(page.contains(key), "missing configuration key {key}");
    }
    assert!(!page.contains("OpenAIAPIKey"));
    assert!(page.contains("ApiClient.getPluginConfiguration"));
    assert!(page.contains("ApiClient.updatePluginConfiguration"));
    assert!(page.contains("function normalizedConfig(config)"));
    assert!(page.contains("function mergedSources(config)"));
    assert!(page.contains("function mergeUnknownFields(primary, secondary)"));
    assert!(page.contains("function dictionary() { return Object.create(null); }"));
    assert!(page.contains("function normalizeOpenAICredentialId(value)"));
    assert!(page.contains("function readOpenAICredentialId(node)"));
    assert!(page.contains("function readNumber(node, fallback, minimum, maximum, integer, label)"));
    assert!(page.contains("function readSourceBaseUrl(node, name)"));
    assert!(page.contains("readNumber(node, defaults[key], 0, 256, true, '水印边距')"));
    assert!(page.contains("id=\"WatermarkMarginPixels\" type=\"number\" min=\"0\" max=\"256\""));
    assert!(!page.contains("id=\"WatermarkMarginPixels\" type=\"number\" min=\"0\" max=\"512\""));
    assert!(!page.contains("type=\"password\""));
}

#[test]
fn guest_defaults_and_schema_match_runtime_configuration() {
    let guest = include_str!("guest.rs");
    let default_section = guest.split("fn default_config() -> String {").nth(1).unwrap();
    let default_json = default_section.split("r#\"").nth(1).unwrap().split("\"#").next().unwrap();
    let defaults: serde_json::Value = serde_json::from_str(default_json).unwrap();
    let config = Config::default();
    assert_eq!(defaults["Enabled"], config.enabled);
    assert_eq!(defaults["TranslateEnabled"], config.translate_enabled);
    assert_eq!(defaults["OpenAICredentialId"].as_str(), Some(config.openai_credential_id.as_str()));
    assert_eq!(defaults["OpenAIBaseUrl"].as_str(), Some(config.openai_base_url.as_str()));
    assert_eq!(defaults["OpenAIModel"].as_str(), Some(config.openai_model.as_str()));
    assert_eq!(defaults["GoogleTranslateFallback"], config.google_translate_fallback);
    assert_eq!(defaults["GoogleTranslateBaseUrl"].as_str(), Some(config.google_translate_base_url.as_str()));
    assert_eq!(defaults["MetaTubeEnabled"], config.metatube_enabled);
    assert_eq!(defaults["MetaTubeBaseUrl"].as_str(), Some(config.metatube_base_url.as_str()));
    assert_eq!(defaults["MetaTubeCredentialId"].as_str(), Some(config.metatube_credential_id.as_str()));
    assert_eq!(defaults["MetaTubeProviderFilter"].as_str(), Some(config.metatube_provider_filter.as_str()));
    assert_eq!(defaults["WatermarkEnabled"], config.watermark_enabled);
    assert_eq!(defaults["WatermarkText"].as_str(), Some(config.watermark_text.as_str()));
    assert_eq!(defaults["WatermarkPosition"].as_str(), Some(config.watermark_position.as_str()));
    assert_eq!(defaults["WatermarkOpacity"].as_f64(), Some(0.85));
    assert_eq!(defaults["WatermarkMarginPixels"].as_u64(), Some(u64::from(config.watermark_margin_pixels)));
    assert_eq!(defaults["SourceConfigs"], serde_json::json!({}));

    let schema_section = guest.split("fn config_schema() -> ConfigSchema {").nth(1).unwrap();
    let schema_json = schema_section.split("r#\"").nth(1).unwrap().split("\"#").next().unwrap();
    let schema: serde_json::Value = serde_json::from_str(schema_json).unwrap();
    assert_eq!(schema["additionalProperties"], true);
    assert_eq!(schema["properties"]["OpenAICredentialId"]["enum"], serde_json::json!(["", "openai"]));
    assert_eq!(schema["properties"]["OpenAIBaseUrl"]["type"], "string");
    assert_eq!(schema["properties"]["GoogleTranslateBaseUrl"]["type"], "string");
    assert_eq!(schema["properties"]["MetaTubeBaseUrl"]["type"], "string");
    assert_eq!(schema["properties"]["MetaTubeCredentialId"]["enum"], serde_json::json!(["", "metatube"]));
    assert_eq!(schema["properties"]["WatermarkOpacity"]["minimum"], 0);
    assert_eq!(schema["properties"]["WatermarkOpacity"]["maximum"], 1);
    assert_eq!(schema["properties"]["WatermarkMarginPixels"]["minimum"], 0);
    assert_eq!(schema["properties"]["WatermarkMarginPixels"]["maximum"], 256);
    let sources = schema["properties"]["SourceConfigs"]["properties"].as_object().unwrap();
    for name in ["javbus", "javdb", "r18dev"] {
        let source = sources.get(name).unwrap();
        assert_eq!(source["additionalProperties"], true);
        let credential_ids = match name {
            "javbus" => serde_json::json!(["", "javbus", "javbus_alt", null]),
            "javdb" => serde_json::json!(["", "javdb", "javdb_www", null]),
            _ => serde_json::json!(["", "r18dev", null]),
        };
        assert_eq!(source["properties"]["CredentialId"]["enum"], credential_ids);
        for field in ["Enabled", "CredentialId", "BaseUrl", "Retries"] {
            assert!(source["properties"].get(field).is_some(), "missing {name}.{field}");
        }
        assert_eq!(source["properties"]["BaseUrl"]["type"], serde_json::json!(["string", "null"]));
        assert_eq!(source["properties"]["Retries"]["minimum"], 0);
        assert_eq!(source["properties"]["Retries"]["maximum"], 3);
    }
}

#[test]
fn config_pages_world_keeps_provider_v2_compatibility_and_production_wire_shapes() {
    let wit = include_str!("../wit/ferrofin-plugin-v0.6.wit");
    let legacy = wit.split("world metadata-provider-v2 {").nth(1).unwrap()
        .split("world metadata-provider-v2-config-pages {").next().unwrap();
    let config_pages = wit.split("world metadata-provider-v2-config-pages {").nth(1).unwrap();
    assert!(!legacy.contains("config-pages"));
    assert!(config_pages.contains("export config-pages: func() -> list<config-page>"));
    assert!(config_pages.contains("export metadata-lookup-v2:"));
    assert!(REQUIRED_FEATURES.contains(&"config.pages.v1"));
    let capabilities = include_str!("guest.rs");
    assert!(capabilities.contains("\"config.pages.v1\".into()"));
    assert!(wit.contains("post-json: func(url: string, credential-id: option<string>, body-json: string)"));
    assert!(wit.contains("record rgba-overlay {"));
    assert!(wit.contains("rgba-overlay: option<rgba-overlay>"));
}
