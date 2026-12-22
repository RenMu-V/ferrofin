use crate::{badges, item_number, migrate_config_json, watermark_spec, CatalogMetadata, Config, Engine, Response, Transport, WatermarkMode};

wit_bindgen::generate!({
    path: "wit/ferrofin-plugin-v0.6.wit",
    world: "metadata-provider-v2-video-artwork",
});

use ferrofin::plugin::http;
use ferrofin::plugin::metadata_v2::*;

struct HostTransport;

impl Transport for HostTransport {
    fn proxy_configured(&self, url: &str) -> bool {
        http::proxy_configured(url)
    }

    fn post_form(&self, url: &str, credential_id: Option<&str>, body: &[u8]) -> Result<Response, String> {
        let body_form = std::str::from_utf8(body).map_err(|_| "form request body is not UTF-8".to_owned())?;
        let response = http::post_form(url, credential_id, body_form)?;
        Ok(Response { status: response.status, body: response.body })
    }

    fn get(&self, url: &str, credential_id: Option<&str>) -> Result<Response, String> {
        let response = http::get(url, credential_id)?;
        Ok(Response { status: response.status, body: response.body })
    }

    fn post_json(&self, url: &str, credential_id: Option<&str>, body: &[u8]) -> Result<Response, String> {
        let body_json = std::str::from_utf8(body).map_err(|_| "JSON request body is not UTF-8".to_owned())?;
        let response = http::post_json(url, credential_id, body_json)?;
        Ok(Response { status: response.status, body: response.body })
    }
}

struct JavautoOrganizer;

impl Guest for JavautoOrganizer {
    fn descriptor() -> PluginDescriptor {
        PluginDescriptor {
            id: "01cc53ec-c415-4108-bbd4-a684a9801a32".into(),
            name: "JavautoOrganizer".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            description: "JAV metadata, artwork candidates, translation and watermark plans".into(),
        }
    }

    fn default_config() -> String {
        r#"{"Enabled":true,"TranslateEnabled":true,"OpenAICredentialId":"","OpenAIBaseUrl":"","OpenAIModel":"gpt-4o-mini","GoogleTranslateFallback":true,"GoogleTranslateBaseUrl":"https://translate.googleapis.com/translate_a/single","MetaTubeEnabled":false,"MetaTubeBaseUrl":"https://metatube","MetaTubeCredentialId":"","MetaTubeProviderFilter":"","MetaTubePreferredProvider":"","WatermarkEnabled":true,"WatermarkMode":"automatic","WatermarkText":"无码","WatermarkThumb":true,"WatermarkCrackModel":true,"WatermarkBadgeTypes":["subtitle","leak","cracked","uncensored","4k","8k"],"WatermarkStyle":"pill_row","WatermarkFont":"rounded","WatermarkCustomGlyphs":"","WatermarkPosition":"top-left","WatermarkOpacity":0.85,"WatermarkMarginPixels":12,"SourceConfigs":{}}"#.into()
    }

    fn config_pages() -> Vec<ConfigPage> {
        vec![ConfigPage {
            name: "javauto-organizer.html".into(),
            content: include_str!("../web/javauto-organizer.html")
                .replace("var additionalSources = [];", &format!("var additionalSources = {};", crate::catalogs::CATALOGS))
                .replace("/* badge-preview */", include_str!("../web/badge-preview.js"))
                .replace("/* badge-layout */ null", badges::LAYOUT)
                .replace("/* badge-fonts */ null", badges::FONTS)
                .into_bytes(),
            enable_in_main_menu: false,
        }]
    }

    fn provider_info() -> Option<ProviderInfo> {
        Some(ProviderInfo { name: "JavautoOrganizer".into(), supported_kinds: vec!["Movie".into(), "Video".into()] })
    }

