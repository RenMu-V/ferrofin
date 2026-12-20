//! Explicit projections for the frozen GET-only 0.6 metadata world.
//!
//! That world predates RGBA watermark overlays. Its records otherwise have the
//! same shape as the current metadata world, but each `bindgen!` invocation
//! deliberately owns distinct Rust types.

use super::generated_metadata_v2::ferrofin::plugin::metadata_v2 as current;
use super::generated_metadata_v2_get_only::ferrofin::plugin::metadata_v2 as get_only;

pub(super) fn descriptor(descriptor: get_only::PluginDescriptor) -> current::PluginDescriptor {
    current::PluginDescriptor {
        id: descriptor.id,
        name: descriptor.name,
        version: descriptor.version,
        description: descriptor.description,
    }
}

pub(super) fn capabilities(
    declaration: get_only::CapabilityDeclaration,
) -> current::CapabilityDeclaration {
    current::CapabilityDeclaration {
        required: declaration.required,
        optional: declaration.optional,
        http_origins: declaration
            .http_origins
            .into_iter()
            .map(|grant| current::HttpOriginGrant {
                origin: grant.origin,
                credential_ids: grant.credential_ids,
            })
            .collect(),
    }
}

pub(super) fn schema(schema: get_only::ConfigSchema) -> current::ConfigSchema {
    current::ConfigSchema {
        version: schema.version,
        json_schema: schema.json_schema,
    }
}

pub(super) fn provider_info(info: get_only::ProviderInfo) -> current::ProviderInfo {
    current::ProviderInfo {
        name: info.name,
        supported_kinds: info.supported_kinds,
    }
}

pub(super) fn context(context: &current::LookupContext) -> get_only::LookupContext {
    get_only::LookupContext {
        item_id: context.item_id.clone(),
        item_kind: context.item_kind.clone(),
        title: context.title.clone(),
        original_title: context.original_title.clone(),
        sort_title: context.sort_title.clone(),
        production_year: context.production_year,
        premiere_date: context.premiere_date.clone(),
        filename: context.filename.clone(),
        path: context.path.clone(),
        path_scope: match &context.path_scope {
            current::PathScope::None => get_only::PathScope::None,
            current::PathScope::Filename => get_only::PathScope::Filename,
            current::PathScope::ReadOnlyPath => get_only::PathScope::ReadOnlyPath,
        },
        provider_ids: context
            .provider_ids
            .iter()
            .map(|id| get_only::ProviderId {
                provider: id.provider.clone(),
                id: id.id.clone(),
            })
            .collect(),
        library: get_only::LibraryContext {
            library_id: context.library.library_id.clone(),
            collection_type: context.library.collection_type.clone(),
            refresh_kind: match &context.library.refresh_kind {
                current::RefreshKind::Scan => get_only::RefreshKind::Scan,
                current::RefreshKind::Identify => get_only::RefreshKind::Identify,
                current::RefreshKind::MetadataOnly => get_only::RefreshKind::MetadataOnly,
                current::RefreshKind::Backfill => get_only::RefreshKind::Backfill,
            },
            preferred_language: context.library.preferred_language.clone(),
            preferred_country: context.library.preferred_country.clone(),
        },
    }
}

pub(super) fn search_request(request: &current::SearchRequest) -> get_only::SearchRequest {
    get_only::SearchRequest {
        item_kind: request.item_kind.clone(),
        title: request.title.clone(),
        original_title: request.original_title.clone(),
        year: request.year,
        provider_ids: request
            .provider_ids
            .iter()
            .map(|id| get_only::ProviderId {
                provider: id.provider.clone(),
                id: id.id.clone(),
            })
            .collect(),
        preferred_language: request.preferred_language.clone(),
        limit: request.limit,
    }
}

pub(super) fn search_result(hit: get_only::SearchResult) -> current::SearchResult {
    current::SearchResult {
        title: hit.title,
        original_title: hit.original_title,
        sort_title: hit.sort_title,
        year: hit.year,
        premiere_date: hit.premiere_date,
        provider_ids: provider_ids(hit.provider_ids),
        result_language: hit.result_language,
        overview: hit.overview,
        image_url: hit.image_url,
    }
}

pub(super) fn metadata(value: get_only::MetadataResult) -> current::MetadataResult {
    current::MetadataResult {
        title: value.title,
        original_title: value.original_title,
        sort_title: value.sort_title,
        premiere_date: value.premiere_date,
        result_language: value.result_language,
        people: value
            .people
            .into_iter()
            .map(|person| current::Person {
                name: person.name,
                kind: match person.kind {
                    get_only::PersonKind::Actor => current::PersonKind::Actor,
                    get_only::PersonKind::Director => current::PersonKind::Director,
                    get_only::PersonKind::Writer => current::PersonKind::Writer,
                    get_only::PersonKind::Producer => current::PersonKind::Producer,
                    get_only::PersonKind::Composer => current::PersonKind::Composer,
                    get_only::PersonKind::GuestStar => current::PersonKind::GuestStar,
                    get_only::PersonKind::Other => current::PersonKind::Other,
                },
                role: person.role,
                provider_ids: provider_ids(person.provider_ids),
            })
            .collect(),
        overview: value.overview,
        production_year: value.production_year,
        community_rating: value.community_rating,
        genres: value.genres,
        provider_ids: provider_ids(value.provider_ids),
        tagline: value.tagline,
        studios: value.studios,
        tags: value.tags,
        official_rating: value.official_rating,
        end_date: value.end_date,
    }
}

