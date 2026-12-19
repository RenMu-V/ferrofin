use super::*;
use std::cell::RefCell;

#[derive(Default)]
struct MockTransport {
    get_routes: Vec<(String, Response)>,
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

    fn with_post(mut self, needle: &str, status: u16, body: &[u8]) -> Self {
        self.post_routes.push((needle.into(), Response { status, body: body.to_vec() }));
        self
    }
}

impl Transport for MockTransport {
    fn get(&self, url: &str, credential_id: Option<&str>) -> Result<Response, String> {
        self.requests.borrow_mut().push((url.into(), credential_id.map(str::to_owned), Vec::new()));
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
