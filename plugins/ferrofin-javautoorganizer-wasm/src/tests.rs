use super::*;
use std::cell::RefCell;

#[derive(Default)]
struct MockTransport {
    proxied: bool,
    get_routes: Vec<(String, Response)>,
    get_errors: Vec<(String, String)>,
    post_routes: RefCell<Vec<(String, Response)>>,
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
        self.post_routes.get_mut().push((needle.into(), Response { status, body: body.to_vec() }));
        self
    }
}

impl Transport for MockTransport {
    fn proxy_configured(&self, url: &str) -> bool {
        self.proxied && url == "https://api.video.dmm.co.jp/graphql"
    }

    fn post_form(&self, url: &str, credential_id: Option<&str>, body: &[u8]) -> Result<Response, String> {
        self.requests.borrow_mut().push((url.into(), credential_id.map(str::to_owned), body.to_vec()));
        let mut routes = self.post_routes.borrow_mut();
        routes.iter().position(|(needle, _)| url.contains(needle))
            .map(|index| routes.remove(index).1).ok_or_else(|| "mock route missing".into())
    }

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
        let mut routes = self.post_routes.borrow_mut();
        routes.iter().position(|(needle, _)| url.contains(needle))
            .map(|index| routes.remove(index).1)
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
    for name in ["javbus", "javdb", "r18dev", "jav321", "7mmtv", "dmm"].into_iter()
        .chain(catalogs::sources().iter().map(|site| site.id)) {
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
fn scraped_titles_put_the_catalog_number_before_the_title() {
    assert_eq!(
        title_with_number("HUNTC-402", "A Japanese title"),
        "HUNTC-402 A Japanese title"
    );
    assert_eq!(
        title_with_number("HUNTC-402", "HUNTC-402 A Japanese title"),
        "HUNTC-402 A Japanese title"
    );
    assert_eq!(title_with_number("HUNTC-402", ""), "HUNTC-402");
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
    for (origin, credential_ids) in origin_grants() {
        assert!(origins.insert(origin), "duplicate origin grant {origin}");
        for id in credential_ids {
            assert!(ids.insert(*id, origin).is_none(), "credential id {id} has multiple origins");
        }
    }
    assert_eq!(ids.len(), 12);
    for (id, origin) in [
        ("javdb_cookie", "https://javdb.com"),
        ("javdb_www_cookie", "https://www.javdb.com"),
        ("carib_cookie", "https://www.caribbeancom.com"),
        ("javlibrary_cookie", "https://www.javlibrary.com"),
        ("theporndb", "https://api.theporndb.net"),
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
        (JAVDB, "javdb_cookie"),
        ("https://www.javdb.com", "javdb_www_cookie"),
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
fn r18_current_json_schema_maps_nested_metadata_and_poster() {
    let response = serde_json::json!({"content_id":"huntc377","title":"Japanese title","maker":{"name":"Hunter"},"series":{"name":"Sample series"},"release_date":"2025-05-09","categories":[{"name":"Drama"}],"images":{"jacket_image":"https://pics.dmm.co.jp/digital/video/huntc00377/huntc00377pl.jpg"}}).to_string();
    let config = source_only_config("r18dev", R18DEV, "r18dev");
    let engine = Engine::new(MockTransport::get(vec![("r18.dev/videos/", 200, response.as_bytes())]));
    let metadata = engine.scrape(&config, "HUNTC-377").unwrap().unwrap();
    assert_eq!(metadata.title, "Japanese title");
    assert_eq!(metadata.studio, "Hunter");
    assert_eq!(metadata.series, "Sample series");
    assert_eq!(metadata.genres, ["Drama"]);
    assert!(metadata.poster_url.ends_with("huntc00377pl.jpg"));
    assert!(metadata.overview.is_empty());

    let object_jacket = serde_json::json!({
        "content_id": "ssis00001",
        "title": "Sample R18",
        "actresses": [{"name": "Tsukasa Aoi"}],
        "images": {"jacket_image": {"large": " ", "large2": "https://pics.dmm.co.jp/digital/video/ssis00001/ssis00001pl.jpg"}}
    }).to_string();
    let engine = Engine::new(MockTransport::get(vec![("r18.dev/videos/", 200, object_jacket.as_bytes())]));
    let metadata = engine.scrape(&config, "SSIS-001").unwrap().unwrap();
    assert_eq!(metadata.poster_url, "https://pics.dmm.co.jp/digital/video/ssis00001/ssis00001pl.jpg");
    assert_eq!(metadata.actors.len(), 1);
    assert_eq!(metadata.actors[0].name, "Tsukasa Aoi");
}

#[test]
fn javdb_hidden_login_captcha_does_not_trigger_challenge_detection() {
    let search = br#"<title>JavDB</title><div data-auth-captcha-url-value="/rucaptcha/"></div>
        <div class="movie-list"><div class="item"><a class="box" href="/v/abc"><strong>MIDV-852</strong></a></div></div>"#;
    let detail = br#"<title>MIDV-852 | JavDB</title><input name="_rucaptcha">
        <h2 class="title"><strong class="current-title">Sample JavDB</strong></h2>
        <img class="video-cover" src="https://c0.jdbstatic.com/covers/ab/abc.jpg">"#;
    let config = source_only_config("javdb", JAVDB, "");
    let engine = Engine::new(MockTransport::get(vec![
        ("/search?", 200, search),
        ("/v/abc", 200, detail),
    ]));
    let metadata = engine.scrape(&config, "MIDV-852").unwrap().unwrap();
    assert_eq!(metadata.title, "Sample JavDB");
    assert_eq!(metadata.poster_url, "https://c0.jdbstatic.com/covers/ab/abc.jpg");
}

#[test]
fn padded_source_catalog_ids_match_without_accepting_another_number() {
    assert!(catalog_id_matches("huntc377", "HUNTC-377"));
    assert!(!catalog_id_matches("huntc00378", "HUNTC-377"));
}

#[test]
fn age_verification_page_is_not_accepted_as_javbus_metadata() {
    let html = b"<title>Age Verification JavBus</title>";
    let config = source_only_config("javbus", JAVBUS, "javbus");
    let engine = Engine::new(MockTransport::get(vec![("www.javbus.com/ABP-123", 200, html)]));
    assert!(engine.scrape(&config, "ABP-123").is_err());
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

const METATUBE_SEARCH_JSON: &[u8] = br#"{"data":[{"number":"ABP-123","provider":"javdb","id":"movie-123"}]}"#;
const METATUBE_DETAIL_JSON: &[u8] = br#"{"data":{"number":"ABP-123","title":"MetaTube title"}}"#;
const JAVBUS_WITHOUT_SYNOPSIS: &[u8] = br#"<h3>ABP-123 Sample Japanese title</h3><div class="bigImage"><img src="https://www.javbus.com/cover.jpg"></div>"#;

fn metatube_only_config(base_url: &str, credential_id: &str) -> Config {
    let mut config = Config::default();
    config.metatube_enabled = true;
    config.metatube_base_url = base_url.into();
    config.metatube_credential_id = credential_id.into();
    for source in ["javbus", "javdb", "r18dev", "jav321", "7mmtv", "dmm"] {
        config.source_configs.insert(source.into(), SourceConfig {
            enabled: Some(false),
            ..Default::default()
        });
    }
    config
}

fn metatube_fixture_transport(base: &str) -> MockTransport {
    metatube_fixture_transport_with_detail(base, METATUBE_DETAIL_JSON)
}

fn metatube_fixture_transport_with_detail(base: &str, detail: &[u8]) -> MockTransport {
    MockTransport {
        get_routes: vec![
            (format!("{base}/v1/movies/search?"), Response {
                status: 200,
                body: METATUBE_SEARCH_JSON.to_vec(),
            }),
            (format!("{base}/v1/movies/javdb/movie-123?lazy=true"), Response {
                status: 200,
                body: detail.to_vec(),
            }),
        ],
        ..Default::default()
    }
}

#[test]
fn metatube_default_origin_keeps_existing_paths_and_uses_only_matching_id() {
    const DETAIL: &[u8] = br#"{"data":{"number":"ABP-123","title":"MetaTube title","summary":"MetaTube description","poster":"https://metatube/poster.jpg","thumb":"https://metatube/thumb.jpg"}}"#;
    let config = metatube_only_config(METATUBE, "metatube");
    let engine = Engine::new(metatube_fixture_transport_with_detail(METATUBE, DETAIL));
    let metadata = engine.scrape(&config, "ABP-123").unwrap_or_else(|error| panic!("{error}: {:?}", recorded_requests(&engine))).unwrap_or_else(|| panic!("no metadata: {:?}", recorded_requests(&engine)));
    assert_eq!(metadata.title, "MetaTube title");
    assert_eq!(metadata.overview, "MetaTube description");
    assert_eq!(metadata.poster_url, "https://metatube/poster.jpg");
    assert_eq!(metadata.thumb_url, "https://metatube/thumb.jpg");
    let requests = recorded_requests(&engine);
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].0, "https://metatube/v1/movies/search?q=ABP-123&fallback=true");
    assert_eq!(requests[1].0, "https://metatube/v1/movies/javdb/movie-123?lazy=true");
    assert!(requests.iter().all(|request| request.1.as_deref() == Some("metatube")));

    let config = metatube_only_config(METATUBE, "");
    let engine = Engine::new(metatube_fixture_transport(METATUBE));
    assert!(engine.scrape(&config, "ABP-123").unwrap().is_some());
    assert!(recorded_requests(&engine).iter().all(|request| request.1.is_none()));
}

#[test]
fn metatube_detail_uses_cover_fields_and_skips_empty_image_aliases() {
    const DETAIL: &[u8] = br#"{"data":{"number":"ABP-123","title":"MetaTube title","big_cover_url":"","cover_url":"https://pics.dmm.co.jp/digital/video/abp00123/abp00123pl.jpg","big_thumb_url":"","thumb_url":"https://pics.dmm.co.jp/digital/video/abp00123/abp00123ps.jpg","summary":""}}"#;
    let config = metatube_only_config(METATUBE, "");
    let engine = Engine::new(metatube_fixture_transport_with_detail(METATUBE, DETAIL));
    let metadata = engine.scrape(&config, "ABP-123").unwrap().unwrap();

    assert_eq!(
        metadata.poster_url,
        "https://pics.dmm.co.jp/digital/video/abp00123/abp00123pl.jpg"
    );
    assert_eq!(
        metadata.thumb_url,
        "https://pics.dmm.co.jp/digital/video/abp00123/abp00123ps.jpg"
    );
    assert!(metadata.overview.is_empty());

    let detail_with_synopsis = br#"{"data":{"number":"ABP-123","summary":"","synopsis":"MetaTube synopsis"}}"#;
    let engine = Engine::new(metatube_fixture_transport_with_detail(METATUBE, detail_with_synopsis));
    let metadata = engine.scrape(&config, "ABP-123").unwrap().unwrap();
    assert_eq!(metadata.overview, "MetaTube synopsis");
}

#[test]
fn metatube_only_runs_as_a_missing_field_fallback_and_fills_the_synopsis() {
    let mut config = source_only_config("javbus", JAVBUS, "javbus");
    config.metatube_enabled = true;
    config.metatube_credential_id = "metatube".into();
    let mut transport = metatube_fixture_transport_with_detail(
        METATUBE,
        br#"{"data":{"number":"ABP-123","title":"MetaTube title","summary":"MetaTube Japanese synopsis","poster":"https://metatube/poster.jpg"}}"#,
    );
    transport.get_routes.insert(0, ("www.javbus.com/ABP-123".into(), Response { status: 200, body: JAVBUS_WITHOUT_SYNOPSIS.to_vec() }));
    let engine = Engine::new(transport);
    let metadata = engine.scrape(&config, "ABP-123").unwrap().unwrap();
    assert_eq!(metadata.title, "Sample Japanese title");
    assert_eq!(metadata.overview, "MetaTube Japanese synopsis");
    assert_eq!(metadata.poster_url, "https://www.javbus.com/cover.jpg");
    assert_eq!(recorded_requests(&engine).len(), 3);

    let mut complete = config;
    complete.metatube_enabled = true;
    let engine = Engine::new(MockTransport::get(vec![("www.javbus.com/ABP-123", 200, JAVBUS_HTML)]));
    assert!(engine.scrape(&complete, "ABP-123").unwrap().is_some());
    assert_eq!(recorded_requests(&engine).len(), 1, "MetaTube runs only when a key field is missing");
}

#[test]
fn r18_falls_back_to_combined_cid_when_the_dvd_id_is_missing() {
    let config = source_only_config("r18dev", R18DEV, "r18dev");
    let engine = Engine::new(MockTransport::get(vec![
        ("dvd_id=ABP-123", 404, b""),
        ("combined=abp00123", 200, br#"{"dvd_id":"ABP-123","title_ja":"R18 title","comment_ja":"R18 synopsis"}"#),
    ]));
    let metadata = engine.scrape(&config, "ABP-123").unwrap_or_else(|error| panic!("{error}: {:?}", recorded_requests(&engine))).unwrap_or_else(|| panic!("no metadata: {:?}", recorded_requests(&engine)));
    assert_eq!(metadata.title, "R18 title");
    assert_eq!(metadata.overview, "R18 synopsis");
    assert!(recorded_requests(&engine).iter().any(|(url, _, _)| url.contains("combined=abp00123")));
}

#[test]
fn custom_metatube_same_origin_images_survive_and_unsafe_or_external_images_fall_back() {
    const BASE: &str = "https://catalog.example:8443/tenant/metatube";
    const DETAIL: &[u8] = br#"{"data":{"number":"ABP-123","title":"MetaTube custom","poster":"https://catalog.example:8443/covers/poster.jpg","thumb":"https://catalog.example:8443/covers/thumb.jpg","backdrop":"https://third-party.invalid/backdrop.jpg","preview":"https://catalog.example:8443/covers/preview.jpg?token=ignored"}}"#;
    let config = metatube_only_config("https://catalog.example:8443/tenant/metatube/", "metatube-custom");
    let engine = Engine::new(metatube_fixture_transport_with_detail(BASE, DETAIL));
    let metadata = engine.scrape(&config, "ABP-123").unwrap().unwrap();

    assert_eq!(metadata.poster_url, "https://catalog.example:8443/covers/poster.jpg");
    assert_eq!(metadata.thumb_url, "https://catalog.example:8443/covers/thumb.jpg");
    assert_eq!(metadata.backdrop_url, format!("{BASE}/v1/images/backdrop/javdb/movie-123?url=&ratio=&pos=&auto=true&badge=&quality=90"));
    assert_eq!(metadata.preview_url, metadata.thumb_url, "query-bearing response URLs are rejected");

    let requests = recorded_requests(&engine);
    assert_eq!(requests.len(), 2, "artwork URLs are returned for anonymous host downloads");
    assert!(requests.iter().all(|request| request.1.as_deref() == Some("metatube-custom")));
}

#[test]
fn custom_metatube_image_origin_override_rejects_unsafe_urls() {
    const BASE_ORIGIN: &str = "https://catalog.example:8443";
    for value in [
        "http://catalog.example:8443/poster.jpg",
        "https://user@catalog.example:8443/poster.jpg",
        "https://@catalog.example:8443/poster.jpg",
        "https://catalog.example:8443/poster.jpg?token=secret",
        "https://catalog.example:8443/poster.jpg#fragment",
        "https://other.example:8443/poster.jpg",
    ] {
        let data = serde_json::json!({"poster": value});
        assert!(metatube_image_value(&data, &["poster"], BASE_ORIGIN).is_none(), "accepted {value}");
    }
}

#[test]
fn custom_metatube_origin_and_path_prefix_use_custom_id_on_each_request() {
    let base = "https://catalog.example:8443/tenant/metatube";
    let config = metatube_only_config("https://catalog.example:8443/tenant/metatube///", "metatube-custom");
    assert_eq!(config.metatube_base().as_deref(), Some(base));
    let engine = Engine::new(metatube_fixture_transport(base));
    assert!(engine.scrape(&config, "ABP-123").unwrap().is_some());
    let requests = recorded_requests(&engine);
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].0, format!("{base}/v1/movies/search?q=ABP-123&fallback=true"));
    assert_eq!(requests[1].0, format!("{base}/v1/movies/javdb/movie-123?lazy=true"));
    assert!(requests.iter().all(|request| request.1.as_deref() == Some("metatube-custom")));
}

#[test]
fn metatube_mismatched_or_unknown_credential_ids_fall_back_to_anonymous() {
    for (base, id) in [
        (METATUBE, "metatube-custom"),
        ("https://catalog.example/mt", "metatube"),
        ("https://catalog.example/mt", "openai"),
    ] {
        let config = metatube_only_config(base, id);
        let engine = Engine::new(metatube_fixture_transport(config.metatube_base().as_deref().unwrap()));
        assert!(engine.scrape(&config, "ABP-123").unwrap().is_some());
        assert!(recorded_requests(&engine).iter().all(|request| request.1.is_none()), "unexpected credential id {id}");
    }
}

#[test]
fn metatube_rejects_unsafe_service_bases_without_echoing_userinfo() {
    for value in [
        "http://catalog.example/mt",
        "https://user@catalog.example/mt",
        "https://@catalog.example/mt",
        "https://catalog.example/mt?token=secret",
        "https://catalog.example/mt#fragment",
        "https://",
        "https://catalog.example/mt//nested",
        "https://catalog.example/mt/../admin",
        "https://catalog.example/mt/%2e%2e/admin",
        "https://catalog.example/mt/%2fadmin",
    ] {
        let config = metatube_only_config(value, "metatube-custom");
        assert!(config.metatube_base().is_none(), "accepted unsafe base {value}");
    }
    for value in ["https://catalog.example:9443/mt/", "https://metatube/prefix/"] {
        let config = metatube_only_config(value, "");
        assert!(config.metatube_base().is_some(), "rejected safe base {value}");
    }

    let config = metatube_only_config("https://user@catalog.example/mt", "metatube-custom");
    let error = Engine::new(MockTransport::default()).scrape(&config, "ABP-123").unwrap_err();
    assert!(!error.contains("user@catalog.example"));
    assert!(error.contains("invalid MetaTube origin"));
}

#[test]
fn metatube_transport_errors_are_sanitized_and_not_retried() {
    let mut config = Config::default();
    config.metatube_enabled = true;
    config.metatube_credential_id = "metatube".into();
    for source in ["javbus", "javdb", "r18dev", "jav321", "7mmtv", "dmm"] {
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
    let reply = r#"{"choices":[{"message":{"content":"{\"title\":\"中文片名\",\"overview\":\"简体简介\",\"studio\":\"简体片商\",\"series\":\"简体系列\",\"genres\":[\"剧情\"]}"}}]}"#.as_bytes();
    let transport = MockTransport::default().with_post("api.openai.com/v1/chat/completions", 200, reply);
    let metadata = CatalogMetadata {
        title: "原文片名".into(),
        overview: "日本語概要".into(), studio: "日本語片商".into(),
        series: "日本語系列".into(), genres: vec!["ドラマ".into()], ..Default::default()
    };
    let engine = Engine::new(transport);
    let mut translated = metadata;
    let outcome = engine.translate(&Config {
        openai_credential_id: "openai".into(),
        google_translate_fallback: false,
        ..Default::default()
    }, &mut translated);
    assert!(outcome.translated);
    assert_eq!(translated.title, "中文片名");
    assert_eq!(translated.original_title, "原文片名");
    assert_eq!(translated.overview, "简体简介");
    assert_eq!(translated.genres, ["剧情"]);
    let requests = recorded_requests(&engine);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].1.as_deref(), Some("openai"));
    let payload: Value = serde_json::from_slice(&requests[0].2).unwrap();
    assert!(payload["messages"][1]["content"].as_str().unwrap().contains("原文片名"));
}

#[test]
fn translation_does_not_invent_missing_fields_or_report_empty_reply_as_success() {
    let config = Config { openai_credential_id: "openai".into(), google_translate_fallback: false, ..Default::default() };
    let engine = Engine::new(MockTransport::default());
    let mut metadata = CatalogMetadata::default();
    assert!(!engine.translate(&config, &mut metadata).translated);
    assert!(recorded_requests(&engine).is_empty());

    metadata.title = "原文".into();
    let reply = r#"{"choices":[{"message":{"content":"{\"overview\":\"伪造简介\"}"}}]}"#.as_bytes();
    let engine = Engine::new(MockTransport::default().with_post("api.openai.com/v1/chat/completions", 200, reply));
    assert!(!engine.translate(&config, &mut metadata).translated);
    assert_eq!(metadata.title, "原文");
    assert!(metadata.overview.is_empty());
}

#[test]
fn custom_openai_compatible_endpoint_uses_the_custom_origin_credential() {
    let reply = r#"{"choices":[{"message":{"content":"{\"overview\":\"简体简介\",\"studio\":\"\",\"series\":\"\",\"genres\":[]}"}}]}"#.as_bytes();
    let engine = Engine::new(
        MockTransport::default().with_post(
            "translate.example.net:8443/openai/v1/chat/completions",
            200,
            reply,
        ),
    );
    let mut metadata = CatalogMetadata {
        overview: "日本語概要".into(),
        ..Default::default()
    };
    let outcome = engine.translate(
        &Config {
            openai_credential_id: "openai-custom".into(),
            openai_base_url: "https://translate.example.net:8443/openai/v1".into(),
            google_translate_fallback: false,
            ..Default::default()
        },
        &mut metadata,
    );
    assert!(outcome.translated);
    assert_eq!(metadata.overview, "简体简介");
    let requests = recorded_requests(&engine);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].0, "https://translate.example.net:8443/openai/v1/chat/completions");
    assert_eq!(requests[0].1.as_deref(), Some("openai-custom"));
}

