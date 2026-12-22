use crate::{
    candidate_from_raw, catalog_id_matches, extract_number, is_challenge_document, json_names,
    json_text, path_part, push_actor, push_unique, selector, text_content, value_list, value_text,
    CatalogMetadata, Config, Engine, Transport, MAX_LIST_ITEMS, MAX_TEXT_BYTES,
};
use scraper::{ElementRef, Html};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::OnceLock;
use url::Url;

#[derive(Deserialize)]
pub(super) struct Site {
    pub(super) id: &'static str,
    label: &'static str,
    pub(super) base: &'static str,
    pub(super) credential: Option<&'static str>,
}

impl Site {
    pub(super) fn origin(&self) -> &'static str {
        self.base.trim_end_matches("/cn")
    }
}

pub(super) const CATALOGS: &str = include_str!("../assets/catalogs.json");

pub(super) fn sources() -> &'static [Site] {
    static SITES: OnceLock<Vec<Site>> = OnceLock::new();
    SITES.get_or_init(|| serde_json::from_str(CATALOGS).expect("bundled source list"))
}

pub(super) fn find(id: &str) -> Option<&'static Site> {
    sources().iter().find(|site| site.id == id)
}

pub(super) fn applicable(source: &str, number: &str) -> bool {
    let fc2 = number.starts_with("FC2-PPV-");
    let carib = number.split_once('-').is_some_and(|(prefix, _)| {
        prefix.len() == 6 && prefix.bytes().all(|byte| byte.is_ascii_digit())
    });
    match source {
        "fc2" | "fc2_hub" => fc2,
        "carib" => carib,
        "r18dev" | "dmm" | "jav321" | "mgstage" | "hbox_jp" | "avbase" | "madou" | "madouqu"
        | "xiao_huang_shu" => !fc2 && !carib,
        _ => true,
    }
}

type Lookup = Result<Option<CatalogMetadata>, String>;

fn matches_id(raw: &str, number: &str) -> bool {
    let raw = raw.trim();
    raw.eq_ignore_ascii_case(number)
        || catalog_id_matches(raw, number)
        || raw
            .replace(['_', '-'], "")
            .eq_ignore_ascii_case(&number.replace('-', ""))
}

fn mentions(value: &str, number: &str) -> bool {
    extract_number(value).is_some_and(|id| matches_id(&id, number))
}

fn plain(raw: &str) -> String {
    let fragment = Html::parse_fragment(raw);
    node_text(fragment.root_element())
}

fn node_text(node: ElementRef<'_>) -> String {
    text_content(&node.text().collect::<Vec<_>>().join(" "), MAX_TEXT_BYTES)
}

fn first<'doc>(doc: &'doc Html, css: &str) -> Option<ElementRef<'doc>> {
    doc.select(&selector(css)?).next()
}

fn text(doc: &Html, css: &str) -> String {
    first(doc, css).map(node_text).unwrap_or_default()
}

fn attr(doc: &Html, css: &str, name: &str) -> String {
    first(doc, css)
        .and_then(|node| node.value().attr(name))
        .map(|value| text_content(value, MAX_TEXT_BYTES))
        .unwrap_or_default()
}

fn image(base: &str, candidates: &[&str]) -> String {
    candidates
        .iter()
        .filter(|raw| !raw.trim().is_empty())
        .map(|raw| candidate_from_raw(raw, base))
        .find(|url| !url.is_empty())
        .unwrap_or_default()
}

fn date(raw: &str) -> String {
    static DATE: OnceLock<regex::Regex> = OnceLock::new();
    static JS_DATE: OnceLock<regex::Regex> = OnceLock::new();
    let pattern = DATE
        .get_or_init(|| regex::Regex::new(r"([12]\d{3})[-/年](\d{1,2})[-/月](\d{1,2})").unwrap());
    if let Some(parts) = pattern.captures(raw) {
        return format!("{}-{:0>2}-{:0>2}", &parts[1], &parts[2], &parts[3]);
    }
    let js_pattern = JS_DATE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)\b(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)\s+(\d{1,2})\s+([12]\d{3})\b",
        )
        .unwrap()
    });
    js_pattern
        .captures(raw)
        .and_then(|parts| {
            let month = match parts[1].to_ascii_lowercase().as_str() {
                "jan" => "01",
                "feb" => "02",
                "mar" => "03",
                "apr" => "04",
                "may" => "05",
                "jun" => "06",
                "jul" => "07",
                "aug" => "08",
                "sep" => "09",
                "oct" => "10",
                "nov" => "11",
                "dec" => "12",
                _ => return None,
            };
            Some(format!("{}-{month}-{:0>2}", &parts[3], &parts[2]))
        })
        .unwrap_or_default()
}

