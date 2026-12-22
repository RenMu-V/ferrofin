#![allow(clippy::module_name_repetitions)]

use regex::Regex;
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::OnceLock;
use url::Url;

#[cfg_attr(not(any(test, target_arch = "wasm32")), allow(dead_code))]
mod badges;
mod catalogs;
mod sources;

pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_TEXT_BYTES: usize = 16 * 1024;
pub const MAX_LIST_ITEMS: usize = 100;
pub const REQUIRED_FEATURES: &[&str] = &[
    "metadata.lookup.v2",
    "metadata.identify.v1",
    "metadata.search.v1",
    "artwork.remote-candidates.v2",
    "artwork.processing.v1",
    "config.schema.v1",
    "config.migration.v1",
    "config.pages.v1",
    "http.origin-credentials.v1",
    "http.post-json.v1",
    "http.post-form.v1",
    "http.source-proxy.v1",
];

// A credential id is a global capability name, not a per-source alias. Keep
// every id on exactly one canonical origin; requests select from this table
// again using their current URL, never just the configured source name.
pub(crate) const HTTP_ORIGIN_GRANTS: &[(&str, &[&str])] = &[
    ("https://www.javbus.com", &["javbus"]),
    ("https://javbus.com", &["javbus_alt"]),
    ("https://javdb.com", &["javdb", "javdb_cookie"]),
    ("https://www.javdb.com", &["javdb_www", "javdb_www_cookie"]),
    ("https://r18.dev", &["r18dev"]),
    ("https://api.openai.com", &["openai"]),
    ("https://metatube", &["metatube"]),
    ("https://pics.dmm.co.jp", &[]),
    ("https://c0.jdbstatic.com", &[]),
    ("https://translate.googleapis.com", &[]),
    ("https://www.jav321.com", &[]),
    ("https://7mmtv.sx", &[]),
    ("https://7tv066.com", &[]),
    ("https://api.video.dmm.co.jp", &[]),
];

const ARTWORK_ORIGINS: &[&str] = &[
    "https://cdn.theporndb.net",
    "https://thumb.theporndb.net",
    "https://images.theporndb.net",
    "https://p.dmm.co.jp",
    "https://awsimgsrc.dmm.co.jp",
    "https://img.madouqu.com",
    "https://md.hm1225.cyou",
    "https://r2.xchina.download",
    "https://d.surrit.com",
    "https://image.mgstage.com",
    "https://image01.mgstage.com",
    "https://contents-thumbnail2.fc2.com",
    "https://contents-thumbnail.fc2.com",
    "https://img.hbox.jp",
    "https://img.airav.io",
    "https://img.airav.cc",
    "https://img.avmoo.shop",
    "https://img.avsox.shop",
    "https://file.netcdn.space",
    "https://fmtu.sl2025p.com",
    "https://n3.1024cdn.sx",
    "https://n3.1025cdn.sx",
    "https://n3.1026cdn.sx",
    "https://n3.1027cdn.sx",
];

fn origin_grants() -> impl Iterator<Item = (&'static str, &'static [&'static str])> {
    HTTP_ORIGIN_GRANTS.iter().copied()
        .chain(catalogs::sources().iter().map(|source| (source.origin(), source.credential.as_slice())))
        .chain(ARTWORK_ORIGINS.iter().map(|origin| (*origin, &[][..])))
}

const LEGACY_IMAGES: &[&str] = &[
    "javbus.com", "www.javbus.com", "javdb.com", "www.javdb.com",
    "pics.dmm.co.jp", "c0.jdbstatic.com", "metatube",
];

const JAVBUS: &str = "https://www.javbus.com";
const JAVDB: &str = "https://javdb.com";
const R18DEV: &str = "https://r18.dev";
const METATUBE: &str = "https://metatube";
const GOOGLE_TRANSLATE: &str = "https://translate.googleapis.com/translate_a/single";

pub fn required_features() -> Vec<String> {
    REQUIRED_FEATURES.iter().map(|feature| (*feature).to_owned()).collect()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    #[serde(alias = "Enabled")]
    pub enabled: bool,
    #[serde(alias = "TranslateEnabled")]
    pub translate_enabled: bool,
    #[serde(alias = "OpenAICredentialId")]
    pub openai_credential_id: String,
    #[serde(alias = "OpenAIBaseUrl")]
    pub openai_base_url: String,
    #[serde(alias = "OpenAIModel")]
    pub openai_model: String,
    #[serde(alias = "GoogleTranslateFallback")]
    pub google_translate_fallback: bool,
    #[serde(alias = "GoogleTranslateBaseUrl")]
    pub google_translate_base_url: String,
    #[serde(alias = "MetaTubeEnabled")]
    pub metatube_enabled: bool,
    #[serde(alias = "MetaTubeBaseUrl")]
    pub metatube_base_url: String,
    #[serde(alias = "MetaTubeCredentialId")]
    pub metatube_credential_id: String,
    #[serde(alias = "MetaTubeProviderFilter")]
    pub metatube_provider_filter: String,
    #[serde(alias = "MetaTubePreferredProvider")]
    pub metatube_preferred_provider: String,
    #[serde(alias = "WatermarkEnabled")]
    pub watermark_enabled: bool,
    #[serde(alias = "WatermarkMode")]
    pub watermark_mode: Option<WatermarkMode>,
    #[serde(alias = "WatermarkThumb")]
    pub watermark_thumb: bool,
    #[serde(alias = "WatermarkCrackModel")]
    pub watermark_crack_model: bool,
    #[serde(alias = "WatermarkBadgeTypes")]
    pub watermark_badge_types: Vec<badges::Kind>,
    #[serde(alias = "WatermarkStyle")]
    pub watermark_style: badges::Style,
    #[serde(alias = "WatermarkFont")]
    pub watermark_font: String,
    #[serde(alias = "WatermarkCustomGlyphs")]
    pub watermark_custom_glyphs: String,
    #[serde(alias = "WatermarkText")]
    pub watermark_text: String,
    #[serde(alias = "WatermarkPosition")]
    pub watermark_position: String,
    #[serde(alias = "WatermarkOpacity")]
    pub watermark_opacity: f32,
    #[serde(alias = "WatermarkMarginPixels")]
    pub watermark_margin_pixels: u32,
    #[serde(alias = "SourceConfigs")]
    pub source_configs: std::collections::BTreeMap<String, SourceConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true, translate_enabled: true, openai_credential_id: String::new(),
            openai_base_url: String::new(), openai_model: "gpt-4o-mini".into(),
            google_translate_fallback: true,
            google_translate_base_url: GOOGLE_TRANSLATE.into(), metatube_enabled: false,
            metatube_base_url: METATUBE.into(), metatube_credential_id: String::new(),
            metatube_provider_filter: String::new(), metatube_preferred_provider: String::new(),
            watermark_enabled: true,
            watermark_mode: None,
            watermark_thumb: true,
            watermark_crack_model: true,
            watermark_badge_types: badges::Kind::ALL.to_vec(),
            watermark_style: badges::Style::default(),
            watermark_font: "rounded".into(),
            watermark_custom_glyphs: String::new(),
            watermark_text: "无码".into(), watermark_position: "top-left".into(),
            watermark_opacity: 0.85, watermark_margin_pixels: 12,
            source_configs: std::collections::BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct SourceConfig {
    #[serde(alias = "Enabled")]
    pub enabled: Option<bool>,
    #[serde(alias = "CredentialId")]
    pub credential_id: Option<String>,
    #[serde(alias = "BaseUrl")]
    pub base_url: Option<String>,
    #[serde(alias = "Retries")]
    pub retries: Option<usize>,
}

#[derive(Default)]
struct SourceCredential {
    id: Option<String>,
    diagnostic: Option<String>,
}

fn credentials_for_origin(url: &Url) -> &'static [&'static str] {
    let origin = url.origin().ascii_serialization();
    origin_grants()
        .find(|(candidate, _)| *candidate == origin.as_str())
        .map_or(&[], |(_, ids)| ids)
}

impl Config {
    fn source(&self, name: &str) -> SourceConfig {
        self.source_configs.iter().find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.clone()).unwrap_or_default()
    }
    fn source_enabled(&self, name: &str) -> bool {
        let source = self.source(name);
        if name == "theporndb" && source.credential_id.as_deref() != Some("theporndb") {
            return false;
        }
        source.enabled.unwrap_or(matches!(name, "javdb" | "javbus" | "jav321" | "r18dev" | "7mmtv" | "theporndb"))
    }
    fn source_base(&self, name: &str) -> Option<String> {
        let (default, hosts) = match name {
            "javbus" => (JAVBUS, ["javbus.com", "www.javbus.com"]),
            "javdb" => (JAVDB, ["javdb.com", "www.javdb.com"]),
            "r18dev" => (R18DEV, ["r18.dev", "r18.dev"]),
            "jav321" => ("https://www.jav321.com", ["www.jav321.com", "www.jav321.com"]),
            "7mmtv" => ("https://7mmtv.sx", ["7mmtv.sx", "7tv066.com"]),
            "dmm" => ("https://api.video.dmm.co.jp", ["api.video.dmm.co.jp", "api.video.dmm.co.jp"]),
            _ => {
                let source = catalogs::find(name)?;
                let host = source.origin().strip_prefix("https://")?;
                (source.base, [host, host])
            }
        };
        let value = self.source(name).base_url.filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| default.into());
        let url = Url::parse(&value).ok()?;
        if url.scheme() != "https" || url.port().is_some() || !url.host_str().is_some_and(|value| hosts.contains(&value))
            || !url.username().is_empty() || url.password().is_some()
            || url.query().is_some() || url.fragment().is_some() { return None; }
        Some(value.trim_end_matches('/').to_owned())
    }
    fn source_credential(&self, name: &str, url: &Url) -> SourceCredential {
        let configured = self.source(name).credential_id.unwrap_or_default();
        if configured.is_empty() {
            return SourceCredential::default();
        }
        let origin = url.origin().ascii_serialization();
        let granted = credentials_for_origin(url);
        if granted.contains(&configured.as_str()) {
            return SourceCredential { id: Some(configured), diagnostic: None };
        }
        let diagnostic = granted.first().map_or_else(
            || format!("{name} has no credential grant for {origin}; using anonymous access"),
            |expected| format!(
                "{name} credential id does not match {origin}; configure `{expected}` with a \
                 matching private credential for authenticated access, or leave it empty; using \
                 anonymous access"
            ),
        );
        // In particular, a legacy `javbus` + `javbus.com` pair must not send
        // the www token to the apex host. The ID itself is not a secret, but
        // the diagnostic deliberately names only the expected non-secret ID.
        SourceCredential { id: None, diagnostic: Some(diagnostic) }
    }
    fn source_retries(&self, name: &str) -> usize {
        self.source(name).retries.unwrap_or(usize::from(matches!(name, "javbus" | "javdb" | "r18dev"))).min(3)
    }
    fn metatube_base(&self) -> Option<String> {
        let value = self.metatube_base_url.trim();
        if value.is_empty() { return Some(METATUBE.into()); }
        let (scheme, authority_and_path) = value.split_once("://")?;
        if !scheme.eq_ignore_ascii_case("https") { return None; }
        if authority_and_path.contains('\\') { return None; }
        let authority = authority_and_path.split(['/', '?', '#', '\\']).next()?;
        if authority.contains('@') { return None; }
        let raw_path = &authority_and_path[authority.len()..];
        let raw_path = raw_path.split(['?', '#']).next().unwrap_or_default();
        if !raw_path.is_empty() && !safe_service_path(raw_path) { return None; }
        let url = Url::parse(value).ok()?;
        if url.scheme() != "https"
            || !url.host_str().is_some_and(|host| !host.is_empty())
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !safe_service_path(url.path())
        {
            return None;
        }
        Some(url.as_str().trim_end_matches('/').to_owned())
    }
    fn metatube_credential(&self, base: &str) -> Option<&str> {
        let url = Url::parse(base).ok()?;
        let expected = if url.origin().ascii_serialization() == METATUBE {
            "metatube"
        } else {
            "metatube-custom"
        };
        (self.metatube_credential_id == expected).then_some(expected)
    }
}