#[test]
fn tool_only_openai_compatible_endpoint_retries_with_a_translation_tool() {
    let endpoint = "api.openai.com/v1/chat/completions";
    let error = br#"{"error":{"message":"The toolcall model requires a non-empty 'tools' array; it can only respond with a tool choice"}}"#;
    let reply = r#"{"choices":[{"message":{"content":null,"tool_calls":[{"type":"function","function":{"name":"translate_metadata","arguments":"{\"title\":\"中文片名\",\"overview\":\"\",\"studio\":\"\",\"series\":\"\",\"genres\":[]}"}}]}}]}"#;
    let engine = Engine::new(
        MockTransport::default()
            .with_post(endpoint, 400, error)
            .with_post(endpoint, 200, reply.as_bytes()),
    );
    let mut metadata = CatalogMetadata {
        title: "おはようございます".into(),
        ..Default::default()
    };
    let outcome = engine.translate(
        &Config {
            openai_credential_id: "openai".into(),
            google_translate_fallback: false,
            ..Default::default()
        },
        &mut metadata,
    );
    assert!(outcome.translated);
    assert_eq!(metadata.title, "中文片名");
    let requests = recorded_requests(&engine);
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].1.as_deref(), Some("openai"));
    assert_eq!(requests[1].1.as_deref(), Some("openai"));
    let tool_request: Value = serde_json::from_slice(&requests[1].2).unwrap();
    assert_eq!(tool_request["tool_choice"]["function"]["name"], "translate_metadata");
    assert_eq!(tool_request["tools"][0]["function"]["name"], "translate_metadata");
}