impl<T: Transport> Engine<T> {
    pub(super) fn scrape_catalog(
        &self,
        config: &Config,
        source: &str,
        base: &str,
        number: &str,
    ) -> Lookup {
        let site = find(source).ok_or("unknown catalog")?;
        let mut metadata = match source {
            "theporndb" => self.theporndb(config, base, number)?,
            "avbase" => self.avbase(config, base, number)?,
            "avmoo" | "avsox" => self.javu(config, source, base, number)?,
            _ => self.html_catalog(config, source, base, number)?,
        };
        if let Some(item) = &mut metadata {
            if item.external_ids.is_empty() {
                let provider = if source == "xiao_huang_shu" {
                    "XiaoHuangShu"
                } else {
                    site.label
                };
                item.external_ids
                    .push((provider.replace([' ', '.'], ""), number.to_owned()));
            }
            if item.overview == item.title || item.overview == number {
                item.overview.clear();
            }
        }
        Ok(metadata)
    }

    fn theporndb(&self, config: &Config, base: &str, number: &str) -> Lookup {
        if base != "https://api.theporndb.net"
            || config.source("theporndb").credential_id.as_deref() != Some("theporndb")
        {
            return Ok(None);
        }
        let get = |path: &str| -> Result<Option<Value>, String> {
            let Some(response) =
                self.fetch_source(config, "theporndb", &format!("{base}/jav{path}"))?
            else {
                return Ok(None);
            };
            let mut result: Value =
                serde_json::from_slice(&response.body).map_err(|_| "invalid ThePornDB response")?;
            Ok(Some(result["data"].take()))
        };
        for parameter in ["q", "sku"] {
            let Some(list) = get(&format!("?{parameter}={number}&per_page=10"))? else {
                continue;
            };
            let hits = list.as_array().ok_or("invalid ThePornDB results")?;
            let Some(hit) = hits.iter().take(10).find(|hit| tpdb_match(hit, number)) else {
                continue;
            };
            let mut record = tpdb_record(hit, number, base);
            let id = value_text(hit, &["id", "_id"]).unwrap_or_default();
            if !id.is_empty()
                && id.len() <= 128
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && (record.needs_fallback()
                    || !hit["performers"].is_array()
                    || !hit["tags"].is_array())
            {
                if let Ok(Some(detail)) = get(&format!("/{id}")) {
                    if tpdb_match(&detail, number)
                        && value_text(&detail, &["id", "_id"]).as_deref() == Some(id.as_str())
                    {
                        record.merge(tpdb_record(&detail, number, base));
                    }
                }
            }
            if record.has_descriptive_metadata() {
                return Ok(Some(record));
            }
        }
        Ok(None)
    }

    fn page(&self, config: &Config, source: &str, url: &str) -> Result<Option<Html>, String> {
        let Some(response) = self.fetch_source(config, source, url)? else {
            return Ok(None);
        };
        let body = match std::str::from_utf8(&response.body) {
            Ok(html) => std::borrow::Cow::Borrowed(html),
            Err(_) if source == "carib" => encoding_rs::EUC_JP.decode(&response.body).0,
            Err(_) => return Err("invalid catalog encoding".into()),
        };
        let doc = Html::parse_document(&body);
        if is_challenge_document(&doc) {
            return Err("challenge page".into());
        }
        Ok(Some(doc))
    }