    fn capabilities() -> CapabilityDeclaration {
        CapabilityDeclaration {
            required: vec![
                "metadata.identify.v1".into(),
                "metadata.search.v1".into(),
                "metadata.lookup.v2".into(),
                "artwork.remote-candidates.v2".into(),
                "artwork.processing.v1".into(),
                "config.schema.v1".into(),
                "config.migration.v1".into(),
                "config.pages.v1".into(),
                "http.origin-credentials.v1".into(),
                "http.post-form.v1".into(),
                "http.source-proxy.v1".into(),
            ],
            optional: vec!["http.post-json.v1".into()],
            http_origins: crate::origin_grants().map(|(origin, ids)| HttpOriginGrant {
                origin: origin.into(),
                credential_ids: ids.iter().map(|id| (*id).to_owned()).collect(),
            }).collect(),
        }
    }

    fn config_schema() -> ConfigSchema {
        let mut schema: serde_json::Value = serde_json::from_str(r#"{
                "type":"object","additionalProperties":true,
                "properties":{
                    "Enabled":{"type":"boolean"},
                    "TranslateEnabled":{"type":"boolean"},
                    "OpenAICredentialId":{"enum":["","openai","openai-custom"]},
                    "OpenAIBaseUrl":{"type":"string"},
                    "OpenAIModel":{"type":"string","maxLength":128},
                    "GoogleTranslateFallback":{"type":"boolean"},
                    "GoogleTranslateBaseUrl":{"type":"string"},
                    "MetaTubeEnabled":{"type":"boolean"},
                    "MetaTubeBaseUrl":{"type":"string"},
                    "MetaTubeCredentialId":{"enum":["","metatube","metatube-custom"]},
                    "MetaTubeProviderFilter":{"type":"string","maxLength":512},
                    "MetaTubePreferredProvider":{"type":"string","maxLength":64,"pattern":"^[a-zA-Z0-9_-]*$"},
                    "WatermarkEnabled":{"type":"boolean"},
                    "WatermarkMode":{"enum":["automatic","text",null]},
                    "WatermarkText":{"type":"string","maxLength":64},
                    "WatermarkThumb":{"type":"boolean"},
                    "WatermarkCrackModel":{"type":"boolean"},
                    "WatermarkBadgeTypes":{"type":"array","maxItems":6,"uniqueItems":true,"items":{"enum":["subtitle","leak","cracked","uncensored","4k","8k"]}},
                    "WatermarkStyle":{"enum":["pill_row","glass","ribbon","capsule","gold","cute_glass"]},
                    "WatermarkFont":{"enum":["rounded","heavy","serif","sans","gothic","custom"]},
                    "WatermarkCustomGlyphs":{"type":"string","maxLength":40000},
                    "WatermarkPosition":{"enum":["top-left","top-right","bottom-left","bottom-right","center"]},
                    "WatermarkOpacity":{"type":"number","minimum":0,"maximum":1},
                    "WatermarkMarginPixels":{"type":"integer","minimum":0,"maximum":256},
                    "SourceConfigs":{"type":"object","additionalProperties":true,"properties":{
                        "javbus":{"type":"object","additionalProperties":true,"properties":{
                            "Enabled":{"type":["boolean","null"]},
                            "CredentialId":{"enum":["","javbus","javbus_alt",null]},
                            "BaseUrl":{"type":["string","null"]},
                            "Retries":{"type":["integer","null"],"minimum":0,"maximum":3}
                        }},
                        "javdb":{"type":"object","additionalProperties":true,"properties":{
                            "Enabled":{"type":["boolean","null"]},
                            "CredentialId":{"enum":["","javdb","javdb_www","javdb_cookie","javdb_www_cookie",null]},
                            "BaseUrl":{"type":["string","null"]},
                            "Retries":{"type":["integer","null"],"minimum":0,"maximum":3}
                        }},
                        "r18dev":{"type":"object","additionalProperties":true,"properties":{
                            "Enabled":{"type":["boolean","null"]},
                            "CredentialId":{"enum":["","r18dev",null]},
                            "BaseUrl":{"type":["string","null"]},
                            "Retries":{"type":["integer","null"],"minimum":0,"maximum":3}
                        }},
                        "jav321":{"type":"object","additionalProperties":true,"properties":{
                            "Enabled":{"type":["boolean","null"]},
                            "BaseUrl":{"type":["string","null"]},
                            "Retries":{"type":["integer","null"],"minimum":0,"maximum":3}
                        }},
                        "7mmtv":{"type":"object","additionalProperties":true,"properties":{
                            "Enabled":{"type":["boolean","null"]},
                            "BaseUrl":{"type":["string","null"]},
                            "Retries":{"type":["integer","null"],"minimum":0,"maximum":3}
                        }},
                        "dmm":{"type":"object","additionalProperties":true,"properties":{
                            "Enabled":{"type":["boolean","null"]},
                            "BaseUrl":{"type":["string","null"]},
                            "Retries":{"type":["integer","null"],"minimum":0,"maximum":3}
                        }}
                    }}
                }
            }"#).expect("bundled configuration schema");
        let properties = &mut schema["properties"]["SourceConfigs"]["properties"];
        for site in crate::catalogs::sources() {
            let mut fields = properties["jav321"].clone();
            let mut ids = vec![Some(""), None];
            if let Some(id) = site.credential { ids.push(Some(id)); }
            fields["properties"]["CredentialId"] = serde_json::json!({"enum": ids});
            properties[site.id] = fields;
        }
        ConfigSchema { version: 2, json_schema: schema.to_string() }
    }