#[test]
fn custom_openai_compatible_endpoint_can_use_an_anonymous_origin_grant() {
    let reply = r#"{"choices":[{"message":{"content":"{\"overview\":\"译文\"}"}}]}"#.as_bytes();
    let engine = Engine::new(
        MockTransport::default().with_post(
            "translate.example.net/v1/chat/completions",
            200,
            reply,
        ),
    );
    let mut metadata = CatalogMetadata {
        overview: "Source".into(),
        ..Default::default()
    };
    engine.translate(
        &Config {
            openai_base_url: "https://translate.example.net/v1".into(),
            google_translate_fallback: false,
            ..Default::default()
        },
        &mut metadata,
    );
    assert_eq!(metadata.overview, "译文");
    assert_eq!(recorded_requests(&engine)[0].1, None);
}

#[test]
fn custom_openai_compatible_url_rejects_non_https_and_url_credentials() {
    for base in ["http://translate.example.net/v1", "https://user@translate.example.net/v1"] {
        let engine = Engine::new(MockTransport::default());
        let mut metadata = CatalogMetadata {
            overview: "Source".into(),
            ..Default::default()
        };
        engine.translate(
            &Config {
                openai_credential_id: "openai-custom".into(),
                openai_base_url: base.into(),
                google_translate_fallback: false,
                ..Default::default()
            },
            &mut metadata,
        );
        assert!(recorded_requests(&engine).is_empty(), "{base}");
        assert_eq!(metadata.overview, "Source");
    }
}

