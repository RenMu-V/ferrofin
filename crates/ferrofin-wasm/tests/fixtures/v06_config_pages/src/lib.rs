//! Minimal UI-world component used to exercise host config-page registration.
wit_bindgen::generate!({
    path: "wit/ferrofin-plugin-v0.6.wit",
    world: "metadata-provider-v2-config-pages",
});

use ferrofin::plugin::metadata_v2::*;

struct Provider;

impl Guest for Provider {
    fn descriptor() -> PluginDescriptor {
        PluginDescriptor {
            id: "95e4f62f-d44e-49a3-bce7-413fcd726001".into(),
            name: "Config Pages Fixture".into(),
            version: "1.0.0".into(),
            description: "Exercises the UI-capable metadata world".into(),
        }
    }

    fn default_config() -> String {
        "{}".into()
    }

    fn config_pages() -> Vec<ConfigPage> {
        vec![ConfigPage {
            name: "settings.html".into(),
            content: b"<div data-role=\"page\">Fixture settings</div>".to_vec(),
            enable_in_main_menu: true,
        }]
    }

    fn provider_info() -> Option<ProviderInfo> {
        None
    }

    fn capabilities() -> CapabilityDeclaration {
        CapabilityDeclaration {
            required: vec!["metadata.lookup.v2".into(), "config.pages.v1".into()],
            optional: vec![],
            http_origins: vec![],
        }
    }

    fn config_schema() -> ConfigSchema {
        ConfigSchema {
            version: 1,
            json_schema: r#"{"type":"object"}"#.into(),
        }
    }

    fn migrate_config(_: u32, config_json: String) -> Result<String, String> {
        Ok(config_json)
    }

    fn identify(_: LookupContext, _: String) -> Result<Vec<SearchResult>, String> {
        Ok(vec![])
    }

    fn search(_: SearchRequest, _: String) -> Result<Vec<SearchResult>, String> {
        Ok(vec![])
    }

    fn metadata_lookup_v2(_: LookupContext, _: String) -> Result<Option<MetadataResult>, String> {
        Ok(None)
    }

    fn artwork_candidates_v2(
        _: LookupContext,
        _: Vec<String>,
        _: String,
    ) -> Result<Vec<ArtworkCandidate>, String> {
        Ok(vec![])
    }
}

export!(Provider);