    fn migrate_config(from_version: u32, config_json: String) -> Result<String, String> {
        migrate_config_json(from_version, &config_json)
    }

    fn identify(context: LookupContext, config_json: String) -> Result<Vec<SearchResult>, String> {
        let config = load_config(&config_json)?;
        if !config.enabled { return Ok(Vec::new()); }
        let Some(number) = number_from_context(&context) else { return Ok(Vec::new()); };
        let Some(metadata) = Engine::new(HostTransport).scrape(&config, &number)? else { return Ok(Vec::new()); };
        Ok(vec![to_search_result(&number, &metadata)])
    }

    fn search(request: SearchRequest, config_json: String) -> Result<Vec<SearchResult>, String> {
        if !matches!(request.item_kind.as_str(), "Movie" | "Video") {
            return Ok(Vec::new());
        }
        let provider_ids = request.provider_ids.iter().map(|id| (id.provider.clone(), id.id.clone())).collect::<Vec<_>>();
        let Some(number) = item_number(request.title.as_deref().unwrap_or_default(), None, &provider_ids) else {
            return Ok(Vec::new());
        };
        let config = load_config(&config_json)?;
        if !config.enabled { return Ok(Vec::new()); }
        let Some(metadata) = Engine::new(HostTransport).scrape(&config, &number)? else { return Ok(Vec::new()); };
        Ok(vec![to_search_result(&number, &metadata)])
    }

    fn metadata_lookup_v2(context: LookupContext, config_json: String) -> Result<Option<MetadataResult>, String> {
        if !matches!(context.item_kind.as_str(), "Movie" | "Video") {
            return Ok(None);
        }
        let Some(number) = number_from_context(&context) else { return Ok(None); };
        let config = load_config(&config_json)?;
        if !config.enabled { return Ok(None); }
        let Some(mut metadata) = Engine::new(HostTransport).scrape(&config, &number)? else { return Ok(None); };
        if !metadata.has_descriptive_metadata() {
            return Ok(None);
        }
        let outcome = Engine::new(HostTransport).translate(&config, &mut metadata);
        let language = crate::result_language(&metadata, &outcome).or(context.library.preferred_language);
        Ok(Some(to_metadata_result(&number, metadata, language)))
    }