#[test]
fn openai_without_a_configured_token_does_not_send_a_credential_id() {
    let engine = Engine::new(MockTransport::default());
    let mut metadata = CatalogMetadata {
        overview: "Japanese synopsis".into(),
        ..Default::default()
    };
    engine.translate(&Config {
        google_translate_fallback: false,
        ..Default::default()
    }, &mut metadata);
    assert!(recorded_requests(&engine).is_empty());
}

#[test]
fn google_translation_is_a_fallback() {
    let google = r#"[[["Google译文","source"]],null,"ja"]"#.as_bytes();
    let engine = Engine::new(MockTransport::get(vec![("translate.googleapis.com", 200, google)]));
    let mut metadata = CatalogMetadata { title: "Japanese title".into(), overview: "Japanese synopsis".into(), ..Default::default() };
    let outcome = engine.translate(&Config::default(), &mut metadata);
    assert!(outcome.translated);
    assert_eq!(metadata.original_title, "Japanese title");
    assert_eq!(metadata.title, "Google译文");
    assert_eq!(metadata.overview, "Google译文");
    assert_eq!(recorded_requests(&engine).len(), 2);
}

#[test]
fn google_translates_genres_and_series_in_one_request() {
    let reply = r#"[[["系列\n","Series\n"],["剧情\n","Drama\n"],["喜剧","Comedy"]],null,"en"]"#;
    let transport = MockTransport::get(vec![(
        "q=Series%0ADrama%0AComedy", 200, reply.as_bytes(),
    )]);
    let engine = Engine::new(transport);
    let mut metadata = CatalogMetadata {
        series: "Series".into(), genres: vec!["Drama".into(), "Comedy".into()], ..Default::default()
    };
    let outcome = engine.translate(&Config::default(), &mut metadata);
    assert!(outcome.translated);
    assert_eq!(metadata.series, "系列");
    assert_eq!(metadata.genres, ["剧情", "喜剧"]);
    assert_eq!(recorded_requests(&engine).len(), 1);
}

#[test]
fn jav321_requires_detail_number_and_reads_synopsis() {
    let html = r#"<div class="panel panel-info">
      <div class="panel-heading"><h3>Sample title <small>ABP-123</small></h3></div>
      <div class="panel-body">
        <div class="row"><div class="col-md-9"><b>品番</b>: abp00123<br>
          <b>ジャンル</b>: <a>Drama</a> <a>Comedy</a><br></div></div>
        <div class="row"><div class="col-md-12">A real synopsis.<br>Second line.</div></div>
      </div>
    </div>"#;
    let base = "https://www.jav321.com";
    let config = source_only_config("jav321", base, "");
    let engine = Engine::new(MockTransport::default().with_post("/search", 200, html.as_bytes()));
    let metadata = engine.scrape(&config, "ABP-123").unwrap().unwrap();
    assert_eq!(metadata.title, "Sample title");
    assert_eq!(metadata.overview, "A real synopsis. Second line.");
    assert_eq!(metadata.genres, ["Drama", "Comedy"]);
    assert_eq!(recorded_requests(&engine)[0].2, ["sn=", "ABP-123"].concat().as_bytes());

    let wrong = html.replace("abp00123", "abp00124");
    let engine = Engine::new(MockTransport::default().with_post("/search", 200, wrong.as_bytes()));
    assert!(engine.scrape(&config, "ABP-123").unwrap().is_none());
}

#[test]
fn sevenmmtv_uses_matched_structured_metadata() {
    let search = br#"<a href="/zh/censored_content/123/ABP-123.html">ABP-123 Example</a>"#;
    let detail = br#"<script type="application/ld+json">
      {"identifier":"ABP-123","name":"Sample title","description":"A distinct synopsis","genre":["Drama"],"thumbnailUrl":"https://n3.1024cdn.sx/censored/b/1_ABP-123.jpg"}
    </script>"#;
    let config = source_only_config("7mmtv", "https://7mmtv.sx", "");
    let transport = MockTransport::get(vec![("/censored_content/123/", 200, detail)])
        .with_post("/searchform_search/", 200, search);
    let engine = Engine::new(transport);
    let result = engine.scrape(&config, "ABP-123").unwrap().unwrap();
    assert_eq!(result.overview, "A distinct synopsis");
    assert_eq!(result.genres, ["Drama"]);
    assert_eq!(result.poster_url, "https://n3.1024cdn.sx/censored/b/1_ABP-123.jpg");
    assert!(String::from_utf8_lossy(&recorded_requests(&engine)[0].2).contains("search_type=searchall"));

    let catalog_summary = String::from_utf8_lossy(detail)
        .replace("A distinct synopsis", &["ABP-123", "Sample title", "Actor"].join(","));
    let transport = MockTransport::get(vec![("/censored_content/123/", 200, catalog_summary.as_bytes())])
        .with_post("/searchform_search/", 200, search);
    let result = Engine::new(transport).scrape(&config, "ABP-123").unwrap().unwrap();
    assert!(result.overview.is_empty());
}

