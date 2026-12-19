//! The 0.6 conformance guest. The integration test supplies an ephemeral HTTP
//! origin at build time, so the guest declares exactly the port it will use.
wit_bindgen::generate!({
    path: "../../crates/ferrofin-wasm/wit/ferrofin-plugin-v0.6.wit",
    world: "metadata-provider-v2",
});

use ferrofin::plugin::metadata_v2::*;

struct Provider;

fn origin() -> &'static str {
    option_env!("FERROFIN_TEST_ORIGIN").unwrap_or("https://example.org")
}

fn ids() -> Vec<ProviderId> {
    vec![ProviderId {
        provider: "Tmdb".into(),
        id: "42".into(),
    }]
}

fn hit(title: String) -> SearchResult {
    SearchResult {
        title,
        original_title: None,
        sort_title: None,
        year: Some(2024),
        premiere_date: Some("2024-03-02".into()),
        provider_ids: ids(),
        result_language: Some("ja-JP".into()),
        overview: None,
        image_url: None,
    }
}

impl Guest for Provider {
    fn descriptor() -> PluginDescriptor {
        PluginDescriptor {
            id: "ce552204-841d-4488-904e-15fb96910006".into(),
            name: "Metadata v2".into(),
            version: "1.0.0".into(),
            description: "Metadata and artwork conformance".into(),
        }
    }

    fn default_config() -> String {
        r#"{"Title":"Default"}"#.into()
    }

    fn provider_info() -> Option<ProviderInfo> {
        Some(ProviderInfo {
            name: "ExampleDb".into(),
            supported_kinds: vec!["Movie".into()],
        })
    }

    fn capabilities() -> CapabilityDeclaration {
        CapabilityDeclaration {
            required: vec![option_env!("FERROFIN_TEST_REQUIRED")
                .unwrap_or("metadata.lookup.v2")
                .into()],
            optional: vec!["future.optional".into()],
            http_origins: vec![HttpOriginGrant {
                origin: origin().into(),
                credential_ids: vec![],
            }],
        }
    }

    fn config_schema() -> ConfigSchema {
        ConfigSchema {
            version: 2,
            json_schema: r#"{"type":"object","additionalProperties":false,"required":["Title"],"properties":{"Title":{"type":"string","minLength":2}}}"#.into(),
        }
    }

    fn migrate_config(from_version: u32, config_json: String) -> Result<String, String> {
        if from_version != 1 {
            return Err("unsupported version".into());
        }
        Ok(config_json.replace("\"Name\"", "\"Title\""))
    }

    fn identify(context: LookupContext, _: String) -> Result<Vec<SearchResult>, String> {
        Ok(vec![hit(format!("identified {}", context.item_id))])
    }

    fn search(request: SearchRequest, _: String) -> Result<Vec<SearchResult>, String> {
        Ok(vec![hit(format!(
            "search {}",
            request.title.unwrap_or_default()
        ))])
    }

    fn metadata_lookup_v2(
        context: LookupContext,
        config: String,
    ) -> Result<Option<MetadataResult>, String> {
        if context.path.is_some()
            || context
                .filename
                .as_deref()
                .is_some_and(|s| s.contains(['/', '\\']))
        {
            return Err("unexpected path".into());
        }
        if context.title.as_deref() == Some("trap") {
            panic!("test trap");
        }
        let overview = if context.title.as_deref() == Some("network") {
            let response = ferrofin::plugin::http::get(&format!("{}/metadata", origin()), None)?;
            String::from_utf8(response.body).map_err(|_| "invalid UTF-8")?
        } else if context.title.as_deref() == Some("translate") {
            let response = ferrofin::plugin::http::post_json(&format!("{}/translate", origin()), None,
                r#"{"title":"原题","overview":"原简介"}"#)?;
            String::from_utf8(response.body).map_err(|_| "invalid UTF-8")?
        } else {
            config
        };
        Ok(Some(MetadataResult {
            title: Some("Localized title".into()),
            original_title: Some("Original title".into()),
            sort_title: Some("Localized, The".into()),
            premiere_date: Some("2024-03-02".into()),
            result_language: context.library.preferred_language,
            people: vec![Person {
                name: "Actor One".into(),
                kind: PersonKind::Actor,
                role: Some("Lead".into()),
                provider_ids: ids(),
            }],
            overview: Some(overview),
            production_year: Some(2024),
            community_rating: Some(8.0),
            genres: vec!["Drama".into()],
            provider_ids: ids(),
            tagline: context.filename,
            studios: vec![],
            tags: vec![],
            official_rating: None,
            end_date: None,
        }))
    }

    fn artwork_candidates_v2(
        _: LookupContext,
        wanted: Vec<String>,
        _: String,
    ) -> Result<Vec<ArtworkCandidate>, String> {
        if !wanted.is_empty() && !wanted.iter().any(|t| t == "Primary") {
            return Ok(vec![]);
        }
        Ok(["missing", "poster"]
            .into_iter()
            .map(|id| ArtworkCandidate {
                id: id.into(),
                kind: ImageKind::Primary,
                url: format!("{}/{id}", origin()),
                thumbnail_url: Some(format!("{}/thumb", origin())),
                width: Some(80),
                height: Some(40),
                language: Some("en".into()),
                community_rating: Some(8.5),
                vote_count: Some(10),
                processing: Some(ImageProcessingPlan {
                    max_width: Some(32),
                    max_height: Some(32),
                    fit: ImageFit::CenterCrop,
                    watermark: Some(Watermark {
                        text: "OK".into(),
                        rgba_overlay: None,
                        position: WatermarkPosition::TopLeft,
                        opacity: 1.0,
                        margin_pixels: 1,
                    }),
                }),
            })
            .collect())
    }
}

export!(Provider);