    fn artwork_candidates_v2(context: LookupContext, wanted: Vec<String>, config_json: String) -> Result<Vec<ArtworkCandidate>, String> {
        Self::artwork_candidates_with_video(context, wanted, config_json, None)
    }

    fn artwork_candidates_with_video(
        context: LookupContext,
        wanted: Vec<String>,
        config_json: String,
        video_dimensions: Option<(u32, u32)>,
    ) -> Result<Vec<ArtworkCandidate>, String> {
        if !matches!(context.item_kind.as_str(), "Movie" | "Video") {
            return Ok(Vec::new());
        }
        let Some(number) = number_from_context(&context) else { return Ok(Vec::new()); };
        let config = load_config(&config_json)?;
        if !config.enabled { return Ok(Vec::new()); }
        let Some(metadata) = Engine::new(HostTransport).scrape(&config, &number)? else { return Ok(Vec::new()); };
        let wants_primary = wanted.is_empty() || wanted.iter().any(|kind| kind.eq_ignore_ascii_case("Primary"));
        let wants_thumb = wanted.is_empty() || wanted.iter().any(|kind| kind.eq_ignore_ascii_case("Thumb"));
        let watermark = artwork_watermark(
            &config,
            context.filename.as_deref().unwrap_or_default(),
            &number,
            video_dimensions,
        );
        let mut candidates = Vec::new();
        if wants_primary {
            let urls = crate::expand_artwork_candidates(&metadata.poster_url, &metadata.poster_candidates);
            for (index, url) in urls.into_iter().enumerate() {
                candidates.push(ArtworkCandidate {
                    id: if index == 0 { format!("{number}:primary") } else { format!("{number}:primary:{index}") },
                    kind: ImageKind::Primary, url,
                    thumbnail_url: (!metadata.thumb_url.is_empty()).then_some(metadata.thumb_url.clone()),
                    width: None, height: None, language: Some("zh-CN".into()),
                    community_rating: None, vote_count: None, processing: image_processing(ImageFit::RightCrop, watermark.clone()),
                });
            }
        }
        if wants_thumb {
            let (source, extras) = if metadata.thumb_url.is_empty() {
                (&metadata.poster_url, &metadata.poster_candidates)
            } else {
                (&metadata.thumb_url, &metadata.thumb_candidates)
            };
            let thumb_watermark = watermark.filter(|_| config.watermark_thumb);
            let urls = crate::expand_artwork_candidates(source, extras);
            for (index, url) in urls.into_iter().enumerate() {
                candidates.push(ArtworkCandidate {
                    id: if index == 0 { format!("{number}:thumb") } else { format!("{number}:thumb:{index}") },
                    kind: ImageKind::Thumb, url,
                    thumbnail_url: None, width: None, height: None, language: Some("zh-CN".into()),
                    community_rating: None, vote_count: None,
                    processing: image_processing(ImageFit::Contain, thumb_watermark.clone()),
                });
            }
        }
        Ok(candidates)
    }
}

fn load_config(config_json: &str) -> Result<Config, String> {
    if config_json.len() > 256 * 1024 {
        return Err("plugin configuration exceeds its size limit".into());
    }
    serde_json::from_str(config_json).map_err(|_| "invalid JavautoOrganizer configuration".into())
}

fn number_from_context(context: &LookupContext) -> Option<String> {
    let ids = context.provider_ids.iter().map(|id| (id.provider.clone(), id.id.clone())).collect::<Vec<_>>();
    item_number(context.title.as_deref().unwrap_or_default(), context.filename.as_deref(), &ids)
}

fn to_provider_ids(metadata: &CatalogMetadata, number: &str) -> Vec<ProviderId> {
    let mut ids = vec![ProviderId { provider: "JavautoOrganizer".into(), id: number.into() }];
    for (provider, id) in &metadata.external_ids {
        if !ids.iter().any(|item| item.provider == *provider && item.id == *id) {
            ids.push(ProviderId { provider: provider.clone(), id: id.clone() });
        }
    }
    ids
}