#[test]
fn dmm_requires_proxy_and_uses_graphql_description() {
    let config = source_only_config("dmm", "https://api.video.dmm.co.jp", "");
    let response = br#"{"data":{"ppvContent":{"title":"Sample title","description":"First<br>Second","genres":[{"name":"Drama"}],"packageImage":{"largeUrl":"https://awsimgsrc.dmm.co.jp/pics_dig/digital/video/abp00123/abp00123pl.jpg"}}}}"#;
    let engine = Engine::new(MockTransport::default().with_post("/graphql", 200, response));
    assert!(engine.scrape(&config, "ABP-123").unwrap().is_none());
    assert!(recorded_requests(&engine).is_empty());

    let engine = Engine::new(MockTransport { proxied: true, ..engine.transport });
    let result = engine.scrape(&config, "ABP-123").unwrap().unwrap();
    assert_eq!(result.overview, "First Second");
    assert_eq!(result.genres, ["Drama"]);
    assert_eq!(result.poster_url, "https://awsimgsrc.dmm.co.jp/pics_dig/digital/video/abp00123/abp00123pl.jpg");
    let request: Value = serde_json::from_slice(&recorded_requests(&engine)[0].2).unwrap();
    assert_eq!(request["variables"]["id"], "abp00123");
}

#[test]
fn provider_filter_is_sorted_and_deduplicated() {
    assert_eq!(provider_filter(" javbus, javdb, JAVBUS, bad value "), ["javbus", "javdb"]);
}