    fn avbase(&self, config: &Config, base: &str, number: &str) -> Lookup {
        let load = |url: &str| -> Result<Option<Value>, String> {
            let Some(doc) = self.page(config, "avbase", url)? else {
                return Ok(None);
            };
            let Some(script) = first(&doc, "script#__NEXT_DATA__") else {
                return Ok(None);
            };
            let mut data: Value = serde_json::from_str(&script.text().collect::<String>())
                .map_err(|_| "invalid Avbase data")?;
            Ok(Some(data["props"]["pageProps"].take()))
        };
        for query in [number.to_owned(), number.replace('-', "")] {
            let Some(results) = load(&format!("{base}/works?q={query}"))? else {
                continue;
            };
            let Some(work) = results["works"]
                .as_array()
                .into_iter()
                .flatten()
                .take(MAX_LIST_ITEMS)
                .find(|work| matches_id(&json_text(work, &["work_id"]), number))
            else {
                continue;
            };
            let prefix = json_text(work, &["prefix"]);
            let code = path_part(&json_text(work, &["work_id"]));
            let key = if prefix.is_empty() {
                code
            } else {
                format!("{}:{code}", path_part(&prefix))
            };
            let details = load(&format!("{base}/works/{key}"))?;
            let hit = details
                .as_ref()
                .map(|data| &data["work"])
                .filter(|item| item.is_object())
                .unwrap_or(work);
            if !matches_id(&json_text(hit, &["work_id"]), number) {
                continue;
            }
            let product = hit["products"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|item| item["image_url"].is_string())
                .or_else(|| hit["products"].as_array().and_then(|items| items.first()))
                .unwrap_or(&Value::Null);
            let overview = plain(&json_text(hit, &["description", "summary"]));
            let overview = if overview.is_empty() {
                plain(&json_text(&product["iteminfo"], &["description"]))
            } else {
                overview
            };
            let studio = json_text(&hit["maker"], &["name"]);
            let studio = if studio.is_empty() {
                json_text(&product["maker"], &["name"])
            } else {
                studio
            };
            let series = json_text(&hit["series"], &["name"]);
            let series = if series.is_empty() {
                let candidate = json_text(&product["series"], &["name"]);
                if candidate.is_empty() {
                    json_text(&product["label"], &["name"])
                } else {
                    candidate
                }
            } else {
                series
            };
            let release_date = date(&json_text(hit, &["min_date"]));
            let release_date = if release_date.is_empty() {
                date(&json_text(product, &["date"]))
            } else {
                release_date
            };
            let mut record = CatalogMetadata {
                number: number.into(),
                title: json_text(hit, &["title"]),
                overview,
                studio,
                series,
                genres: value_list(hit, &["genres"]),
                release_date,
                poster_url: image(
                    base,
                    &[&json_text(product, &["image_url", "thumbnail_url"])],
                ),
                source_language: Some("ja-JP".into()),
                ..Default::default()
            };
            for cast in hit["casts"]
                .as_array()
                .into_iter()
                .flatten()
                .take(MAX_LIST_ITEMS)
            {
                push_actor(
                    &mut record.actors,
                    json_text(&cast["actor"], &["name"]),
                    "Actor",
                );
            }
            if !record.title.is_empty() {
                return Ok(Some(record));
            }
        }
        Ok(None)
    }

