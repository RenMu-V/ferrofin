use crate::{
    append_texts, candidate_from_raw, catalog_id_matches, extract_number, is_challenge_document,
    json_names, json_text, parse_html, public_url, push_actor, selector, text_content,
    CatalogMetadata, Config, Engine, Response, Transport, MAX_LIST_ITEMS, MAX_TEXT_BYTES,
};
use scraper::{ElementRef, Html};
use serde_json::{json, Value};
use url::Url;

impl<T: Transport> Engine<T> {
    pub(super) fn scrape_jav321(
        &self,
        config: &Config,
        base: &str,
        number: &str,
    ) -> Result<Option<CatalogMetadata>, String> {
        let query = form_body(&[("sn", number)]);
        let Some(response) =
            self.catalog_post(config, "jav321", &format!("{base}/search"), |url, id| {
                self.transport.post_form(url, id, query.as_bytes())
            })?
        else {
            return Ok(None);
        };
        let html = catalog_html(&response)?;
        let document = Html::parse_document(&html);
        let Some(panel) = first(&document, ".panel.panel-info") else {
            return Ok(None);
        };
        let Some(heading) = first(&document, ".panel-heading h3") else {
            return Ok(None);
        };
        let title = heading
            .children()
            .filter_map(|node| {
                if let Some(element) = ElementRef::wrap(node) {
                    (element.value().name() != "small").then(|| element.text().collect::<String>())
                } else {
                    node.value().as_text().map(|text| str::to_owned(text))
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        let mut result = CatalogMetadata {
            number: number.into(),
            title: text_content(&title, MAX_TEXT_BYTES),
            source_language: Some("ja-JP".into()),
            external_ids: vec![("Jav321".into(), number.into())],
            ..Default::default()
        };

        let Some(fields) = selector(".panel-body .col-md-9 b") else {
            return Ok(None);
        };
        let mut matched = false;
        for field in panel.select(&fields).take(MAX_LIST_ITEMS) {
            let label = element_text(field, 128);
            let mut value = String::new();
            let mut links = Vec::new();
            for node in field.next_siblings().take(MAX_LIST_ITEMS) {
                if let Some(element) = ElementRef::wrap(node) {
                    if matches!(element.value().name(), "br" | "b") {
                        break;
                    }
                    let text = element_text(element, 512);
                    if element.value().name() == "a" {
                        links.push(text.clone());
                    }
                    value.push_str(&text);
                } else if let Some(text) = node.value().as_text() {
                    value.push_str(text);
                }
            }
            let value = text_content(value.trim_start_matches([':', '：', ' ']), 512);
            match label.trim_end_matches([':', '：']) {
                "品番" => matched = same_catalog_number(&value, number),
                "メーカー" => result.studio = value,
                "シリーズ" => result.series = value,
                "発売日" | "配信開始日" => {
                    result.release_date = value.chars().take(10).collect()
                }
                "ジャンル" => {
                    for tag in links {
                        crate::push_unique(&mut result.genres, tag);
                    }
                }
                "出演者" => {
                    for name in links {
                        push_actor(&mut result.actors, name, "Actor");
                    }
                }
                _ => {}
            }
        }
        if !matched || result.title.is_empty() {
            return Ok(None);
        }

        if let Some(blocks) = selector(".panel-body > .row > .col-md-12") {
            result.overview = panel
                .select(&blocks)
                .take(32)
                .map(|block| {
                    let text = block
                        .children()
                        .filter_map(|node| node.value().as_text())
                        .map(|text| text.to_string())
                        .collect::<Vec<_>>()
                        .join(" ");
                    text_content(&text, MAX_TEXT_BYTES)
                })
                .find(|text| !text.is_empty())
                .unwrap_or_default();
        }
        result.poster_url = first(&document, ".panel-body .col-md-3 img.img-responsive")
            .and_then(|node| node.value().attr("src"))
            .map(|raw| candidate_from_raw(raw, base))
            .unwrap_or_default();
        Ok(Some(result))
    }

    pub(super) fn scrape_7mmtv(
        &self,
        config: &Config,
        base: &str,
        number: &str,
    ) -> Result<Option<CatalogMetadata>, String> {
        let endpoint = format!("{base}/zh/searchform_search/all/index.html");
        let query = form_body(&[
            ("search_keyword", number),
            ("search_type", "searchall"),
            ("op", "search"),
        ]);
        let Some(search) = self.catalog_post(config, "7mmtv", &endpoint, |url, id| {
            self.transport.post_form(url, id, query.as_bytes())
        })?
        else {
            return Ok(None);
        };
        let html = catalog_html(&search)?;
        let document = Html::parse_document(&html);
        let origin = Url::parse(base).map_err(|_| "invalid 7mmtv origin")?;
        let Some(links) = selector("a[href*='_content/']") else {
            return Ok(None);
        };
        let mut checked = Vec::new();
        for link in document.select(&links).take(MAX_LIST_ITEMS) {
            let Some(href) = link.value().attr("href") else {
                continue;
            };
            let title = link.value().attr("title").unwrap_or_default();
            if ![href, title, &element_text(link, MAX_TEXT_BYTES)]
                .iter()
                .any(|value| extract_number(value).as_deref() == Some(number))
            {
                continue;
            }
            let Ok(url) = origin.join(href) else {
                continue;
            };
            if url.origin() != origin.origin() || checked.contains(&url) {
                continue;
            }
            checked.push(url.clone());
            if let Some(detail) = self.fetch_source(config, "7mmtv", url.as_str())? {
                if let Some(metadata) = parse_7mmtv_detail(&catalog_html(&detail)?, base, number) {
                    return Ok(Some(metadata));
                }
            }
            if checked.len() == 3 {
                break;
            }
        }
        Ok(None)
    }

    pub(super) fn scrape_dmm(
        &self,
        config: &Config,
        base: &str,
        number: &str,
    ) -> Result<Option<CatalogMetadata>, String> {
        let endpoint = format!("{base}/graphql");
        if !self.transport.proxy_configured(&endpoint) {
            return Ok(None);
        }
        let Some((prefix, digits)) = number.split_once('-') else {
            return Ok(None);
        };
        if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Ok(None);
        }
        let prefix = prefix.to_ascii_lowercase();
        let padded = format!("{prefix}{digits:0>5}");
        let unpadded = format!("{prefix}{digits}");
        for cid in
            std::iter::once(&padded).chain(std::iter::once(&unpadded).filter(|cid| *cid != &padded))
        {
            let body = json!({
                "operationName": "FetchDigitalContent",
                "variables": { "id": cid },
                "query": "query FetchDigitalContent($id: ID!) { ppvContent(id: $id) { title description deliveryStartDate actresses { name } series { name } maker { name } genres { name } packageImage { largeUrl mediumUrl } } }"
            }).to_string();
            let Some(response) = self.catalog_post(config, "dmm", &endpoint, |url, id| {
                self.transport.post_json(url, id, body.as_bytes())
            })?
            else {
                continue;
            };
            let value: Value =
                serde_json::from_slice(&response.body).map_err(|_| "invalid DMM JSON")?;
            let Some(content) = value
                .pointer("/data/ppvContent")
                .filter(|value| value.is_object())
            else {
                if value.get("errors").is_some() {
                    return Err("DMM catalog API returned an error".into());
                }
                continue;
            };
            if let Some(metadata) = dmm_metadata(content, base, number) {
                return Ok(Some(metadata));
            }
        }
        Ok(None)
    }

    fn catalog_post(
        &self,
        config: &Config,
        source: &str,
        url: &str,
        send: impl Fn(&str, Option<&str>) -> Result<Response, String>,
    ) -> Result<Option<Response>, String> {
        let url = public_url(url).ok_or("invalid catalog URL")?;
        let credential = config.source_credential(source, &url);
        self.fetch_retry_with(config.source_retries(source), || {
            send(url.as_str(), credential.id.as_deref())
        })
        .map_err(|error| match credential.diagnostic {
            Some(diagnostic) => format!("{error}; {diagnostic}"),
            None => error,
        })
    }
}

fn form_body(fields: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish()
}

fn catalog_html(response: &Response) -> Result<String, String> {
    let html = parse_html(&response.body)?;
    if is_challenge_document(&Html::parse_document(&html)) {
        return Err("challenge page".into());
    }
    Ok(html)
}

fn first<'a>(document: &'a Html, css: &str) -> Option<ElementRef<'a>> {
    document.select(&selector(css)?).next()
}