#[test]
fn migration_drops_legacy_openai_secret_and_defaults_to_anonymous() {
    let migrated = migrate_config_json(1, r#"{"OpenAIAPIKey":"secret"}"#).unwrap();
    assert!(!migrated.contains("secret"));
    let migrated: serde_json::Value = serde_json::from_str(&migrated).unwrap();
    assert_eq!(migrated["OpenAICredentialId"], "");
}

#[test]
fn chinese_watermark_configuration_survives_and_stays_bounded() {
    let config = Config::default();
    let plan = watermark_spec(&config).unwrap();
    assert_eq!(plan.text, "无码");
    assert_eq!(plan.position, WatermarkPosition::TopLeft);
    assert!(plan.text.chars().count() <= 64);
    assert!(plan.opacity > 0.0 && plan.opacity <= 1.0);
    assert_eq!(config.effective_watermark_mode(), WatermarkMode::Automatic);
    let legacy: Config = serde_json::from_str(r#"{"WatermarkText":"自定义"}"#).unwrap();
    assert_eq!(legacy.effective_watermark_mode(), WatermarkMode::Text);
    let explicitly_fixed: Config = serde_json::from_str(r#"{"WatermarkMode":"text","WatermarkText":"无码"}"#).unwrap();
    assert_eq!(explicitly_fixed.effective_watermark_mode(), WatermarkMode::Text);
}

#[test]
fn release_badges_follow_filename_evidence() {
    use crate::badges::{detect, Kind};
    let labels = |filename, number| {
        detect(filename, number, None, true, &Kind::ALL).into_iter().map(|badge| badge.label).collect::<Vec<_>>()
    };
    assert!(labels("HUNTC-377.strm", "HUNTC-377").is_empty());
    assert_eq!(labels("HUNTC-377-UC-4K.strm", "HUNTC-377"), ["中字", "破解"]);
    assert_eq!(labels("HUNTC-377-LTX-C-8K.strm", "HUNTC-377"), ["中字", "LTX"]);
    assert_eq!(labels("HEYZO-1234-TECO-leaked-4320p.strm", "HEYZO-1234"), ["流出"]);
    assert_eq!(labels("FC2-PPV-1234567.strm", "FC2-PPV-1234567"), ["无码"]);
    assert_eq!(labels("HUNTC-377.AI去码.chs.2160p.strm", "HUNTC-377"), ["中字", "AI"]);
    let filtered = detect("HUNTC-377-LTX-C-8K.strm", "HUNTC-377", None, false, &[Kind::Cracked]);
    assert_eq!(filtered.iter().map(|badge| badge.label).collect::<Vec<_>>(), ["破解"]);
}

#[test]
fn resolution_badges_use_probed_dimensions() {
    use crate::badges::{detect, Kind};
    let detect_resolution = |filename, dimensions, allowed| {
        detect(filename, "HUNTC-377", dimensions, true, allowed)
            .into_iter()
            .map(|badge| badge.label)
            .collect::<Vec<_>>()
    };
    for dimensions in [
        None,
        Some((0, 4320)),
        Some((1920, 1080)),
        Some((1080, 1920)),
        Some((1920, 800)),
        Some((2560, 1080)),
        Some((3840, 1080)),
    ] {
        assert!(detect_resolution("HUNTC-377-8K.strm", dimensions, &Kind::ALL).is_empty());
    }
    for dimensions in [
        (1998, 1080),
        (2048, 1080),
        (2048, 858),
        (2560, 1440),
        (1440, 2560),
        (2560, 1200),
        (3840, 2160),
        (3840, 1600),
        (4096, 2160),
        (5760, 4320),
    ] {
        assert_eq!(detect_resolution("HUNTC-377.strm", Some(dimensions), &Kind::ALL), ["4K"], "{dimensions:?}");
    }
    for dimensions in [(7680, 4320), (4320, 7680), (7680, 3200), (8192, 4320)] {
        assert_eq!(detect_resolution("HUNTC-377-4K.strm", Some(dimensions), &Kind::ALL), ["8K"], "{dimensions:?}");
    }
    assert!(detect_resolution("HUNTC-377.strm", Some((7680, 4320)), &[Kind::UltraHd]).is_empty());
    assert!(detect_resolution("HUNTC-377.strm", Some((2560, 1440)), &[Kind::EightK]).is_empty());
}

#[test]
fn badge_styles_render_bounded_distinct_rgba_overlays() {
    use crate::badges::{detect, render, Kind, Style};
    let badge_list = detect("HUNTC-377-LTX-C.strm", "HUNTC-377", Some((3840, 2160)), true, &Kind::ALL);
    let styles = [Style::PillRow, Style::Glass, Style::Ribbon, Style::Capsule, Style::Gold, Style::CuteGlass];
    let positions = [WatermarkPosition::TopLeft, WatermarkPosition::TopRight, WatermarkPosition::BottomLeft,
        WatermarkPosition::BottomRight, WatermarkPosition::Center];
    let mut distinct = Vec::new();
    for style in styles {
        for position in positions {
            let (width, height, rgba) = render(&badge_list, style, position, "rounded", "").unwrap();
            assert!((1..=360).contains(&width) && (1..=360).contains(&height));
            assert_eq!(rgba.len(), (width * height * 4) as usize);
            assert!(rgba.chunks_exact(4).any(|pixel| pixel[3] == 0));
            assert!(rgba.chunks_exact(4).any(|pixel| pixel[3] == 255));
            if position == WatermarkPosition::TopLeft {
                assert!(!distinct.contains(&rgba));
                distinct.push(rgba);
            }
        }
    }
    for preset in ["heavy", "serif", "sans", "gothic"] {
        let custom = render(&badge_list, Style::PillRow, WatermarkPosition::TopLeft, preset, "").unwrap();
        assert_ne!(distinct[0], custom.2);
    }
    assert_eq!(render(&badge_list, Style::PillRow, WatermarkPosition::TopLeft, "custom", "invalid").unwrap().2, distinct[0]);
    assert!(render(&[], Style::PillRow, WatermarkPosition::TopLeft, "rounded", "").is_none());
    for (filename, number) in [
        ("HUNTC-377-TECO.C", "HUNTC-377"), ("HUNTC-377-TGPLUS-4K", "HUNTC-377"),
        ("HUNTC-377-LADEN-8K", "HUNTC-377"), ("HUNTC-377.DEEPCREAM", "HUNTC-377"),
        ("HUNTC-377-JAVPLAYER", "HUNTC-377"), ("HUNTC-377-AI破解", "HUNTC-377"),
        ("HUNTC-377-leak", "HUNTC-377"), ("HEYZO-1234", "HEYZO-1234"),
    ] {
        let features = detect(filename, number, None, true, &Kind::ALL);
        assert!(render(&features, Style::PillRow, WatermarkPosition::TopLeft, "rounded", "").is_some(), "{filename}");
    }
}

#[test]
fn dmm_small_jacket_offers_full_size_first_and_keeps_original_for_retry() {
    let small = "https://pics.dmm.co.jp/digital/video/huntc00362/huntc00362ps.jpg";
    let large = "https://pics.dmm.co.jp/digital/video/huntc00362/huntc00362pl.jpg";
    let source = candidate_from_raw(&format!("{small}?ref=listing#preview"), R18DEV);
    assert_eq!(artwork_urls(&source).collect::<Vec<_>>(), [large, small]);
    assert_eq!(artwork_urls(large).collect::<Vec<_>>(), [large]);
}

#[test]
fn artwork_candidate_expansion_promotes_dmm_2k_madou_full_and_ranks_sources() {
    let javdb = "https://c0.jdbstatic.com/covers/zy/ZY5eq.jpg";
    let dmm_dig = "https://pics.dmm.co.jp/digital/video/ssis00001/ssis00001pl.jpg";
    let dmm_ps = "https://pics.dmm.co.jp/digital/video/ssis00001/ssis00001ps.jpg";
    let javbus = "https://www.javbus.com/pics/cover/83ie_b.jpg";
    let aws_2k = "https://awsimgsrc.dmm.co.jp/pics_dig/digital/video/ssis00001/ssis00001pl.jpg";
    let expanded = expand_artwork_candidates(
        javdb,
        &[dmm_ps.into(), javbus.into(), dmm_dig.into()],
    );
    assert_eq!(expanded[0], aws_2k);
    assert_eq!(expanded[1], dmm_dig);
    assert_eq!(expanded[2], javbus);
    assert_eq!(expanded[3], javdb);
    assert_eq!(expanded[4], dmm_ps);

    let mono = "https://pics.dmm.co.jp/mono/movie/adult/midv852/midv852pl.jpg";
    let mono_expanded = expand_artwork_candidates(mono, &[]);
    assert_eq!(
        mono_expanded,
        [
            "https://awsimgsrc.dmm.co.jp/pics_dig/digital/video/midv00852/midv00852pl.jpg",
            mono,
        ]
    );

    let madou_thumb = "https://madou.club/covers/2025/08/d3fc704490407df-240x180.jpg";
    assert_eq!(
        expand_artwork_candidates(madou_thumb, &[]),
        [
            "https://madou.club/covers/2025/08/d3fc704490407df.jpg",
            madou_thumb,
        ]
    );
}

#[test]
fn merge_collects_distinct_poster_candidates_across_sources() {
    let mut config = Config::default();
    for name in ["jav321", "7mmtv", "dmm"] {
        config.source_configs.insert(name.into(), SourceConfig { enabled: Some(false), ..Default::default() });
    }
    let transport = MockTransport::get(vec![
        ("javdb.com/search?", 200, JAVDB_SEARCH_HTML),
        ("javdb.com/v/ABP-123", 200, JAVDB_DETAIL_HTML),
        ("r18.dev/videos/", 200, br#"{"dvd_id":"ABP-123","title_ja":"R18","jacket_full_url":"https://pics.dmm.co.jp/digital/video/118abp00123/118abp00123pl.jpg"}"#),
        ("www.javbus.com/ABP-123", 200, JAVBUS_HTML),
    ]);
    let metadata = Engine::new(transport).scrape(&config, "ABP-123").unwrap().unwrap();
    let ranked = expand_artwork_candidates(&metadata.poster_url, &metadata.poster_candidates);
    assert_eq!(
        ranked[0],
        "https://awsimgsrc.dmm.co.jp/pics_dig/digital/video/118abp00123/118abp00123pl.jpg"
    );
    assert!(ranked.iter().any(|u| u == "https://www.javbus.com/cover.jpg"));
    assert!(ranked.iter().any(|u| u == "https://c0.jdbstatic.com/cover.jpg"));
}

#[test]
fn jacket_promotion_requires_the_exact_dmm_video_path_and_matching_id() {
    for source in [
        "https://www.javbus.com/digital/video/abc123/abc123ps.jpg",
        "https://pics.dmm.co.jp/other/abc123/abc123ps.jpg",
        "https://pics.dmm.co.jp/digital/video/abc123/abc124ps.jpg",
        "https://pics.dmm.co.jp/digital/video/abc123/abc123jp.jpg",
        "https://pics.dmm.co.jp/digital/video/abc123/extra/abc123ps.jpg",
    ] {
        assert_eq!(artwork_urls(source).collect::<Vec<_>>(), [source]);
    }
    assert_eq!(artwork_urls("").next(), None);
    assert!(candidate_from_raw("https://pics.dmm.co.jp.invalid/cover.jpg#preview", R18DEV).is_empty());
}

#[test]
fn public_image_allowlist_rejects_non_artwork_hosts() {
    assert!(is_allowed_image_url(&Url::parse("https://pics.dmm.co.jp/cover.jpg").unwrap()));
    assert!(!is_allowed_image_url(&Url::parse("https://api.openai.com/cover.jpg").unwrap()));
    assert!(!is_allowed_public_url(&Url::parse("http://www.javbus.com/cover.jpg").unwrap()));
}

#[test]
fn additional_sources_are_unique_fixed_origins_and_opt_in() {
    let config = Config::default();
    let mut names = std::collections::BTreeSet::from(["javbus", "javdb", "r18dev", "jav321", "7mmtv", "dmm"]);
    for site in catalogs::sources() {
        assert!(names.insert(site.id));
        assert!(!config.source_enabled(site.id));
        assert_eq!(config.source_base(site.id).as_deref(), Some(site.base));
        assert!(is_allowed_public_url(&Url::parse(site.base).unwrap()));
        assert!(source_only_config(site.id, "https://other.example", "").source_base(site.id).is_none());
    }
    assert_eq!(names.len(), 22);
}

#[test]
fn theporndb_matches_only_the_requested_jav_and_fills_from_its_detail() {
    let base = "https://api.theporndb.net";
    let config = source_only_config("theporndb", base, "theporndb");
    let search = br#"{"data":[
        {"type":"JAV","external_id":"abp-124","title":"ABP-123 near hit"},
        {"type":"Movie","sku":"ABP-123","title":"wrong type"},
        {"type":"JAV","id":"item-one","external_id":"abp-123","title":"Correct"}
    ]}"#;
    let detail = br#"{"data":{"id":"item-one","sku":"ABP00123","description":"<p>Overview</p>",
        "site":{"name":"Studio"},"date":"2025-03-10","performers":[{"name":"Actor"}],
        "tags":[{"name":"Drama"}],"image":"https://unknown.example/bad.jpg",
        "background":{"full":"https://cdn.theporndb.net/a.jpg"}}}"#;
    let engine = Engine::new(MockTransport::get(vec![
        ("/jav?q=ABP-123&per_page=10", 200, search),
        ("/jav/item-one", 200, detail)
    ]));
    let item = engine.scrape(&config, "ABP-123").unwrap().unwrap();
    assert_eq!(item.title, "Correct");
    assert_eq!(item.overview, "Overview");
    assert_eq!(item.studio, "Studio");
    assert_eq!(item.release_date, "2025-03-10");
    assert_eq!(item.actors[0].name, "Actor");
    assert_eq!(item.genres, ["Drama"]);
    assert_eq!(item.poster_url, "https://cdn.theporndb.net/a.jpg");
    let requests = recorded_requests(&engine);
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|(url, id, _)| url.starts_with("https://api.theporndb.net/jav")
        && id.as_deref() == Some("theporndb") && !url.contains("key=")));
}

