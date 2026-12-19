//! Projections between the versioned component types and the provider seam.

use crate::bindings::metadata_v2::metadata_v2 as wire;
use ferrofin_traits::providers;
use std::sync::Weak;

#[derive(Debug)]
pub(crate) struct Migration(pub Weak<crate::LoadedPlugin>);

#[async_trait::async_trait]
impl ferrofin_traits::plugins::PluginConfigMigration for Migration {
    async fn migrate(&self, version: u32, value: &mut serde_json::Value) -> Result<(), String> {
        let plugin = self.0.upgrade().ok_or("plugin runtime unavailable")?;
        let input = value.to_string();
        let output = plugin
            .runtime
            .metadata_v2(move |instance, store| {
                // A settings read can migrate even a disabled plugin. It never
                // grants network access, including when the call traps.
                let policy = std::mem::take(&mut store.data_mut().egress);
                let output = instance.call_migrate_config(&mut *store, version, &input);
                store.data_mut().egress = policy;
                output
            })
            .await?;
        *value = serde_json::from_str(&output).map_err(|_| "migration returned invalid JSON")?;
        Ok(())
    }
}

fn wire_ids(ids: &[(String, String)]) -> Vec<wire::ProviderId> {
    ids.iter()
        .map(|(provider, id)| wire::ProviderId {
            provider: provider.clone(),
            id: id.clone(),
        })
        .collect()
}

fn ids(ids: Vec<wire::ProviderId>) -> Vec<(String, String)> {
    ids.into_iter().map(|id| (id.provider, id.id)).collect()
}

pub(crate) fn context(c: &providers::DynamicMetadataLookupContext) -> wire::LookupContext {
    use providers::DynamicMetadataRefreshKind as Kind;
    let item = &c.lookup;
    let filename = c
        .filename
        .as_deref()
        .or(item.path.as_deref())
        .and_then(|s| s.rsplit(['/', '\\']).next())
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    wire::LookupContext {
        item_id: item.item_id.to_string(),
        item_kind: item.kind.clone(),
        title: (!item.name.is_empty()).then(|| item.name.clone()),
        original_title: c.original_title.clone(),
        sort_title: c.sort_title.clone(),
        production_year: item.production_year,
        premiere_date: c.premiere_date.clone(),
        path: None,
        path_scope: if filename.is_some() {
            wire::PathScope::Filename
        } else {
            wire::PathScope::None
        },
        filename,
        provider_ids: wire_ids(&item.provider_ids),
        library: wire::LibraryContext {
            library_id: c.library_id.map(|id| id.to_string()),
            collection_type: c.collection_type.clone(),
            refresh_kind: match c.refresh_kind {
                Kind::Scan => wire::RefreshKind::Scan,
                Kind::Identify => wire::RefreshKind::Identify,
                Kind::MetadataOnly => wire::RefreshKind::MetadataOnly,
                Kind::Backfill => wire::RefreshKind::Backfill,
            },
            preferred_language: c.preferred_language.clone(),
            preferred_country: c.preferred_country.clone(),
        },
    }
}

pub(crate) fn search_request(
    request: &providers::DynamicMetadataSearchRequest,
) -> wire::SearchRequest {
    wire::SearchRequest {
        item_kind: request.kind.clone(),
        title: request.title.clone(),
        original_title: request.original_title.clone(),
        year: request.year,
        provider_ids: wire_ids(&request.provider_ids),
        preferred_language: request.preferred_language.clone(),
        limit: request.limit.min(100),
    }
}

pub(crate) fn hit(
    provider: &crate::WasmMetadataProvider,
    hit: wire::SearchResult,
) -> providers::DynamicMetadataSearchResult {
    providers::DynamicMetadataSearchResult {
        title: hit.title,
        original_title: hit.original_title,
        sort_title: hit.sort_title,
        year: hit.year,
        premiere_date: hit.premiere_date,
        provider_ids: ids(hit.provider_ids),
        result_language: hit.result_language,
        overview: hit.overview,
        image_url: hit.image_url.filter(|url| provider.allows_image_url(url)),
    }
}

pub(crate) fn metadata(m: wire::MetadataResult) -> providers::DynamicMetadataResultV2 {
    use wire::PersonKind;
    providers::DynamicMetadataResultV2 {
        base: providers::DynamicMetadataResult {
            overview: m.overview,
            production_year: m.production_year,
            community_rating: m.community_rating,
            genres: m.genres,
            provider_ids: ids(m.provider_ids),
            tagline: m.tagline,
            studios: m.studios,
            tags: m.tags,
            official_rating: m.official_rating,
            end_date: m.end_date,
        },
        title: m.title,
        original_title: m.original_title,
        sort_title: m.sort_title,
        premiere_date: m.premiere_date,
        result_language: m.result_language,
        people: m
            .people
            .into_iter()
            .map(|p| providers::DynamicMetadataPerson {
                name: p.name,
                role: p.role,
                provider_ids: ids(p.provider_ids),
                person_type: Some(
                    match p.kind {
                        PersonKind::Actor => "Actor",
                        PersonKind::Director => "Director",
                        PersonKind::Writer => "Writer",
                        PersonKind::Producer => "Producer",
                        PersonKind::Composer => "Composer",
                        PersonKind::GuestStar => "GuestStar",
                        PersonKind::Other => "Other",
                    }
                    .to_owned(),
                ),
            })
            .collect(),
    }
}