    fn javu(&self, config: &Config, source: &str, base: &str, number: &str) -> Lookup {
        let call = |method: &str, query: Value| -> Result<Option<Value>, String> {
            let url = format!("{base}/javu/data/api/{method}");
            let body = query.to_string();
            let Some(response) = self.fetch_retry_with(config.source_retries(source), || {
                self.transport.post_json(&url, None, body.as_bytes())
            })?
            else {
                return Ok(None);
            };
            let mut result: Value =
                serde_json::from_slice(&response.body).map_err(|_| "invalid catalog JSON")?;
            if result["code"] != 200 {
                return Err("catalog API rejected request".into());
            }
            Ok(Some(result["data"].take()))
        };
        let Some(data) = call("search", json!([{"search":number,"lang":"cn"},60,1]))? else {
            return Ok(None);
        };
        let Some(hit) = data
            .as_array()
            .into_iter()
            .flatten()
            .take(60)
            .find(|hit| matches_id(&json_text(hit, &["movieFanHao"]), number))
        else {
            return Ok(None);
        };
        let Some(id) = value_text(hit, &["movieId"]) else {
            return Ok(None);
        };
        let Some(item) = call("getMovie", json!([id, "cn"]))? else {
            return Ok(None);
        };
        if !matches_id(&json_text(&item, &["movieFanHao"]), number) {
            return Ok(None);
        }
        let mut record = CatalogMetadata {
            number: number.into(),
            title: json_text(
                &item,
                &["title_cn", "title", "title_ja", "title_tw", "title_en"],
            ),
            overview: plain(&json_text(
                &item,
                &["description_cn", "description", "description_ja"],
            )),
            release_date: date(&json_text(&item, &["releaseDate"])),
            studio: json_text(&item["studio"], &["studioName", "studioName_ja"]),
            series: json_text(&item["series"], &["seriesName", "seriesName_cn"]),
            genres: json_names(
                &item,
                "genre",
                &["genreName_cn", "genreName", "genreName_ja"],
            ),
            poster_url: image(base, &[&json_text(&item, &["posterLarge", "posterSmall"])]),
            source_language: Some("zh-CN".into()),
            ..Default::default()
        };
        for name in json_names(&item, "star", &["starName", "starName_ja", "starName_cn"]) {
            push_actor(&mut record.actors, name, "Actor");
        }
        Ok((!record.title.is_empty()).then_some(record))
    }
}

fn tpdb_match(hit: &Value, number: &str) -> bool {
    if hit["type"]
        .as_str()
        .is_some_and(|kind| !kind.eq_ignore_ascii_case("jav"))
    {
        return false;
    }
    let mut matched = false;
    for field in ["sku", "external_id"] {
        if let Some(raw) = hit[field].as_str() {
            if matches_id(raw, number) {
                matched = true;
            } else if extract_number(raw).is_some() {
                return false;
            }
        }
    }
    matched
        || (json_text(hit, &["sku", "external_id"]).is_empty()
            && mentions(&json_text(hit, &["title"]), number))
}

fn tpdb_record(hit: &Value, number: &str, base: &str) -> CatalogMetadata {
    let cover = json_text(&hit["background"], &["full", "large", "medium"]);
    let poster = json_text(&hit["posters"], &["full", "large", "medium"]);
    let mut record = CatalogMetadata {
        number: number.into(),
        title: json_text(hit, &["title"]),
        overview: plain(&json_text(hit, &["description"])),
        studio: json_text(&hit["site"], &["name"]),
        series: json_text(&hit["series"], &["name"]),
        release_date: date(&json_text(hit, &["date"])),
        genres: value_list(hit, &["tags"]),
        poster_url: image(
            base,
            &[
                &json_text(hit, &["image"]),
                &cover,
                &poster,
                &json_text(hit, &["poster"]),
            ],
        ),
        thumb_url: image(base, &[&cover]),
        source_language: Some("en-US".into()),
        ..Default::default()
    };
    if let Some(id) = value_text(hit, &["id", "_id"]) {
        record.external_ids.push(("ThePornDB".into(), id));
    }
    for actor in hit["performers"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_LIST_ITEMS)
    {
        let name =
            value_text(actor, &["name"]).unwrap_or_else(|| json_text(&actor["parent"], &["name"]));
        push_actor(&mut record.actors, name, "Actor");
    }
    record
}