fn provider_ids(ids: Vec<get_only::ProviderId>) -> Vec<current::ProviderId> {
    ids.into_iter()
        .map(|id| current::ProviderId {
            provider: id.provider,
            id: id.id,
        })
        .collect()
}

pub(super) fn artwork(candidate: get_only::ArtworkCandidate) -> current::ArtworkCandidate {
    current::ArtworkCandidate {
        id: candidate.id,
        kind: match candidate.kind {
            get_only::ImageKind::Primary => current::ImageKind::Primary,
            get_only::ImageKind::Art => current::ImageKind::Art,
            get_only::ImageKind::Backdrop => current::ImageKind::Backdrop,
            get_only::ImageKind::Banner => current::ImageKind::Banner,
            get_only::ImageKind::Logo => current::ImageKind::Logo,
            get_only::ImageKind::Thumb => current::ImageKind::Thumb,
            get_only::ImageKind::Disc => current::ImageKind::Disc,
            get_only::ImageKind::Box => current::ImageKind::Box,
            get_only::ImageKind::Profile => current::ImageKind::Profile,
        },
        url: candidate.url,
        thumbnail_url: candidate.thumbnail_url,
        width: candidate.width,
        height: candidate.height,
        language: candidate.language,
        community_rating: candidate.community_rating,
        vote_count: candidate.vote_count,
        processing: candidate
            .processing
            .map(|plan| current::ImageProcessingPlan {
                max_width: plan.max_width,
                max_height: plan.max_height,
                fit: match plan.fit {
                    get_only::ImageFit::Contain => current::ImageFit::Contain,
                    get_only::ImageFit::Cover => current::ImageFit::Cover,
                    get_only::ImageFit::CenterCrop => current::ImageFit::CenterCrop,
                    get_only::ImageFit::SmartCrop => current::ImageFit::SmartCrop,
                },
                watermark: plan.watermark.map(|mark| current::Watermark {
                    text: mark.text,
                    // The frozen world has no overlay field. Do not invent pixels;
                    // the existing text renderer handles its watermark instead.
                    rgba_overlay: None,
                    position: match mark.position {
                        get_only::WatermarkPosition::TopLeft => current::WatermarkPosition::TopLeft,
                        get_only::WatermarkPosition::TopRight => {
                            current::WatermarkPosition::TopRight
                        }
                        get_only::WatermarkPosition::BottomLeft => {
                            current::WatermarkPosition::BottomLeft
                        }
                        get_only::WatermarkPosition::BottomRight => {
                            current::WatermarkPosition::BottomRight
                        }
                        get_only::WatermarkPosition::Center => current::WatermarkPosition::Center,
                    },
                    opacity: mark.opacity,
                    margin_pixels: mark.margin_pixels,
                }),
            }),
    }
}

#[cfg(test)]
mod tests {
    use super::{artwork, current, get_only};

    #[test]
    fn get_only_artwork_preserves_its_fields_and_has_no_rgba_overlay() {
        let converted = artwork(get_only::ArtworkCandidate {
            id: "poster".into(),
            kind: get_only::ImageKind::Logo,
            url: "https://images.example/poster.png".into(),
            thumbnail_url: Some("https://images.example/thumb.png".into()),
            width: Some(640),
            height: Some(360),
            language: Some("en".into()),
            community_rating: Some(8.5),
            vote_count: Some(10),
            processing: Some(get_only::ImageProcessingPlan {
                max_width: Some(320),
                max_height: Some(180),
                fit: get_only::ImageFit::SmartCrop,
                watermark: Some(get_only::Watermark {
                    text: "OK".into(),
                    position: get_only::WatermarkPosition::BottomRight,
                    opacity: 0.5,
                    margin_pixels: 12,
                }),
            }),
        });

        assert_eq!(converted.id, "poster");
        assert!(matches!(converted.kind, current::ImageKind::Logo));
        assert_eq!(converted.url, "https://images.example/poster.png");
        assert_eq!(
            converted.thumbnail_url.as_deref(),
            Some("https://images.example/thumb.png")
        );
        assert_eq!(converted.width, Some(640));
        assert_eq!(converted.height, Some(360));
        assert_eq!(converted.language.as_deref(), Some("en"));
        assert!(
            converted
                .community_rating
                .is_some_and(|rating| (rating - 8.5).abs() <= f64::EPSILON)
        );
        assert_eq!(converted.vote_count, Some(10));
        let plan = converted.processing.expect("processing plan is preserved");
        assert_eq!(plan.max_width, Some(320));
        assert_eq!(plan.max_height, Some(180));
        assert!(matches!(plan.fit, current::ImageFit::SmartCrop));
        let mark = plan.watermark.expect("watermark is preserved");
        assert_eq!(mark.text, "OK");
        assert!(mark.rgba_overlay.is_none());
        assert!(matches!(
            mark.position,
            current::WatermarkPosition::BottomRight
        ));
        assert!((mark.opacity - 0.5).abs() <= f32::EPSILON);
        assert_eq!(mark.margin_pixels, 12);
    }
}