fn safe_service_path(path: &str) -> bool {
    if !path.starts_with('/') || path.chars().any(char::is_control) || path.contains('\\') {
        return false;
    }
    let segments = path.split('/').skip(1).collect::<Vec<_>>();
    for (index, segment) in segments.iter().enumerate() {
        if segment.is_empty() && segments[index..].iter().any(|remaining| !remaining.is_empty()) {
            return false;
        }
        if *segment == "." || *segment == ".." {
            return false;
        }
        let lower = segment.to_ascii_lowercase();
        let decoded_dots = lower.replace("%2e", ".");
        if decoded_dots == "." || decoded_dots == ".." {
            return false;
        }
        if lower.contains("%2f") || lower.contains("%5c") {
            return false;
        }
        let bytes = lower.as_bytes();
        let mut index = 0;
        while index + 2 < bytes.len() {
            if bytes[index] == b'%' {
                if let (Some(high), Some(low)) = (hex_value(bytes[index + 1]), hex_value(bytes[index + 2])) {
                    let decoded = high * 16 + low;
                    if decoded < 0x20 || decoded == 0x7f {
                        return false;
                    }
                    index += 3;
                    continue;
                }
            }
            index += 1;
        }
    }
    true
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

pub fn migrate_config_json(from_version: u32, config_json: &str) -> Result<String, String> {
    if from_version > 2 {
        return Err("unsupported configuration version".into());
    }
    let mut value: serde_json::Value = serde_json::from_str(config_json)
        .map_err(|_| "invalid configuration JSON".to_owned())?;
    let object = value.as_object_mut()
        .ok_or_else(|| "configuration must be an object".to_owned())?;
    object.remove("OpenAIAPIKey");
    object.remove("openai_api_key");
    if !object.contains_key("OpenAICredentialId") && !object.contains_key("openai_credential_id") {
        object.insert("OpenAICredentialId".into(), "".into());
    }
    serde_json::to_string(&value).map_err(|_| "configuration serialization failed".into())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PersonRecord { pub name: String, pub role: String }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatermarkPosition {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WatermarkMode {
    Automatic,
    Text,
}

#[cfg(any(test, target_arch = "wasm32"))]
impl Config {
    fn effective_watermark_mode(&self) -> WatermarkMode {
        self.watermark_mode.unwrap_or_else(|| {
            if self.watermark_text == "无码" { WatermarkMode::Automatic } else { WatermarkMode::Text }
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WatermarkSpec {
    pub text: String,
    pub position: WatermarkPosition,
    pub opacity: f32,
    pub margin_pixels: u32,
}

pub fn watermark_spec(config: &Config) -> Option<WatermarkSpec> {
    if !config.watermark_enabled || config.watermark_opacity <= 0.0 {
        return None;
    }
    Some(WatermarkSpec {
        text: config.watermark_text.chars().take(64).collect(),
        position: match config.watermark_position.as_str() {
            "top-right" => WatermarkPosition::TopRight,
            "bottom-left" => WatermarkPosition::BottomLeft,
            "bottom-right" => WatermarkPosition::BottomRight,
            "center" => WatermarkPosition::Center,
            _ => WatermarkPosition::TopLeft,
        },
        opacity: config.watermark_opacity.clamp(0.0, 1.0),
        margin_pixels: config.watermark_margin_pixels.min(256),
    })
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CatalogMetadata {
    pub number: String, pub title: String, pub original_title: String, pub overview: String,
    pub release_date: String, pub studio: String, pub series: String, pub genres: Vec<String>,
    pub actors: Vec<PersonRecord>, pub external_ids: Vec<(String, String)>,
    pub poster_url: String, pub thumb_url: String, pub backdrop_url: String,
    pub preview_url: String, pub source_language: Option<String>,
    #[serde(default)]
    pub poster_candidates: Vec<String>,
    #[serde(default)]
    pub thumb_candidates: Vec<String>,
}

impl CatalogMetadata {
    fn record_artwork(&mut self) {
        if !self.poster_url.is_empty() {
            push_unique(&mut self.poster_candidates, self.poster_url.clone());
        }
        if !self.thumb_url.is_empty() {
            push_unique(&mut self.thumb_candidates, self.thumb_url.clone());
        }
    }
    fn merge(&mut self, other: Self) {
        self.record_artwork();
        if self.title.is_empty() { self.title = other.title; }
        if self.original_title.is_empty() { self.original_title = other.original_title; }
        if self.overview.is_empty() { self.overview = other.overview; }
        if self.release_date.is_empty() { self.release_date = other.release_date; }
        if self.studio.is_empty() { self.studio = other.studio; }
        if self.series.is_empty() { self.series = other.series; }
        if !other.poster_url.is_empty() {
            if self.poster_url.is_empty() { self.poster_url = other.poster_url.clone(); }
            push_unique(&mut self.poster_candidates, other.poster_url);
        }
        for url in other.poster_candidates { push_unique(&mut self.poster_candidates, url); }
        if !other.thumb_url.is_empty() {
            if self.thumb_url.is_empty() { self.thumb_url = other.thumb_url.clone(); }
            push_unique(&mut self.thumb_candidates, other.thumb_url);
        }
        for url in other.thumb_candidates { push_unique(&mut self.thumb_candidates, url); }
        if self.backdrop_url.is_empty() { self.backdrop_url = other.backdrop_url; }
        if self.preview_url.is_empty() { self.preview_url = other.preview_url; }
        if self.source_language.is_none() { self.source_language = other.source_language; }
        for genre in other.genres { push_unique(&mut self.genres, genre); }
        for actor in other.actors {
            if self.actors.len() < MAX_LIST_ITEMS && !self.actors.iter().any(|item| item.name == actor.name) { self.actors.push(actor); }
        }
        for id in other.external_ids {
            if !self.external_ids.iter().any(|item| item == &id) { self.external_ids.push(id); }
        }
    }
    fn needs_fallback(&self) -> bool {
        self.title.is_empty() || self.overview.is_empty() || self.poster_url.is_empty()
    }

    fn has_descriptive_metadata(&self) -> bool {
        !self.title.is_empty() || !self.overview.is_empty() || !self.studio.is_empty()
            || !self.series.is_empty() || !self.genres.is_empty() || !self.actors.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct Response { pub status: u16, pub body: Vec<u8> }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranslationOutcome {
    pub translated: bool,
    pub language: Option<String>,
}

impl TranslationOutcome {
    fn unchanged(metadata: &CatalogMetadata) -> Self {
        Self { translated: false, language: metadata.source_language.clone() }
    }
}

pub fn result_language(metadata: &CatalogMetadata, outcome: &TranslationOutcome) -> Option<String> {
    if outcome.translated {
        outcome.language.clone()
    } else {
        metadata.source_language.clone()
    }
}

pub trait Transport {
    fn get(&self, url: &str, credential_id: Option<&str>) -> Result<Response, String>;
    fn post_json(&self, url: &str, credential_id: Option<&str>, body: &[u8]) -> Result<Response, String>;
    fn post_form(&self, url: &str, credential_id: Option<&str>, body: &[u8]) -> Result<Response, String>;
    fn proxy_configured(&self, _url: &str) -> bool { false }
}

fn classify_transport_error(error: &str) -> &'static str {
    match error {
        "HTTP unavailable during plugin load" => "host HTTP unavailable",
        "undeclared HTTP origin" => "origin not active; check grants and restart the server",
        "missing credentials" => "private credentials missing",
        "credential store unavailable" | "invalid credential store" => "private credential store error",
        "credential origin mismatch" | "credential not granted for this origin" => "credential origin mismatch",
        "invalid bearer credential" => "invalid private credential",
        "host did not bind the expected private credential" => "host credential binding rejected",
        _ => "transport error",
    }
}

pub fn extract_number(value: &str) -> Option<String> {
    static CARIB: OnceLock<Regex> = OnceLock::new();
    let carib = CARIB.get_or_init(|| Regex::new(r"(?:^|[^A-Za-z0-9])((?:0[1-9]|1[0-2])(?:0[1-9]|[12][0-9]|3[01])[0-9]{2})-([0-9]{3})(?:[^0-9]|$)").unwrap());
    if let Some(captures) = carib.captures(value) { return Some(format!("{}-{}", &captures[1], &captures[2])); }
    static FC2: OnceLock<Regex> = OnceLock::new();
    static STANDARD: OnceLock<Regex> = OnceLock::new();
    let fc2 = FC2.get_or_init(|| Regex::new(r"(?i)(?:^|[^A-Z0-9])FC2[-_ ]*(?:PPV[-_ ]*)?(\d{3,8})(?:[^0-9]|$)").unwrap());
    if let Some(captures) = fc2.captures(value) { return Some(format!("FC2-PPV-{}", &captures[1])); }
    let standard = STANDARD.get_or_init(|| Regex::new(r"(?i)(?:^|[^A-Z0-9])([A-Z]{2,8}|\d{1,4}[A-Z]{2,8})[-_ ]?(\d{2,6})(?:[^0-9]|$)").unwrap());
    for captures in standard.captures_iter(value) {
        let prefix = captures[1].to_ascii_uppercase();
        if ["X264", "X265", "H264", "H265", "MPEG", "HEVC", "XVID", "DIVX", "FLAC", "AC3", "DTS", "AAC", "MP3", "MP4", "MKV", "AVI", "WMV", "MOV", "ISO", "DVD", "BD", "WEB", "UHD", "HDR", "SDR", "FPS", "BIT", "CH", "EP", "SP", "CD", "DISC", "PART", "VER", "WIN", "MAC", "IOS", "RGB", "YUV", "AVC"].contains(&prefix.as_str()) { continue; }
        return Some(format!("{prefix}-{}", &captures[2]));
    }
    None
}

pub(crate) fn title_with_number(number: &str, title: &str) -> String {
    let title = title.trim();
    let first_word = title.split_whitespace().next().unwrap_or_default();
    if extract_number(first_word).as_deref() == Some(number) {
        title.to_owned()
    } else if title.is_empty() {
        number.to_owned()
    } else {
        format!("{number} {title}")
    }
}

fn r18_cid_candidates(number: &str) -> Vec<String> {
    let Some((prefix, digits)) = number.rsplit_once('-') else { return vec![number.to_ascii_lowercase().replace('-', "")]; };
    if prefix.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) { return Vec::new(); }
    let mut candidates = Vec::new();
    for value in [
        format!("{}{}", prefix.to_ascii_lowercase(), format_args!("{digits:0>5}")),
        format!("1{}{}", prefix.to_ascii_lowercase(), format_args!("{digits:0>5}")),
        format!("118{}{}", prefix.to_ascii_lowercase(), format_args!("{digits:0>5}")),
        format!("{}{}", prefix.to_ascii_lowercase(), format_args!("{digits:0>3}")),
        format!("1{}{}", prefix.to_ascii_lowercase(), digits),
        format!("118{}{}", prefix.to_ascii_lowercase(), digits),
        format!("{}{}", prefix.to_ascii_lowercase(), digits),
        format!("{}00{}", prefix.to_ascii_lowercase(), digits),
    ] {
        if !candidates.contains(&value) { candidates.push(value); }
    }
    candidates
}

pub fn item_number(name: &str, filename: Option<&str>, provider_ids: &[(String, String)]) -> Option<String> {
    filename.and_then(extract_number).or_else(|| extract_number(name)).or_else(|| provider_ids.iter().find_map(|(provider, id)| {
        if provider.eq_ignore_ascii_case("JavautoOrganizer") { return extract_number(id); }
        if provider.eq_ignore_ascii_case("MetaTube") { return extract_number(id.split(':').nth(1).unwrap_or(id)); }
        None
    }))
}

pub struct Engine<T> { transport: T }

impl<T: Transport> Engine<T> {
    pub fn new(transport: T) -> Self { Self { transport } }
    pub fn scrape(&self, config: &Config, number: &str) -> Result<Option<CatalogMetadata>, String> {
        if extract_number(number).as_deref() != Some(number) { return Ok(None); }
        let mut merged: Option<CatalogMetadata> = None;
        let mut failures = Vec::new();
        let primary = ["javdb", "r18dev", "javbus", "theporndb"];
        let fallback = ["jav321", "dmm", "7mmtv"].into_iter()
            .chain(catalogs::sources().iter().map(|site| site.id).filter(|id| *id != "theporndb"));
        for source in primary.into_iter().chain(fallback) {
            if !primary.contains(&source) && merged.as_ref().is_some_and(|current| !current.needs_fallback()) { break; }
            if !config.source_enabled(source) { continue; }
            if !catalogs::applicable(source, number) { continue; }
            match self.scrape_source(config, source, number) {
                Ok(Some(mut metadata)) => {
                    metadata.record_artwork();
                    if let Some(current) = &mut merged { current.merge(metadata); } else { merged = Some(metadata); }
                }
                Ok(None) => {},
                Err(error) => failures.push(format!("{source}:{error}")),
            }
        }
        let needs_fallback = merged.as_ref().is_none_or(CatalogMetadata::needs_fallback);
        if config.metatube_enabled && needs_fallback {
            match self.scrape_metatube(config, number) {
                Ok(Some(mut metadata)) => {
                    metadata.record_artwork();
                    if let Some(current) = &mut merged { current.merge(metadata); } else { merged = Some(metadata); }
                }
                Ok(None) => {},
                Err(error) => failures.push(format!("metatube:{error}")),
            }
        }
        if merged.is_some() { Ok(merged) } else if failures.is_empty() { Ok(None) } else { Err(format!("catalog sources failed ({})", failures.join(","))) }
    }
    fn scrape_source(&self, config: &Config, source: &str, number: &str) -> Result<Option<CatalogMetadata>, String> {
        let base = config.source_base(source).ok_or_else(|| format!("invalid {source} origin"))?;
        match source {
            "javbus" => self.scrape_javbus(config, &base, number),
            "javdb" => self.scrape_javdb(config, &base, number),
            "r18dev" => self.scrape_r18(config, &base, number),
            "jav321" => self.scrape_jav321(config, &base, number),
            "7mmtv" => self.scrape_7mmtv(config, &base, number),
            "dmm" => self.scrape_dmm(config, &base, number),
            _ => self.scrape_catalog(config, source, &base, number),
        }
    }
    fn fetch_source(&self, config: &Config, source: &str, url: &str) -> Result<Option<Response>, String> {
        let url = public_url(url).ok_or_else(|| format!("invalid {source} request URL"))?;
        let credential = config.source_credential(source, &url);
        let outcome = self.fetch_retry(
            url.as_str(),
            credential.id.as_deref(),
            config.source_retries(source),
        );
        match (outcome, credential.diagnostic) {
            (Err(error), Some(diagnostic)) => Err(format!("{error}; {diagnostic}")),
            (outcome, _) => outcome,
        }
    }
    fn fetch_retry(&self, url: &str, credential: Option<&str>, retries: usize) -> Result<Option<Response>, String> {
        self.fetch_retry_with(retries, || self.transport.get(url, credential))
    }
    fn fetch_retry_with(&self, retries: usize, send: impl Fn() -> Result<Response, String>) -> Result<Option<Response>, String> {
        for attempt in 0..=retries {
            let response = send().map_err(|error| classify_transport_error(&error).to_owned())?;
            if response.body.len() > MAX_RESPONSE_BYTES { return Err("response too large".into()); }
            if response.status == 404 { return Ok(None); }
            if (200..300).contains(&response.status) { return Ok(Some(response)); }
            if (response.status == 429 || response.status >= 500) && attempt < retries { continue; }
            return Err(format!("HTTP {}", response.status));
        }
        Err("retry limit reached".into())
    }
    fn scrape_r18(&self, config: &Config, base: &str, number: &str) -> Result<Option<CatalogMetadata>, String> {
        let response = self.fetch_source(config, "r18dev", &format!("{base}/videos/vod/movies/detail/-/dvd_id={number}/json"))?;
        let mut value = response
            .map(|response| serde_json::from_slice(&response.body).map_err(|_| "invalid JSON".to_owned()))
            .transpose()?
            .unwrap_or(Value::Null);
        if json_text(&value, &["title_ja", "title_en", "title"]).is_empty() {
            for cid in r18_cid_candidates(number) {
                let Some(candidate) = self.fetch_source(config, "r18dev", &format!("{base}/videos/vod/movies/detail/-/combined={cid}/json"))? else { continue; };
                let candidate: Value = serde_json::from_slice(&candidate.body).map_err(|_| "invalid JSON".to_owned())?;
                let candidate_id = json_text(&candidate, &["dvd_id", "content_id"]);
                if !candidate_id.is_empty() && !catalog_id_matches(&candidate_id, number) { continue; }
                if !json_text(&candidate, &["title_ja", "title_en", "title"]).is_empty() {
                    value = candidate;
                    break;
                }
            }
        }
        if value.get("dvd_id").and_then(Value::as_str).is_some_and(|id| extract_number(id).as_deref() != Some(number))
            || value.get("content_id").and_then(Value::as_str).is_some_and(|id| !catalog_id_matches(id, number)) { return Ok(None); }
        let title = json_text(&value, &["title_ja", "title_en", "title"]);
        let jacket = json_text(&value, &["jacket_full_url", "jacket_url"]);
        let poster_url = if jacket.is_empty() {
            match value.pointer("/images/jacket_image") {
                Some(Value::String(url)) => text_content(url, MAX_TEXT_BYTES),
                Some(Value::Object(_)) => json_text(
                    &value["images"]["jacket_image"],
                    &["large", "large2", "medium", "small"],
                ),
                _ => String::new(),
            }
        } else { jacket };
        let poster = candidate_from_raw(&poster_url, R18DEV);
        if title.is_empty() && poster.is_empty() { return Ok(None); }
        let mut actors = Vec::new();
        for name in json_names(&value, "actresses", &["name_romaji", "name_kanji", "name"]) {
            push_actor(&mut actors, name, "Actor");
        }
        Ok(Some(CatalogMetadata {
            number: number.into(), title,
            overview: json_text(&value, &["comment_ja", "comment_en", "comment", "plot", "description"]),
            release_date: json_text(&value, &["release_date"]).chars().take(10).collect(),
            studio: {
                let studio = json_text(&value, &["maker_name_ja", "maker_name_en"]);
                if studio.is_empty() { value.pointer("/maker/name").and_then(Value::as_str).map(|value| text_content(value, 512)).unwrap_or_default() } else { studio }
            },
            series: value.pointer("/series/name").and_then(Value::as_str).map(|value| text_content(value, 512)).unwrap_or_default(),
            genres: json_names(&value, "categories", &["name_ja", "name_en", "name"]),
            actors,
            poster_url: poster, source_language: Some("ja-JP".into()),
            external_ids: vec![("R18.dev".into(), number.into())], ..Default::default()
        }))
    }
    fn scrape_javbus(&self, config: &Config, base: &str, number: &str) -> Result<Option<CatalogMetadata>, String> {
        let Some(response) = self.fetch_source(config, "javbus", &format!("{base}/{number}"))? else { return Ok(None); };
        let html = parse_html(&response.body)?;
        let document = Html::parse_document(&html);
        if is_challenge_document(&document) { return Err("challenge page".into()); }
        let poster = selector("div.bigImage img, a.bigImage img").and_then(|selector| document.select(&selector).next()).and_then(|node| node.value().attr("src").or_else(|| node.value().attr("href"))).map(|value| candidate_from_raw(value, base)).unwrap_or_default();
        let heading = select_text(&html, "h3").unwrap_or_default();
        if extract_number(&heading).is_some_and(|found| found != number) { return Ok(None); }
        let title = heading.strip_prefix(number).unwrap_or(&heading).trim().to_owned();
        let mut result = CatalogMetadata { number: number.into(), title, poster_url: poster, source_language: Some("ja-JP".into()), external_ids: vec![("JavBus".into(), number.into())], ..Default::default() };
        if let Some(paragraphs) = selector("div.col-md-3.info p") {
            for node in document.select(&paragraphs).take(64) {
                let text = text_content(&node.text().collect::<String>(), 2048);
                let link = selector("a").and_then(|selector| node.select(&selector).next()).map(|node| text_content(&node.text().collect::<String>(), 512)).unwrap_or_default();
                assign_label(&mut result, &text, &link);
            }
        }
        append_texts(&document, "span.genre a", &mut result.genres, 64);
        for css in [".movieinfo", ".movie-info .description", "[itemprop=description]"] {
            if let Some(overview) = select_text(&html, css).filter(|value| value.len() > 20) { result.overview = overview; break; }
        }
        Ok((!result.title.is_empty() || !result.poster_url.is_empty()).then_some(result))
    }
    fn scrape_javdb(&self, config: &Config, base: &str, number: &str) -> Result<Option<CatalogMetadata>, String> {
        let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("q", number).append_pair("f", "all").finish();
        let Some(search) = self.fetch_source(config, "javdb", &format!("{base}/search?{query}"))? else { return Ok(None); };
        let search_html = parse_html(&search.body)?;
        if is_challenge_document(&Html::parse_document(&search_html)) { return Err("challenge page".into()); }
        let Some(href) = javdb_search_href(&search_html, number) else { return Ok(None); };
        let detail_url = Url::parse(base).and_then(|base| base.join(&href)).map_err(|_| "invalid detail URL".to_owned())?;
        if detail_url.origin().ascii_serialization() != Url::parse(base).map_err(|_| "invalid base URL".to_owned())?.origin().ascii_serialization() { return Err("detail URL escaped source origin".into()); }
        let Some(detail) = self.fetch_source(config, "javdb", detail_url.as_str())? else { return Ok(None); };
        let html = parse_html(&detail.body)?;
        let document = Html::parse_document(&html);
        if is_challenge_document(&document) { return Err("challenge page".into()); }
        let title = select_text(&html, "h2.title strong.current-title, h2.title").unwrap_or_default();
        let poster = selector("img.video-cover").and_then(|selector| document.select(&selector).next()).and_then(|node| node.value().attr("src")).map(|value| candidate_from_raw(value, base)).unwrap_or_default();
        let mut result = CatalogMetadata { number: number.into(), title, poster_url: poster, source_language: Some("ja-JP".into()), external_ids: vec![("JavDB".into(), number.into())], ..Default::default() };
        if let Some(blocks) = selector("nav.panel.movie-panel-info .panel-block") {
            let strong = selector("strong").ok_or_else(|| "invalid selector".to_owned())?;
            let value_selector = selector("span.value").ok_or_else(|| "invalid selector".to_owned())?;
            let links = selector("span.value a").ok_or_else(|| "invalid selector".to_owned())?;
            for block in document.select(&blocks).take(64) {
                let label = block.select(&strong).next().map(|node| text_content(&node.text().collect::<String>(), 128)).unwrap_or_default();
                let value = block.select(&value_selector).next().map(|node| text_content(&node.text().collect::<String>(), 2048)).unwrap_or_default();
                if label.contains("日期") { result.release_date = value.chars().take(10).collect(); }
                else if label.contains("片商") { result.studio = value; }
                else if label.contains("系列") { result.series = value; }
                else if label.contains("類別") || label.contains("类别") { for item in block.select(&links) { push_unique(&mut result.genres, text_content(&item.text().collect::<String>(), 512)); } }
                else if label.contains("演員") || label.contains("演员") { for item in block.select(&links) { push_actor(&mut result.actors, text_content(&item.text().collect::<String>(), 512), "Actor"); } }
            }
        }
        for css in [".movie-panel-info .description", ".movie-info .description", "[itemprop=description]"] {
            if let Some(overview) = select_text(&html, css).filter(|value| value.len() > 20) { result.overview = overview; break; }
        }
        Ok((!result.title.is_empty() || !result.poster_url.is_empty()).then_some(result))
    }
    fn scrape_metatube(&self, config: &Config, number: &str) -> Result<Option<CatalogMetadata>, String> {
        let Some(base) = config.metatube_base() else { return Err("invalid MetaTube origin".into()); };
        let providers = provider_filter(&config.metatube_provider_filter);
        let preferred = config.metatube_preferred_provider.trim();
        if providers.is_empty() && valid_provider_name(preferred) {
            match self.lookup_metatube(config, number, &base, preferred) {
                Ok(None) => {}
                Err(error) if error.starts_with("HTTP 5") || error == "MetaTube search API error" || error == "MetaTube detail API error" => {}
                result => return result,
            }
        }
        self.lookup_metatube(config, number, &base, &providers.join(","))
    }
    fn lookup_metatube(&self, config: &Config, number: &str, base: &str, providers: &str) -> Result<Option<CatalogMetadata>, String> {
        let base_origin = Url::parse(base)
            .map_err(|_| "invalid MetaTube URL".to_owned())?
            .origin()
            .ascii_serialization();
        let mut url = Url::parse(&format!("{base}/v1/movies/search")).map_err(|_| "invalid MetaTube URL".to_owned())?;
        url.query_pairs_mut().append_pair("q", number).append_pair("fallback", "true");
        if !providers.is_empty() { url.query_pairs_mut().append_pair("provider", providers); }
        let credential = config.metatube_credential(base);
        let Some(search) = self.fetch_retry(url.as_str(), credential, 1)? else { return Ok(None); };
        let value: Value = serde_json::from_slice(&search.body).map_err(|_| "invalid MetaTube JSON".to_owned())?;
        let payload = metatube_data(&value, "search")?;
        let Some(hit) = payload.as_array().and_then(|items| items.iter().find(|item| item_number_matches(item, number))) else { return Ok(None); };
        let provider = value_text(hit, &["provider", "source"]).unwrap_or_else(|| "javbus".into());
        let id = value_text(hit, &["id", "movie_id"]).ok_or_else(|| "MetaTube result has no id".to_owned())?;
        let detail_url = format!("{base}/v1/movies/{}/{}?lazy=true", path_part(&provider), path_part(&id));
        let Some(detail) = self.fetch_retry(&detail_url, credential, 1)? else { return Ok(None); };
        let detail: Value = serde_json::from_slice(&detail.body).map_err(|_| "invalid MetaTube detail JSON".to_owned())?;
        let object = metatube_data(&detail, "detail")?;
        if !item_number_matches(object, number) && item_number_from_value(object).is_some() { return Ok(None); }
        let poster = metatube_image_value(
            object,
            &["big_cover_url", "poster", "poster_url", "image", "image_url", "cover_url"],
            &base_origin,
        )
            .unwrap_or_else(|| meta_image_url(base, "primary", &provider, &id));
        let thumb = metatube_image_value(
            object,
            &["big_thumb_url", "thumb", "thumb_url", "thumbnail_url"],
            &base_origin,
        )
            .unwrap_or_else(|| meta_image_url(base, "thumb", &provider, &id));
        let backdrop = metatube_image_value(object, &["backdrop", "backdrop_url"], &base_origin)
            .unwrap_or_else(|| meta_image_url(base, "backdrop", &provider, &id));
        let preview = metatube_image_value(object, &["preview", "preview_url", "thumbnail", "thumbnail_url"], &base_origin)
            .unwrap_or_else(|| thumb.clone());
        Ok(Some(CatalogMetadata {
            number: number.into(),
            title: value_text(object, &["title", "name"]).unwrap_or_default(),
            original_title: value_text(object, &["original_title", "originalTitle"]).unwrap_or_default(),
            overview: value_text(object, &["summary", "overview", "plot", "description", "synopsis"]).unwrap_or_default(),
            release_date: value_text(object, &["release_date", "premiere_date", "releaseDate"]).unwrap_or_default(),
            studio: value_text(object, &["studio", "maker"]).unwrap_or_default(),
            series: value_text(object, &["series"]).unwrap_or_default(),
            genres: value_list(object, &["genres", "tags"]),
            actors: value_list(object, &["actors", "cast"])
                .into_iter()
                .map(|name| PersonRecord { name, role: "Actor".into() })
                .collect(),
            source_language: value_text(object, &["language", "original_language", "originalLanguage"]),
            external_ids: vec![("MetaTube".into(), format!("{provider}:{id}"))],
            poster_url: poster,
            thumb_url: thumb,
            backdrop_url: backdrop,
            preview_url: preview,
            ..Default::default()
        }))
    }
    pub fn translate(&self, config: &Config, metadata: &mut CatalogMetadata) -> TranslationOutcome {
        if !config.translate_enabled { return TranslationOutcome::unchanged(metadata); }
        let original = metadata.clone();
        let payload = json!({ "title": metadata.title, "overview": metadata.overview, "studio": metadata.studio, "series": metadata.series, "genres": metadata.genres });
        if metadata.title.is_empty() && metadata.overview.is_empty() && metadata.studio.is_empty() && metadata.series.is_empty() && metadata.genres.is_empty() {
            return TranslationOutcome::unchanged(metadata);
        }
        let mut translated = None;
        if let Some((endpoint, credential)) = openai_endpoint(config) {
            let mut request = json!({ "model": if config.openai_model.trim().is_empty() { "gpt-4o-mini" } else { config.openai_model.trim() }, "temperature": 0.2, "messages": [{"role": "system", "content": "Translate nonempty title, overview, studio, series and genres into Simplified Chinese. Preserve the catalog number, facts and genre count. Return only JSON with the same keys. Do not invent values for empty fields."}, {"role": "user", "content": payload.to_string()}] });
            if let Ok(body) = serde_json::to_vec(&request) {
                if let Ok(response) = self.transport.post_json(&endpoint, credential, &body) {
                    if (200..300).contains(&response.status) {
                        translated = parse_openai_content(&response.body);
                    } else if response.status == 400 && requires_tool_choice(&response.body) {
                        request["tools"] = json!([{
                            "type": "function",
                            "function": {
                                "name": "translate_metadata",
                                "description": "Return the supplied metadata translated into Simplified Chinese without inventing empty fields.",
                                "parameters": {
                                    "type": "object",
                                    "properties": {
                                        "title": {"type": "string"},
                                        "overview": {"type": "string"},
                                        "studio": {"type": "string"},
                                        "series": {"type": "string"},
                                        "genres": {"type": "array", "items": {"type": "string"}}
                                    },
                                    "required": ["title", "overview", "studio", "series", "genres"],
                                    "additionalProperties": false
                                }
                            }
                        }]);
                        request["tool_choice"] = json!({
                            "type": "function",
                            "function": {"name": "translate_metadata"}
                        });
                        if let Ok(body) = serde_json::to_vec(&request) {
                            if let Ok(response) = self.transport.post_json(&endpoint, credential, &body) {
                                if (200..300).contains(&response.status) {
                                    translated = parse_openai_content(&response.body);
                                }
                            }
                        }
                    }
                }
            }
        }
        let mut changed = translated.as_ref().is_some_and(|value| apply_translation(metadata, value));
        if config.google_translate_fallback {
            let mut google_translated = false;
            if metadata.title == original.title && !metadata.title.trim().is_empty() {
                if let Some(value) = self.translate_google(config, &metadata.title) {
                    if value != metadata.title {
                        if metadata.original_title.is_empty() { metadata.original_title = metadata.title.clone(); }
                        metadata.title = value;
                        google_translated = true;
                    }
                }
            }
            if metadata.overview == original.overview && !metadata.overview.trim().is_empty() {
                if let Some(value) = self.translate_google(config, &metadata.overview) {
                    if value != metadata.overview {
                        metadata.overview = value;
                        google_translated = true;
                    }
                }
            }
            let mut values = Vec::new();
            if metadata.studio == original.studio && !metadata.studio.trim().is_empty() { values.push(metadata.studio.clone()); }
            if metadata.series == original.series && !metadata.series.trim().is_empty() { values.push(metadata.series.clone()); }
            for (genre, before) in metadata.genres.iter().zip(&original.genres).take(MAX_LIST_ITEMS) {
                if genre == before && !genre.trim().is_empty() && !values.contains(genre) { values.push(genre.clone()); }
            }
            if !values.is_empty() {
                if let Some(reply) = self.translate_google_raw(config, &values.join("\n")) {
                    let lines: Vec<_> = reply.trim().lines().map(|line| text_content(line, 512)).collect();
                    if lines.len() == values.len() && lines.iter().all(|line| !line.is_empty()) {
                        for target in std::iter::once(&mut metadata.studio).chain(std::iter::once(&mut metadata.series)).chain(metadata.genres.iter_mut()) {
                            if let Some(index) = values.iter().position(|value| value == target) {
                                if *target != lines[index] { *target = lines[index].clone(); google_translated = true; }
                            }
                        }
                    }
                }
            }
            changed |= google_translated;
        }
        if changed { return TranslationOutcome { translated: true, language: Some("zh-CN".into()) }; }
        TranslationOutcome::unchanged(metadata)
    }
    fn translate_google(&self, config: &Config, text: &str) -> Option<String> {
        self.translate_google_raw(config, text).map(|value| text_content(&value, MAX_TEXT_BYTES))
    }
    fn translate_google_raw(&self, config: &Config, text: &str) -> Option<String> {
        if text.len() > MAX_TEXT_BYTES { return None; }
        let mut url = Url::parse(&config.google_translate_base_url).ok()?;
        if url.scheme() != "https" || url.host_str() != Some("translate.googleapis.com") || url.port().is_some() || !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() { return None; }
        url.query_pairs_mut().extend_pairs([("client", "gtx"), ("sl", "auto"), ("tl", "zh-CN"), ("dt", "t"), ("q", text)]);
        let response = self.transport.get(url.as_str(), None).ok()?;
        if !(200..300).contains(&response.status) || response.body.len() > MAX_RESPONSE_BYTES { return None; }
        let value: Value = serde_json::from_slice(&response.body).ok()?;
        let result: String = value.get(0)?.as_array()?.iter().filter_map(|part| part.get(0).and_then(Value::as_str)).collect();
        (!result.trim().is_empty() && result.len() <= MAX_TEXT_BYTES).then_some(result)
    }
}

fn valid_provider_name(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && value.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
}
pub fn provider_filter(value: &str) -> Vec<String> {
    let mut values: Vec<_> = value.split(',').map(str::trim)
        .filter(|value| valid_provider_name(value))
        .map(str::to_ascii_lowercase).collect();
    values.sort();
    values.dedup();
    values
}
fn openai_endpoint(config: &Config) -> Option<(String, Option<&str>)> {
    let is_default_base = config.openai_base_url.trim().is_empty();
    let base = if is_default_base { "https://api.openai.com/v1" } else { config.openai_base_url.trim().trim_end_matches('/') };
    let url = Url::parse(base).ok()?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path().contains("..")
        || url.path().contains("//")
    {
        return None;
    }
    let origin = url.origin().ascii_serialization();
    let credential_id = if origin == "https://api.openai.com" {
        "openai"
    } else {
        "openai-custom"
    };
    if !config.openai_credential_id.is_empty()
        && !config.openai_credential_id.eq_ignore_ascii_case(credential_id)
    {
        return None;
    }
    if is_default_base && config.openai_credential_id.is_empty() {
        return None;
    }
    let credential = (!config.openai_credential_id.is_empty())
        .then_some(config.openai_credential_id.as_str());
    Some((format!("{base}/chat/completions"), credential))
}
fn parse_openai_content(body: &[u8]) -> Option<Value> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let message = value.pointer("/choices/0/message")?;
    let content = message
        .get("content")
        .and_then(Value::as_str)
        .or_else(|| {
            message
                .pointer("/tool_calls/0/function/arguments")
                .and_then(Value::as_str)
        })?;
    let content = content.trim();
    let content = content.strip_prefix("\u{60}\u{60}\u{60}json").or_else(|| content.strip_prefix("\u{60}\u{60}\u{60}")).unwrap_or(content).trim_end_matches('\u{60}').trim();
    serde_json::from_str(content).ok().filter(Value::is_object)
}
fn requires_tool_choice(body: &[u8]) -> bool {
    let error = String::from_utf8_lossy(body).to_ascii_lowercase();
    error.contains("requires a non-empty 'tools' array")
        || error.contains("requires a non-empty \"tools\" array")
}
fn apply_translation(metadata: &mut CatalogMetadata, value: &Value) -> bool {
    let mut changed = false;
    if let Some(title) = value.get("title").and_then(Value::as_str).map(|value| text_content(value, MAX_TEXT_BYTES)).filter(|value| !value.is_empty() && !metadata.title.is_empty() && value != &metadata.title) {
        if metadata.original_title.is_empty() { metadata.original_title = metadata.title.clone(); }
        metadata.title = title;
        changed = true;
    }
    if let Some(text) = value.get("overview").and_then(Value::as_str).map(|value| text_content(value, MAX_TEXT_BYTES)).filter(|value| !value.is_empty() && !metadata.overview.is_empty() && value != &metadata.overview) { metadata.overview = text; changed = true; }
    for (key, target) in [("studio", &mut metadata.studio), ("series", &mut metadata.series)] {
        if let Some(text) = value.get(key).and_then(Value::as_str).map(|value| text_content(value, 512)).filter(|value| !value.is_empty() && !target.is_empty() && value != target) { *target = text; changed = true; }
    }
    if let Some(genres) = value.get("genres").and_then(Value::as_array) {
        if genres.len() == metadata.genres.len() {
            for (target, source) in metadata.genres.iter_mut().zip(genres) {
                if let Some(text) = source.as_str().map(|value| text_content(value, 512)).filter(|value| !value.is_empty() && value != target) { *target = text; changed = true; }
            }
        }
    }
    changed
}
fn json_text(value: &Value, keys: &[&str]) -> String {
    keys.iter()
        .filter_map(|key| value.get(key).and_then(Value::as_str))
        .map(|value| text_content(value, MAX_TEXT_BYTES))
        .find(|value| !value.is_empty()).unwrap_or_default()
}
fn json_names(value: &Value, key: &str, keys: &[&str]) -> Vec<String> { value.get(key).and_then(Value::as_array).into_iter().flatten().take(MAX_LIST_ITEMS).filter_map(|item| keys.iter().find_map(|key| item.get(key).and_then(Value::as_str)).map(|value| text_content(value, 512)).filter(|value| !value.is_empty())).collect() }
fn parse_html(bytes: &[u8]) -> Result<String, String> { String::from_utf8(bytes.to_vec()).map_err(|_| "catalog HTML is not UTF-8".into()) }
fn challenge(html: &str) -> bool { let html = html.to_ascii_lowercase(); ["cf-chl-", "just a moment", "checking your browser", "captcha", "age verification"].iter().any(|marker| html.contains(marker)) }
fn is_challenge_document(document: &Html) -> bool {
    let text = |css: &str| {
        selector(css)
            .and_then(|sel| document.select(&sel).next())
            .map(|node| text_content(&node.text().collect::<Vec<_>>().join(" "), MAX_TEXT_BYTES))
            .unwrap_or_default()
    };
    challenge(&text("title"))
        || challenge(&text("h1"))
        || selector("#challenge-form, #cf-challenge-running, .cf-browser-verification")
            .is_some_and(|sel| document.select(&sel).next().is_some())
}
fn selector(value: &str) -> Option<Selector> { Selector::parse(value).ok() }
fn select_text(html: &str, css: &str) -> Option<String> { let document = Html::parse_document(html); let selector = selector(css)?; document.select(&selector).next().map(|node| text_content(&node.text().collect::<String>(), MAX_TEXT_BYTES)).filter(|value| !value.is_empty()) }
fn text_content(value: &str, max: usize) -> String { let normalized = value.split_whitespace().collect::<Vec<_>>().join(" "); let mut size = 0; normalized.chars().take_while(|ch| { let next = size + ch.len_utf8(); if next <= max { size = next; true } else { false } }).collect() }
fn append_texts(document: &Html, css: &str, output: &mut Vec<String>, limit: usize) { if let Some(selector) = selector(css) { for node in document.select(&selector).take(limit) { push_unique(output, text_content(&node.text().collect::<String>(), 512)); } } }
fn push_unique(values: &mut Vec<String>, value: String) { if !value.is_empty() && values.len() < MAX_LIST_ITEMS && !values.contains(&value) { values.push(value); } }
fn push_actor(values: &mut Vec<PersonRecord>, name: String, role: &str) { if !name.is_empty() && values.len() < MAX_LIST_ITEMS && !values.iter().any(|value| value.name == name) { values.push(PersonRecord { name, role: role.into() }); } }
fn assign_label(metadata: &mut CatalogMetadata, label_text: &str, link: &str) { let label = label_text.split([':', '：']).next().unwrap_or_default(); let value = link.trim(); if label.contains("發行日期") || label.contains("发行日期") || label.contains("発売日") || label.contains("Release Date") { metadata.release_date = label_text.split([':', '：']).nth(1).unwrap_or_default().trim().chars().take(10).collect(); } else if label.contains("製作商") || label.contains("制作商") || label.contains("メーカー") || label.contains("Studio") || label.contains("Maker") { if metadata.studio.is_empty() { metadata.studio = text_content(value, 512); } } else if label.contains("系列") || label.contains("Series") { if metadata.series.is_empty() { metadata.series = text_content(value, 512); } } else if label.contains("演員") || label.contains("演员") || label.contains("Actors") { push_actor(&mut metadata.actors, text_content(value, 512), "Actor"); } }
fn javdb_search_href(html: &str, number: &str) -> Option<String> { let document = Html::parse_document(html); let boxes = selector(".movie-list .item a.box")?; let strong = selector("strong")?; for node in document.select(&boxes).take(MAX_LIST_ITEMS) { let text = node.select(&strong).next().map(|node| node.text().collect::<String>()).unwrap_or_else(|| node.text().collect::<String>()); if extract_number(&text).as_deref() == Some(number) { let href = node.value().attr("href")?; if href.len() <= 2048 { return Some(href.into()); } } } None }
fn public_url(raw: &str) -> Option<Url> { let url = Url::parse(raw).ok()?; is_allowed_public_url(&url).then_some(url) }
fn candidate_from_raw(raw: &str, base: &str) -> String {
    let Some(mut url) = Url::parse(raw).ok().or_else(|| Url::parse(base).ok()?.join(raw).ok()) else {
        return String::new();
    };
    url.set_fragment(None);
    if !is_allowed_image_url(&url) { return String::new(); }
    url.set_query(None);
    url.to_string()
}

#[cfg(any(test, target_arch = "wasm32"))]
fn artwork_urls(source: &str) -> impl Iterator<Item = String> + '_ {
    const DMM_VIDEO: &str = "https://pics.dmm.co.jp/digital/video/";
    let jacket = source.strip_prefix(DMM_VIDEO)
        .and_then(|path| path.split_once('/'))
        .filter(|(id, file)| {
            !id.is_empty()
                && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                && file.strip_suffix("ps.jpg") == Some(*id)
        })
        .map(|(id, _)| format!("{DMM_VIDEO}{id}/{id}pl.jpg"));
    jacket.into_iter().chain((!source.is_empty()).then(|| source.to_owned()))
}

#[cfg(any(test, target_arch = "wasm32"))]
fn dmm_hd_candidate(source: &str) -> Option<String> {
    const DMM_VIDEO: &str = "https://pics.dmm.co.jp/digital/video/";
    const DMM_MONO: &str = "https://pics.dmm.co.jp/mono/movie/adult/";
    const AWS_VIDEO: &str = "https://awsimgsrc.dmm.co.jp/pics_dig/digital/video/";
    let valid_id = |id: &str| {
        !id.is_empty()
            && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    };
    if let Some((id, file)) = source.strip_prefix(DMM_VIDEO).and_then(|path| path.split_once('/')) {
        if valid_id(id)
            && (file.strip_suffix("pl.jpg") == Some(id) || file.strip_suffix("ps.jpg") == Some(id))
        {
            return Some(format!("{AWS_VIDEO}{id}/{id}pl.jpg"));
        }
    }
    if let Some((id, file)) = source.strip_prefix(DMM_MONO).and_then(|path| path.split_once('/')) {
        if valid_id(id)
            && (file.strip_suffix("pl.jpg") == Some(id) || file.strip_suffix("ps.jpg") == Some(id))
        {
            static MONO_CODE: OnceLock<Regex> = OnceLock::new();
            let pattern = MONO_CODE.get_or_init(|| Regex::new(r"^([a-z]{2,8})(\d{2,5})$").unwrap());
            if let Some(parts) = pattern.captures(id) {
                let padded = format!("{}{:0>5}", &parts[1], &parts[2]);
                return Some(format!("{AWS_VIDEO}{padded}/{padded}pl.jpg"));
            }
        }
    }
    None
}

#[cfg(any(test, target_arch = "wasm32"))]
fn madou_full_candidate(source: &str) -> Option<String> {
    if !source.starts_with("https://madou.club/") {
        return None;
    }
    static THUMB_SUFFIX: OnceLock<Regex> = OnceLock::new();
    let pattern = THUMB_SUFFIX.get_or_init(|| Regex::new(r"-\d{2,4}x\d{2,4}(\.(?:jpg|jpeg|png|webp))$").unwrap());
    let upgraded = pattern.replace(source, "$1");
    (upgraded != source).then(|| upgraded.into_owned())
}

#[cfg(any(test, target_arch = "wasm32"))]
fn artwork_tier(url: &str) -> u8 {
    let Ok(parsed) = Url::parse(url) else { return 5; };
    let host = parsed.host_str().unwrap_or_default();
    let path = parsed.path();
    if path.contains("/samples/") || host == "thumb.theporndb.net" || host == "md.hm1225.cyou" {
        return 4;
    }
    if host == "pics.dmm.co.jp" && path.ends_with("ps.jpg") {
        return 4;
    }
    if host == "madou.club" && madou_full_candidate(url).is_some() {
        return 4;
    }
    if host == "awsimgsrc.dmm.co.jp" && path.starts_with("/pics_dig/") {
        return 0;
    }
    if host == "file.netcdn.space" {
        return 1;
    }
    if matches!(
        host,
        "pics.dmm.co.jp"
            | "p.dmm.co.jp"
            | "www.javbus.com"
            | "javbus.com"
            | "cdn.theporndb.net"
            | "images.theporndb.net"
            | "airav.io"
            | "img.airav.io"
            | "img.airav.cc"
            | "d.surrit.com"
            | "r2.xchina.download"
            | "madou.club"
            | "image.mgstage.com"
            | "image01.mgstage.com"
            | "www.caribbeancom.com"
            | "n3.1024cdn.sx"
            | "n3.1025cdn.sx"
            | "n3.1026cdn.sx"
            | "n3.1027cdn.sx"
    ) {
        return 2;
    }
    3
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn expand_artwork_candidates(primary: &str, extras: &[String]) -> Vec<String> {
    let mut urls = Vec::new();
    let mut push = |candidate: String| {
        if !candidate.is_empty() && !urls.contains(&candidate) {
            urls.push(candidate);
        }
    };
    for raw in std::iter::once(primary).chain(extras.iter().map(String::as_str)) {
        if raw.is_empty() {
            continue;
        }
        if let Some(hd) = dmm_hd_candidate(raw) {
            push(hd);
        }
        if let Some(full) = madou_full_candidate(raw) {
            push(full);
        }
        for expanded in artwork_urls(raw) {
            push(expanded);
        }
    }
    urls.sort_by_key(|url| artwork_tier(url));
    urls.truncate(8);
    urls
}
pub fn is_allowed_public_url(url: &Url) -> bool {
    if url.scheme() != "https" || url.port().is_some() || !url.username().is_empty()
        || url.password().is_some() || url.fragment().is_some() { return false; }
    let origin = url.origin().ascii_serialization();
    origin_grants().any(|(allowed, _)| allowed == origin)
}
pub fn is_allowed_image_url(url: &Url) -> bool {
    let origin = url.origin().ascii_serialization();
    is_allowed_public_url(url) && (LEGACY_IMAGES.contains(&url.host_str().unwrap_or_default())
        || ARTWORK_ORIGINS.contains(&origin.as_str())
        || catalogs::sources().iter().any(|site| site.origin() == origin && site.id != "theporndb"))
}
fn value_text(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        value.get(*key).and_then(|value| {
            value
                .as_str()
                .map(|value| text_content(value, MAX_TEXT_BYTES))
                .filter(|value| !value.is_empty())
                .or_else(|| value.as_i64().map(|value| value.to_string()))
        })
    })
}
fn value_list(value: &Value, keys: &[&str]) -> Vec<String> { keys.iter().find_map(|key| value.get(key).and_then(Value::as_array)).map(|items| items.iter().take(MAX_LIST_ITEMS).filter_map(|item| item.as_str().map(|value| text_content(value, 512)).or_else(|| item.get("name").and_then(Value::as_str).map(|value| text_content(value, 512)))).filter(|value| !value.is_empty()).collect()).unwrap_or_default() }
fn metatube_image_value(value: &Value, keys: &[&str], base_origin: &str) -> Option<String> {
    keys.iter().find_map(|key| {
        let value = value.get(*key)?.as_str()?;
        let value = text_content(value, MAX_TEXT_BYTES);
        if value.is_empty() {
            return None;
        }
        let url = Url::parse(&value).ok()?;
        if url.scheme() != "https"
            || !url.host_str().is_some_and(|host| !host.is_empty())
            || !url.username().is_empty()
            || url.password().is_some()
            || url_has_userinfo(&value)
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        (is_allowed_image_url(&url) || url.origin().ascii_serialization() == base_origin)
            .then_some(value)
    })
}
fn url_has_userinfo(value: &str) -> bool {
    value
        .split_once("://")
        .and_then(|(_, authority_and_path)| {
            authority_and_path
                .split(['/', '?', '#', '\\'])
                .next()
        })
        .is_some_and(|authority| authority.contains('@'))
}
fn item_number_from_value(value: &Value) -> Option<String> { ["number", "dvd_id", "code", "source_id", "content_id"].iter().find_map(|key| value.get(key).and_then(Value::as_str).and_then(extract_number)) }
fn catalog_id_matches(value: &str, number: &str) -> bool {
    static CATALOG_ID: OnceLock<Regex> = OnceLock::new();
    let pattern = CATALOG_ID.get_or_init(|| Regex::new(r"(?i)^([a-z]+)-?(\d+)$").unwrap());
    let Some(actual) = pattern.captures(value.trim()) else { return false; };
    let Some(expected) = pattern.captures(number.trim()) else { return false; };
    actual[1].eq_ignore_ascii_case(&expected[1])
        && actual[2].trim_start_matches('0') == expected[2].trim_start_matches('0')
}
fn item_number_matches(value: &Value, number: &str) -> bool {
    ["number", "dvd_id", "code", "source_id", "content_id"].iter().any(|key| {
        value.get(key).and_then(Value::as_str).is_some_and(|id| {
            extract_number(id).as_deref() == Some(number) || catalog_id_matches(id, number)
        })
    })
}
fn path_part(value: &str) -> String { url::form_urlencoded::byte_serialize(value.as_bytes()).collect() }
fn metatube_data<'a>(value: &'a Value, operation: &str) -> Result<&'a Value, String> {
    if value.get("error").is_some_and(|error| {
        !error.is_null() && !error.as_str().is_some_and(str::is_empty)
    }) {
        return Err(format!("MetaTube {operation} API error"));
    }
    Ok(value.get("data").unwrap_or(value))
}
fn meta_image_url(base: &str, kind: &str, provider: &str, id: &str) -> String {
    format!(
        "{base}/v1/images/{kind}/{}/{}?url=&ratio=&pos=&auto=true&badge=&quality=90",
        path_part(provider),
        path_part(id)
    )
}

#[cfg(target_arch = "wasm32")]
mod guest;

#[cfg(test)]
mod tests;