impl<T: Transport> Engine<T> {
    fn html_catalog(&self, config: &Config, source: &str, base: &str, number: &str) -> Lookup {
        let compact = number.replace('-', "");
        let search_path = concat!("search", "_result");
        let article = number.strip_prefix("FC2-PPV-").unwrap_or(number);
        let (path, links) = match source {
            "carib" => (format!("/moviepages/{number}/index.html"), ""),
            "fc2" => (format!("/article/{article}/"), ""),
            "mgstage" => (format!("/product/product_detail/{number}/"), ""),
            "miss_av" => (format!("/ja/{}", number.to_ascii_lowercase()), ""),
            "airav_io" => (
                format!("/{search_path}?kw={number}"),
                ".oneVideo a[href*='/video']",
            ),
            "fc2_hub" => (
                format!("/search?kw={article}"),
                "link[rel=canonical], a[href*='/id']",
            ),
            "freejavbt" => (
                format!("/search/{}", number.replace("FC2-PPV-", "FC2-")),
                ".video-list-item a[href]",
            ),
            "javlibrary" => (
                format!("/vl_searchbyid.php?keyword={number}"),
                ".video a[href]",
            ),
            "hbox_jp" => (
                format!("/{search_path}?keyword={number}"),
                "a[href*='/cid/'], a[href*='/product/']",
            ),
            "madou" => (
                format!("/?s={compact}"),
                "article a[href], .excerpt a[href]",
            ),
            "madouqu" => (
                format!("/search/{compact}/"),
                "article a[href], a[href*='/video/']",
            ),
            "xiao_huang_shu" => (
                format!("/search?q={number}&type=video"),
                "a[href*='/video']",
            ),
            _ => return Ok(None),
        };
        let url = format!("{base}{path}");
        let Some(search) = self.page(config, source, &url)? else {
            return Ok(None);
        };
        if links.is_empty()
            || (source == "javlibrary" && first(&search, "#video_id").is_some())
            || (source == "fc2_hub" && mentions(&text(&search, "h1"), number))
        {
            return Ok(parse_detail(&search, source, base, number));
        }
        let origin = Url::parse(&url).map_err(|_| "invalid catalog URL")?;
        let links = selector(links).ok_or("invalid catalog selector")?;
        let mut checked = Vec::new();
        for link in search.select(&links).take(MAX_LIST_ITEMS) {
            let Some(href) = link.value().attr("href").filter(|href| href.len() <= 2048) else {
                continue;
            };
            let Ok(mut detail) = origin.join(href) else {
                continue;
            };
            if detail.origin() != origin.origin()
                || !detail.username().is_empty()
                || detail.password().is_some()
            {
                continue;
            }
            detail.set_fragment(None);
            let title = link.value().attr("title").unwrap_or_default();
            let exact_article = source == "fc2_hub"
                && detail
                    .path()
                    .split('/')
                    .any(|part| part.strip_prefix("id") == Some(article));
            let alt = selector("img[alt]")
                .and_then(|css| link.select(&css).next())
                .and_then(|img| img.value().attr("alt"))
                .unwrap_or_default();
            let card = match source {
                "airav_io" => link.ancestors().filter_map(ElementRef::wrap).find(|el| {
                    el.value()
                        .classes()
                        .any(|class| class.eq_ignore_ascii_case("oneVideo"))
                }),
                "madou" => link.ancestors().filter_map(ElementRef::wrap).find(|el| {
                    el.value().name() == "article"
                        || el.value().classes().any(|class| class == "excerpt")
                }),
                _ => None,
            };
            let card_text = if source == "airav_io" {
                card.map(node_text).unwrap_or_default()
            } else {
                String::new()
            };
            if !exact_article
                && ![title, alt, href, &node_text(link), &card_text]
                    .iter()
                    .any(|raw| mentions(raw, number))
            {
                continue;
            }
            if checked.contains(&detail) || detail == origin {
                continue;
            }
            if let Some(doc) = self.page(config, source, detail.as_str())? {
                if let Some(mut record) = parse_detail(&doc, source, base, number) {
                    if record.poster_url.is_empty() && source == "madou" {
                        if let Some(card_poster) = card.and_then(card_thumbnail) {
                            record.poster_url = image(base, &[&card_poster]);
                        }
                    }
                    return Ok(Some(record));
                }
            }
            checked.push(detail);
            if checked.len() == 3 {
                break;
            }
        }
        Ok(None)
    }
}

fn card_thumbnail(card: ElementRef<'_>) -> Option<String> {
    let imgs = selector("img")?;
    for img in card.select(&imgs).take(8) {
        for attr_name in ["data-src", "src"] {
            let Some(raw) = img.value().attr(attr_name).map(str::trim) else {
                continue;
            };
            if raw.is_empty() || raw.contains("thumb.png") || raw.contains("logo.png") {
                continue;
            }
            return Some(text_content(raw, MAX_TEXT_BYTES));
        }
    }
    None
}