fn element_text(element: ElementRef<'_>, max: usize) -> String {
    text_content(&element.text().collect::<Vec<_>>().join(" "), max)
}

fn same_catalog_number(value: &str, number: &str) -> bool {
    extract_number(value).as_deref() == Some(number) || catalog_id_matches(value, number)
}

fn parse_7mmtv_detail(html: &str, base: &str, number: &str) -> Option<CatalogMetadata> {
    let document = Html::parse_document(html);
    let scripts = selector("script[type='application/ld+json']")?;
    let data = document
        .select(&scripts)
        .take(16)
        .filter_map(|script| serde_json::from_str::<Value>(&script.text().collect::<String>()).ok())
        .find(|data| {
            data["identifier"]
                .as_str()
                .is_some_and(|id| same_catalog_number(id, number))
        })?;
    let title = json_text(&data, &["name"]);
    if title.is_empty() {
        return None;
    }
    let mut overview = json_text(&data, &["description"]);
    let catalog_summary = overview.split_once(',').is_some_and(|(id, rest)| {
        same_catalog_number(id, number)
            && rest
                .trim_start()
                .strip_prefix(&title)
                .is_some_and(|suffix| {
                    suffix.trim().is_empty() || suffix.trim_start().starts_with(',')
                })
    });
    if overview == title || catalog_summary {
        overview = first(
            &document,
            ".fullvideo-description, .fullvideo-details [itemprop=description]",
        )
        .map(|node| element_text(node, MAX_TEXT_BYTES))
        .filter(|value| value != &title)
        .unwrap_or_default();
    }
    let mut genres = data["genre"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_LIST_ITEMS)
        .filter_map(Value::as_str)
        .map(|tag| text_content(tag, 512))
        .collect::<Vec<_>>();
    append_texts(
        &document,
        ".fullvideo-details a[href*='_category/']",
        &mut genres,
        MAX_LIST_ITEMS,
    );
    let mut actors = Vec::new();
    for name in json_names(&data, "actor", &["name"]) {
        push_actor(&mut actors, name, "Actor");
    }
    let poster = data["thumbnailUrl"]
        .as_str()
        .or_else(|| data["image"].as_str())
        .map(|raw| candidate_from_raw(raw, base))
        .unwrap_or_default();
    Some(CatalogMetadata {
        number: number.into(),
        title,
        overview,
        genres,
        actors,
        poster_url: poster,
        release_date: json_text(&data, &["uploadDate"]).chars().take(10).collect(),
        studio: json_text(&data["productionCompany"], &["name"]),
        source_language: Some("zh-TW".into()),
        external_ids: vec![("7mmtv".into(), number.into())],
        ..Default::default()
    })
}

fn dmm_metadata(content: &Value, base: &str, number: &str) -> Option<CatalogMetadata> {
    let title = json_text(content, &["title"]);
    if title.is_empty() {
        return None;
    }
    let overview = json_text(content, &["description"]);
    let overview = Html::parse_fragment(&overview);
    let mut actors = Vec::new();
    for name in json_names(content, "actresses", &["name"]) {
        push_actor(&mut actors, name, "Actor");
    }
    Some(CatalogMetadata {
        number: number.into(),
        title,
        overview: element_text(overview.root_element(), MAX_TEXT_BYTES),
        release_date: json_text(content, &["deliveryStartDate"])
            .chars()
            .take(10)
            .collect(),
        studio: json_text(&content["maker"], &["name"]),
        series: json_text(&content["series"], &["name"]),
        genres: json_names(content, "genres", &["name"]),
        actors,
        poster_url: candidate_from_raw(
            &json_text(&content["packageImage"], &["largeUrl", "mediumUrl"]),
            base,
        ),
        source_language: Some("ja-JP".into()),
        external_ids: vec![("DMM".into(), number.into())],
        ..Default::default()
    })
}