#[test]
fn theporndb_skips_missing_credentials_and_never_accepts_a_conflicting_sku() {
    let base = "https://api.theporndb.net";
    let engine = Engine::new(MockTransport::get(vec![
        ("/jav?", 200, br#"{"data":[{"sku":"ABP-124","external_id":"abp-123","title":"wrong"}]}"#),
    ]));
    for credential in ["", "javdb_cookie"] {
        let config = source_only_config("theporndb", base, credential);
        assert!(engine.scrape(&config, "ABP-123").unwrap().is_none());
    }
    assert!(recorded_requests(&engine).is_empty());
    let config = source_only_config("theporndb", base, "theporndb");
    assert!(engine.scrape(&config, "ABP-123").unwrap().is_none());
    assert_eq!(recorded_requests(&engine).len(), 2);
    assert!(!is_allowed_image_url(&Url::parse("https://api.theporndb.net/private").unwrap()));
}

#[test]
fn site_specific_json_catalogs_require_matching_search_and_detail() {
    let engine = Engine::new(MockTransport::get(vec![
        ("/works?q=", 200, br#"<script id="__NEXT_DATA__">{"props":{"pageProps":{"works":[{"work_id":"ABP-123","prefix":"test"}]}}}</script>"#),
        ("/works/test:", 200, br#"<script id="__NEXT_DATA__">{"props":{"pageProps":{"work":{"work_id":"ABP-123","title":"Work","min_date":"Fri Apr 11 2025 09:00:00 GMT+0900 (Japan Standard Time)","casts":[{"actor":{"name":"First"}}],"products":[{"image_url":"https://awsimgsrc.dmm.co.jp/pics_dig/digital/video/abp00123/abp00123pl.jpg","maker":{"name":"Studio"},"iteminfo":{"description":"<p>Product synopsis</p>"}}]}}}}</script>"#),
    ]));
    let config = source_only_config("avbase", "https://www.avbase.net", "");
    let avbase = engine.scrape(&config, "ABP-123").unwrap().unwrap();
    assert_eq!(avbase.actors[0].name, "First");
    assert_eq!(avbase.release_date, "2025-04-11");
    assert_eq!(avbase.studio, "Studio");
    assert_eq!(avbase.overview, "Product synopsis");
    assert_eq!(avbase.poster_url, "https://awsimgsrc.dmm.co.jp/pics_dig/digital/video/abp00123/abp00123pl.jpg");
    for source in ["avmoo", "avsox"] {
        let config = source_only_config(source, "", "");
        let engine = Engine::new(MockTransport::default()
            .with_post("/api/search", 200, br#"{"code":200,"data":[{"movieId":"id","movieFanHao":"ABP-123"}]}"#)
            .with_post("/api/getMovie", 200, br#"{"code":200,"data":{"movieFanHao":"ABP-123","title_cn":"Work","posterLarge":"https://file.netcdn.space/storage/sample/str.jpg"}}"#));
        let item = engine.scrape(&config, "ABP-123").unwrap().unwrap();
        assert_eq!(item.title, "Work");
        assert_eq!(item.poster_url, "https://file.netcdn.space/storage/sample/str.jpg");
    }
}

#[test]
fn airav_madou_madouqu_and_xchina_live_layouts_extract_cards_and_posters() {
    let airav_search = br#"<div class="col oneVideo"><div class="oneVideo-top"><a href="/video?hid=127999"><img alt="..."></a></div><div class="oneVideo-body"><h5>SSIS-001 Sample</h5></div></div>"#;
    let airav_detail = br#"<div class="video-title"><h1>SSIS-001 Sample</h1></div><div class="me-4">2021-02-19 00:00:00</div><div class="video-info"><p>Overview</p></div><meta property="og:image" content="https://airav.io/storage/cover/big/127999.jpg">"#;
    let engine = Engine::new(MockTransport::get(vec![
        ("/search_result?kw=SSIS-001", 200, airav_search),
        ("/video?hid=127999", 200, airav_detail),
    ]));
    let airav = engine.scrape(&source_only_config("airav_io", "", ""), "SSIS-001").unwrap().unwrap();
    assert_eq!(airav.release_date, "2021-02-19");
    assert_eq!(airav.poster_url, "https://airav.io/storage/cover/big/127999.jpg");

    let madou_search = br#"<article class="excerpt"><a href="https://madou.club/md0362.html"><img src="https://madou.club/showcase/img/thumb.png" data-src="https://madou.club/covers/2025/08/sample.jpg"></a><h2><a href="https://madou.club/md0362.html">MD0362 Title</a></h2></article>"#;
    let madou_detail = br#"<h1>MD0362 Title</h1><div class="article-content"><p>Synopsis</p></div>"#;
    let engine = Engine::new(MockTransport::get(vec![
        ("/?s=MD0362", 200, madou_search),
        ("/md0362.html", 200, madou_detail),
    ]));
    let madou = engine.scrape(&source_only_config("madou", "", ""), "MD-0362").unwrap().unwrap();
    assert_eq!(madou.poster_url, "https://madou.club/covers/2025/08/sample.jpg");

    let mdq_search = br#"<article><a href="https://madouqu.com/video/md-0362/">MD-0362</a></article>"#;
    let mdq_detail = br#"<h1>MD-0362 Title</h1><meta property="og:image" content="https://md.hm1225.cyou/wp-content/uploads/2025/08/cover.webp">"#;
    let engine = Engine::new(MockTransport::get(vec![
        ("/search/MD0362/", 200, mdq_search),
        ("/video/md-0362/", 200, mdq_detail),
    ]));
    let mdq = engine.scrape(&source_only_config("madouqu", "", ""), "MD-0362").unwrap().unwrap();
    assert_eq!(mdq.poster_url, "https://md.hm1225.cyou/wp-content/uploads/2025/08/cover.webp");

    let xhs_search = br#"<a href="/video/12ab3456">MD-0362 Title</a>"#;
    let xhs_detail = br#"<script type="application/ld+json">{"@type":"VideoObject","identifier":"12ab3456","name":"MD-0362 Title","thumbnailUrl":"https://r2.xchina.download/cover/x.webp"}</script><h1>MD-0362 Title</h1>"#;
    let engine = Engine::new(MockTransport::get(vec![
        ("/search?q=MD-0362&type=video", 200, xhs_search),
        ("/video/12ab3456", 200, xhs_detail),
    ]));
    let xhs = engine.scrape(&source_only_config("xiao_huang_shu", "", ""), "MD-0362").unwrap().unwrap();
    assert_eq!(xhs.poster_url, "https://r2.xchina.download/cover/x.webp");
}

#[test]
fn carib_and_fc2_use_their_own_number_formats_and_private_grants() {
    let engine = Engine::new(MockTransport::get(vec![
        ("/moviepages/010123-001/index.html", 200, br#"<script>var x = {movie_id:"010123-001"}</script><div class="movie-info"><h1 itemprop="name">Title</h1></div>"#),
        ("/article/1234567/", 200, br#"<div class="items_article_MainitemThumb"><img alt="Title"></div>"#),
    ]));
    assert_eq!(extract_number("010123-001.mkv").as_deref(), Some("010123-001"));
    let config = source_only_config("carib", "", "carib_cookie");
    assert!(engine.scrape(&config, "ABP-123").unwrap().is_none());
    let item = engine.scrape(&config, "010123-001").unwrap().unwrap();
    assert!(item.poster_url.ends_with("/images/jacket.jpg"));
    assert_eq!(recorded_requests(&engine)[0].1.as_deref(), Some("carib_cookie"));
    let config = source_only_config("fc2", "", "");
    assert!(engine.scrape(&config, "FC2-PPV-1234567").unwrap().is_some());
    assert_eq!(recorded_requests(&engine).len(), 2);
}

#[test]
fn html_catalogs_follow_only_same_origin_matching_links() {
    for (source, route, wrapper, path, number) in [
        ("airav_io", "?kw=", "oneVideo", "/video", "ABP-123"),
        ("freejavbt", "/search/", "video-list-item", "/video", "ABP-123"),
        ("javlibrary", "/cn/vl_searchbyid", "video", "/cn/?v=id", "ABP-123"),
        ("fc2_hub", "/search?", "search", "/id1234567", "FC2-PPV-1234567"),
        ("hbox_jp", "?keyword=", "search", "/product/id", "ABP-123"),
        ("madou", "/?s=", "excerpt", "/video", "MD-001"),
        ("madouqu", "/search/", "entry", "/video/id", "MD-001"),
        ("xiao_huang_shu", "/search?q=MD-001&type=video", "entry", "/video/id", "MD-001"),
    ] {
        let search = format!(r#"<article class="{wrapper}"><a href="https://elsewhere.example/video/">{number}</a><a href="{path}">{number}</a></article>"#);
        let detail = format!(r#"<meta property="og:title" content="{number} Sample"><meta name="description" content="Details">"#);
        let id = if source == "javlibrary" { "javlibrary_cookie" } else { "" };
        let config = source_only_config(source, "", id);
        let engine = Engine::new(MockTransport::get(vec![(route, 200, search.as_bytes()), (path, 200, detail.as_bytes())]));
        let item = engine.scrape(&config, number).unwrap().unwrap();
        assert_eq!(item.overview, "Details", "{source}");
        let requests = recorded_requests(&engine);
        assert_eq!(requests.len(), 2);
        assert!(requests.iter().all(|(url, credential, _)| !url.contains("elsewhere") && credential.as_deref().unwrap_or_default() == id));
    }
    for source in ["mgstage", "miss_av"] {
        let engine = Engine::new(MockTransport::get(vec![("https://", 200, b"<script src='/captcha.js'></script><h1>ABP-123 Sample</h1>")]));
        let config = source_only_config(source, "", "");
        assert!(engine.scrape(&config, "ABP-123").unwrap().is_some(), "{source}");
        assert!(engine.scrape(&config, "ABP-124").unwrap().is_none(), "{source}");
    }
}

#[test]
fn catalog_search_rejects_challenges_and_checks_distinct_details() {
    let config = source_only_config("madouqu", "", "");
    let engine = Engine::new(MockTransport::get(vec![
        ("/search/MD0362/", 200, br#"<article>
        <a href="/video/wrong">MD0362</a><a href="/video/wrong">MD0362</a>
        <a href="/video/missing">MD0362</a><a href="/video/md-0362/">MD-0362</a></article>"#),
        ("/video/wrong", 200, b"<h1>MD-0363 Other</h1>"),
        ("/video/missing", 404, b""),
        ("/video/md-0362/", 200, b"<h1>MD-0362 Sample</h1>"),
    ]));
    assert_eq!(engine.scrape(&config, "MD-0362").unwrap().unwrap().title, "MD-0362 Sample");
    assert_eq!(recorded_requests(&engine).len(), 4);
    let challenge = Engine::new(MockTransport::get(vec![
        ("/search/", 200, b"<title>Just a moment</title><h1>MD0362</h1>"),
    ]));
    assert!(challenge.scrape(&config, "MD-0362").is_err());
}

#[test]
fn dashboard_configuration_page_uses_grouped_form_and_never_exposes_legacy_secret() {
    let page = include_str!("../web/javauto-organizer.html");
    for group in ["基础", "来源", "翻译", "MetaTube", "海报角标"] {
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
    assert!(page.contains("id=\"OpenAIToken\" type=\"password\" autocomplete=\"new-password\""));
    assert!(page.contains("id=\"OpenAIClear\" type=\"checkbox\""));
    assert!(page.contains("saved.OpenAICredentialId = '';"));
    assert!(page.contains("function readNumber(node, fallback, minimum, maximum, integer, label)"));
    assert!(page.contains("function readSourceBaseUrl(node, name)"));
    assert!(page.contains("readNumber(node, defaults[key], 0, 256, true, '水印边距')"));
    assert!(page.contains("id=\"WatermarkMarginPixels\" type=\"number\" min=\"0\" max=\"256\""));
    assert!(!page.contains("id=\"WatermarkMarginPixels\" type=\"number\" min=\"0\" max=\"512\""));
    assert!(page.contains("id=\"MetaTubeToken\" type=\"password\" autocomplete=\"new-password\""));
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
    assert_eq!(config.openai_credential_id, "", "OpenAI must be anonymous until a token is configured");
    assert_eq!(defaults["OpenAIBaseUrl"].as_str(), Some(config.openai_base_url.as_str()));
    assert_eq!(defaults["OpenAIModel"].as_str(), Some(config.openai_model.as_str()));
    assert_eq!(defaults["GoogleTranslateFallback"], config.google_translate_fallback);
    assert_eq!(defaults["GoogleTranslateBaseUrl"].as_str(), Some(config.google_translate_base_url.as_str()));
    assert_eq!(defaults["MetaTubeEnabled"], config.metatube_enabled);
    assert_eq!(defaults["MetaTubeBaseUrl"].as_str(), Some(config.metatube_base_url.as_str()));
    assert_eq!(defaults["MetaTubeCredentialId"].as_str(), Some(config.metatube_credential_id.as_str()));
    assert_eq!(config.metatube_credential_id, "", "MetaTube must be anonymous until a token is configured");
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
    assert_eq!(schema["properties"]["OpenAICredentialId"]["enum"], serde_json::json!(["", "openai", "openai-custom"]));
    assert_eq!(schema["properties"]["OpenAIBaseUrl"]["type"], "string");
    assert_eq!(schema["properties"]["GoogleTranslateBaseUrl"]["type"], "string");
    assert_eq!(schema["properties"]["MetaTubeBaseUrl"]["type"], "string");
    assert_eq!(schema["properties"]["MetaTubeCredentialId"]["enum"], serde_json::json!(["", "metatube", "metatube-custom"]));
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
            "javdb" => serde_json::json!(["", "javdb", "javdb_www", "javdb_cookie", "javdb_www_cookie", null]),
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