fn to_search_result(number: &str, metadata: &CatalogMetadata) -> SearchResult {
    SearchResult {
        title: crate::title_with_number(number, &metadata.title),
        original_title: (!metadata.original_title.is_empty()).then_some(metadata.original_title.clone()),
        sort_title: None,
        year: metadata.release_date.get(..4).and_then(|year| year.parse().ok()),
        premiere_date: (!metadata.release_date.is_empty()).then_some(metadata.release_date.clone()),
        provider_ids: to_provider_ids(metadata, number),
        result_language: metadata.source_language.clone(),
        overview: (!metadata.overview.is_empty()).then_some(metadata.overview.clone()),
        image_url: crate::expand_artwork_candidates(&metadata.poster_url, &metadata.poster_candidates).into_iter().next(),
    }
}

fn to_metadata_result(number: &str, metadata: CatalogMetadata, language: Option<String>) -> MetadataResult {
    let provider_ids = to_provider_ids(&metadata, number);
    MetadataResult {
        title: Some(crate::title_with_number(number, &metadata.title)),
        original_title: (!metadata.original_title.is_empty()).then_some(metadata.original_title),
        sort_title: None,
        premiere_date: (!metadata.release_date.is_empty()).then_some(metadata.release_date.clone()),
        result_language: language.or_else(|| Some("zh-CN".into())),
        people: metadata.actors.into_iter().map(|person| Person {
            name: person.name, kind: PersonKind::Actor, role: Some(person.role),
            provider_ids: vec![],
        }).collect(),
        overview: (!metadata.overview.is_empty()).then_some(metadata.overview),
        production_year: metadata.release_date.get(..4).and_then(|year| year.parse().ok()),
        community_rating: None,
        genres: metadata.genres,
        provider_ids,
        tagline: None,
        studios: (!metadata.studio.is_empty()).then_some(metadata.studio).into_iter().collect(),
        tags: (!metadata.series.is_empty()).then_some(metadata.series).into_iter().collect(),
        official_rating: None,
        end_date: None,
    }
}

fn artwork_watermark(
    config: &Config,
    filename: &str,
    number: &str,
    video_dimensions: Option<(u32, u32)>,
) -> Option<Watermark> {
    let spec = watermark_spec(config)?;
    let (text, rgba_overlay) = match config.effective_watermark_mode() {
        WatermarkMode::Text => {
            let text = spec.text.trim();
            if text.is_empty() || text.len() > 64 || text.chars().any(char::is_control) {
                return None;
            }
            (text.to_owned(), None)
        }
        WatermarkMode::Automatic => {
            let badges = badges::detect(
                filename,
                number,
                video_dimensions,
                config.watermark_crack_model,
                &config.watermark_badge_types,
            );
            let (width, height, pixels) = badges::render(
                &badges, config.watermark_style, spec.position, &config.watermark_font, &config.watermark_custom_glyphs,
            )?;
            (String::new(), Some(RgbaOverlay { width, height, pixels }))
        }
    };
    Some(Watermark {
        text,
        rgba_overlay,
        position: match spec.position {
            crate::WatermarkPosition::TopRight => WatermarkPosition::TopRight,
            crate::WatermarkPosition::BottomLeft => WatermarkPosition::BottomLeft,
            crate::WatermarkPosition::BottomRight => WatermarkPosition::BottomRight,
            crate::WatermarkPosition::Center => WatermarkPosition::Center,
            crate::WatermarkPosition::TopLeft => WatermarkPosition::TopLeft,
        },
        opacity: spec.opacity,
        margin_pixels: spec.margin_pixels,
    })
}

fn image_processing(fit: ImageFit, watermark: Option<Watermark>) -> Option<ImageProcessingPlan> {
    Some(ImageProcessingPlan {
        max_width: Some(1600),
        max_height: Some(2400),
        fit,
        watermark,
    })
}

export!(JavautoOrganizer);