fn structured_video(doc: &Html) -> Value {
    let Some(scripts) = selector("script[type='application/ld+json']") else {
        return Value::Null;
    };
    for script in doc.select(&scripts).take(12) {
        let Ok(json) = serde_json::from_str::<Value>(&script.text().collect::<String>()) else {
            continue;
        };
        let items = json.as_array().or_else(|| json["@graph"].as_array());
        let records = items.map_or_else(|| std::slice::from_ref(&json), Vec::as_slice);
        for item in records.iter().take(40) {
            if matches!(
                item["@type"].as_str(),
                Some("VideoObject" | "Movie" | "Product")
            ) {
                return item.clone();
            }
        }
    }
    Value::Null
}

fn parse_detail(doc: &Html, source: &str, base: &str, number: &str) -> Option<CatalogMetadata> {
    let data = structured_video(doc);
    let headings = match source {
        "javlibrary" => "#video_title .post-title a, h3.post-title a",
        "carib" => ".movie-info h1[itemprop=name]",
        "mgstage" => "#center_column h1",
        "airav_io" => ".video-title h1",
        "fc2" => ".items_article_headerInfo h3, .items_article_headerInfo h1",
        _ => "h1, .entry-title, .article-title",
    };
    let mut title = [
        text(doc, headings),
        attr(doc, ".items_article_MainitemThumb img", "alt"),
        json_text(&data, &["name", "headline"]),
        attr(doc, "meta[property='og:title']", "content"),
        text(doc, "main h1, h1"),
    ]
    .into_iter()
    .find(|value| !value.is_empty())?;
    if source == "freejavbt" {
        let cleaned = title.trim_end_matches("免費AV在線看").trim();
        if !cleaned.is_empty() {
            title = cleaned.to_owned();
        }
    }
    let structured_id = if source == "xiao_huang_shu" {
        json_text(&data, &["sku", "productID"])
    } else {
        json_text(&data, &["sku", "productID", "identifier"])
    };
    let explicit = [
        text(doc, "#video_id .text, [itemprop=sku], .product-code"),
        structured_id,
    ];
    let mut confirmed = false;
    for code in &explicit {
        if extract_number(code).is_some() {
            if !mentions(code, number) {
                return None;
            }
            confirmed = true;
        }
    }
    if let Some(id) = extract_number(&title) {
        if !matches_id(&id, number) {
            return None;
        }
        confirmed = true;
    }
    let canonical = attr(doc, "link[rel=canonical]", "href");
    let og_url = attr(doc, "meta[property='og:url']", "content");
    let mut result = CatalogMetadata {
        number: number.into(),
        title,
        source_language: Some(
            match source {
                "madou" | "madouqu" | "xiao_huang_shu" => "zh-CN",
                "airav_io" => "zh-TW",
                _ => "ja-JP",
            }
            .into(),
        ),
        ..Default::default()
    };
    if source == "carib" {
        static MOVIE_ID: OnceLock<regex::Regex> = OnceLock::new();
        let pattern = MOVIE_ID.get_or_init(|| {
            regex::Regex::new(r#"movie_id['"]?\s*:\s*['"](\d{6}-\d{3})['"]"#).unwrap()
        });
        for script in doc.select(&selector("script")?).take(48) {
            if let Some(id) = pattern.captures(&script.text().collect::<String>()) {
                if &id[1] != number {
                    return None;
                }
                confirmed = true;
            }
        }
        result.studio = "Caribbeancom".into();
        result.poster_url = format!("{base}/moviepages/{number}/images/jacket.jpg");
        result.thumb_url = format!("{base}/moviepages/{number}/images/l_l.jpg");
    }
    if source == "fc2" {
        let article = number.strip_prefix("FC2-PPV-")?;
        if first(doc, ".items_article_MainitemThumb img").is_none() {
            return None;
        }
        for url in [&canonical, &og_url] {
            if url.contains("/article/")
                && url.trim_end_matches('/').rsplit('/').next() != Some(article)
            {
                return None;
            }
        }
        confirmed = true;
    }
    for row in doc
        .select(&selector(
            "tr, .movie-info li, .video-item li, .single-video-meta, .movie-info .spec",
        )?)
        .take(MAX_LIST_ITEMS)
    {
        let label = node_text(row);
        if ["品番", "番号", "番號", "商品番号", "識別碼"]
            .iter()
            .any(|key| label.starts_with(*key))
        {
            if let Some(code) = extract_number(&label) {
                if !matches_id(&code, number) {
                    return None;
                }
                confirmed = true;
            }
        }
        let value = row
            .select(&selector("td:last-child, .spec-content, a")?)
            .next()
            .map(node_text)
            .unwrap_or_default();
        if label.starts_with("メーカー") || label.starts_with("片商") {
            result.studio = value;
        } else if label.starts_with("シリーズ") || label.starts_with("系列") {
            result.series = value;
        } else if label.starts_with("出演") || label.starts_with("ジャンル") {
            for link in row.select(&selector("a")?).take(64) {
                if label.starts_with("出演") {
                    push_actor(&mut result.actors, node_text(link), "Actor");
                } else {
                    push_unique(&mut result.genres, node_text(link));
                }
            }
        }
        if result.release_date.is_empty() {
            result.release_date = date(&label);
        }
    }
    if !confirmed && ![canonical, og_url].iter().any(|url| mentions(url, number)) {
        return None;
    }
    if result.poster_url.is_empty() {
        let gallery = attr(doc, "a[data-fancybox=gallery]", "href");
        let gallery = if gallery.contains("/samples/") { "" } else { gallery.as_str() };
        result.poster_url = image(
            base,
            &[
                &attr(doc, "#EnlargeImage", "href"),
                &attr(
                    doc,
                    "#video_jacket_img, .items_article_MainitemThumb img, .enlarge_image",
                    "src",
                ),
                &attr(doc, "meta[property='og:image']", "content"),
                &json_text(&data, &["image", "thumbnailUrl"]),
                data["thumbnailUrl"][0].as_str().unwrap_or_default(),
                gallery,
                &attr(doc, ".entry-content img, .article-content img", "src"),
            ],
        );
    }
    result.overview = [
        text(doc, ".video-info p, .movie-info [itemprop=description], #introduction dd p:not(.more), .entry-content p, .article-content p, .col.des, [itemprop=description]"),
        plain(&json_text(&data, &["description"])),
        attr(doc, "meta[property='og:description']", "content"),
        attr(doc, "meta[name=description]", "content"),
    ].into_iter().find(|value| !value.is_empty() && value != &result.title).unwrap_or_default();
    if result.release_date.is_empty() && source == "airav_io" {
        result.release_date = date(&text(doc, ".me-4"));
    }
    if result.release_date.is_empty() {
        result.release_date = date(
            &[
                text(doc, "#video_date .text, .items_article_softDevice, time"),
                json_text(&data, &["uploadDate", "datePublished"]),
                attr(doc, "meta[property='article:published_time']", "content"),
            ]
            .join(" "),
        );
    }
    if result.studio.is_empty() {
        result.studio = text(doc, "#video_maker a, .items_article_headerInfo li:last-child a, a[href*='tag?fid='], a[href*='/makers/']");
    }
    if result.series.is_empty() {
        result.series = text(doc, ".series a, a[href*='/series/']");
    }
    let actors = ".cast .star a, a[href*='actor?id='], a.actress, a[href*='/actresses/'], [itemprop=actor] [itemprop=name]";
    for node in doc.select(&selector(actors)?).take(64) {
        push_actor(&mut result.actors, node_text(node), "Actor");
    }
    for name in value_list(&data, &["actor", "actors"]) {
        push_actor(&mut result.actors, name, "Actor");
    }
    let genres = "#video_genres .genre a, a.tagTag, a[href*='tag?tid='], a[href*='/genres/'], a[href*='/tag/'], .single-video-meta a.btn-danger, .movie-info a.spec-item";
    crate::append_texts(doc, genres, &mut result.genres, 64);
    for name in value_list(&data, &["genre"]) {
        push_unique(&mut result.genres, name);
    }
    Some(result)
}
