//! Generated component-model bindings for the `ferrofin:plugin` world, plus
//! the host-side state each plugin [`Store`](wasmtime::Store) carries.
//!
//! The [`bindgen!`](wasmtime::component::bindgen) macro turns
//! `wit/ferrofin-plugin.wit` into typed Rust: the [`Plugin`] world struct
//! (typed wrappers over the guest's exports) and the
//! `host::Host` trait this module implements
//! for [`HostState`]. Synchronous bindings are deliberate: every guest call
//! already runs on the plugin's dedicated runtime thread (see
//! [`runtime`](crate::runtime)), so async plumbing here would buy nothing.

#![allow(
    clippy::missing_errors_doc,
    clippy::multiple_bound_locations,
    clippy::ptr_arg
)]

use tracing::{debug, error, info, trace, warn};
use wasmtime::StoreLimits;
use wasmtime::component::bindgen;
use wasmtime_wasi::p2::bindings::clocks::monotonic_clock;

/// The bindgen output — a generated module tree we cannot document item-by-
/// item, hence the lint carve-outs (the WIT file carries the real docs).
#[allow(missing_docs, clippy::pedantic, clippy::all)]
mod generated {
    use super::bindgen;
    bindgen!({
        path: "wit/ferrofin-plugin.wit",
        world: "plugin",
    });
}

/// Bindings for the independently versioned metadata extension contract.
/// Keeping a separate world prevents the 0.6 records from changing the
/// canonical types generated for the frozen 0.5 guest world.
#[allow(missing_docs, clippy::pedantic, clippy::all)]
mod generated_metadata_v2 {
    use super::bindgen;
    bindgen!({
        path: "wit/ferrofin-plugin-v0.6.wit",
        world: "metadata-provider-v2",
    });
}

/// Bindings for the UI-capable 0.6 world. It imports the same package IDs and
/// interface definitions as `metadata-provider-v2`, so the host registers
/// those imports once through `generated_metadata_v2` above.
#[allow(missing_docs, clippy::pedantic, clippy::all)]
mod generated_metadata_v2_config_pages {
    use super::bindgen;
    bindgen!({
        path: "wit/ferrofin-plugin-v0.6.wit",
        world: "metadata-provider-v2-config-pages",
    });
}

/// Bindings for the frozen 0.6 world deployed before JSON POST and RGBA
/// watermark overlays were added. The canonical HTTP import is a superset of
/// this world's GET-only import, so no second linker registration is needed.
#[allow(missing_docs, clippy::pedantic, clippy::all)]
mod generated_metadata_v2_get_only {
    use super::bindgen;
    bindgen!({
        path: "wit/compat/ferrofin-plugin-v0.6-get-only.wit",
        world: "metadata-provider-v2",
    });
}

mod metadata_v2_get_only;

pub use generated::Plugin;
pub use generated::ferrofin::plugin::host;
pub use generated::ferrofin::plugin::types;

/// The 0.6 metadata extension binding. Runtime dispatch is selected only
/// after a component is inspected for this world's actual exports.
#[allow(missing_docs)]
pub mod metadata_v2 {
    pub use super::generated_metadata_v2::ferrofin::plugin::{http, metadata_v2};

    use super::generated_metadata_v2_config_pages::ferrofin::plugin::metadata_v2 as config_pages_types;
    use super::{
        HostState, generated_metadata_v2, generated_metadata_v2_config_pages,
        generated_metadata_v2_get_only, metadata_v2_get_only as get_only,
    };
    use wasmtime::Store;
    use wasmtime::component::{Component, Linker, TypedFunc};

    type BaseWorld = generated_metadata_v2::MetadataProviderV2;
    type ConfigPagesWorld = generated_metadata_v2_config_pages::MetadataProviderV2ConfigPages;
    type ConfigPagesIndices =
        generated_metadata_v2_config_pages::MetadataProviderV2ConfigPagesIndices;
    type GetOnlyWorld = generated_metadata_v2_get_only::MetadataProviderV2;
    type VideoArtwork = TypedFunc<
        (
            metadata_v2::LookupContext,
            Vec<String>,
            String,
            Option<(u32, u32)>,
        ),
        (Result<Vec<metadata_v2::ArtworkCandidate>, String>,),
    >;

    enum World {
        Base(BaseWorld),
        ConfigPages(ConfigPagesWorld),
        GetOnly(GetOnlyWorld),
    }

    /// The 0.6 metadata adapter over the supported world shapes.
    pub struct MetadataProviderV2 {
        world: World,
        video_artwork: Option<VideoArtwork>,
    }

    impl MetadataProviderV2 {
        /// Adds the shared 0.6 imports once to a linker.
        pub fn add_to_linker<T: 'static, U: 'static>(
            linker: &mut wasmtime::component::Linker<T>,
            get: fn(&mut T) -> U::Data<'_>,
        ) -> wasmtime::Result<()>
        where
            U: wasmtime::component::HasData,
            for<'a> U::Data<'a>: http::Host + metadata_v2::Host,
        {
            BaseWorld::add_to_linker::<T, U>(linker, get)
        }

        /// Instantiates a metadata world without a settings page. Export type
        /// checks run against both non-UI shapes before any guest start section
        /// executes; only the matching typed pre is instantiated, and a trap
        /// from that initialization is returned rather than treated as an ABI
        /// mismatch.
        pub fn instantiate(
            store: &mut Store<HostState>,
            component: &Component,
            linker: &Linker<HostState>,
        ) -> wasmtime::Result<Self> {
            let pre = linker.instantiate_pre(component)?;
            match generated_metadata_v2::MetadataProviderV2Pre::new(pre.clone()) {
                Ok(pre) => pre.instantiate(store).map(|world| Self {
                    world: World::Base(world),
                    video_artwork: None,
                }),
                Err(current_error) => {
                    match generated_metadata_v2_get_only::MetadataProviderV2Pre::new(pre) {
                        Ok(pre) => pre.instantiate(store).map(|world| Self {
                            world: World::GetOnly(world),
                            video_artwork: None,
                        }),
                        Err(get_only_error) => Err(wasmtime::Error::msg(format!(
                            "component exports neither supported non-UI 0.6 metadata world; \
                             current world: {current_error:#}; frozen GET-only world: \
                             {get_only_error:#}"
                        ))),
                    }
                }
            }
        }

        /// Instantiates only the UI-capable world with its added `config-pages`
        /// export. A component with this export never falls back to a non-UI
        /// shape, regardless of whether instantiation succeeds.
        pub fn instantiate_config_pages(
            store: &mut Store<HostState>,
            component: &Component,
            linker: &Linker<HostState>,
        ) -> wasmtime::Result<Self> {
            let pre = linker.instantiate_pre(component)?;
            let indices = ConfigPagesIndices::new(&pre)?;
            let instance = pre.instantiate(&mut *store)?;
            let world = indices.load(&mut *store, &instance)?;
            let video_artwork = instance
                .get_func(&mut *store, "artwork-candidates-with-video")
                .map(|function| function.typed(&*store))
                .transpose()?;
            Ok(Self {
                world: World::ConfigPages(world),
                video_artwork,
            })
        }

        /// Whether the selected world exports authored settings pages.
        #[must_use]
        pub fn has_config_pages(&self) -> bool {
            matches!(&self.world, World::ConfigPages(_))
        }

        /// Reads the component descriptor.
        pub fn call_descriptor(
            &self,
            store: &mut Store<HostState>,
        ) -> wasmtime::Result<metadata_v2::PluginDescriptor> {
            match &self.world {
                World::Base(world) => world.call_descriptor(store),
                World::ConfigPages(world) => {
                    world
                        .call_descriptor(store)
                        .map(|descriptor| metadata_v2::PluginDescriptor {
                            id: descriptor.id,
                            name: descriptor.name,
                            version: descriptor.version,
                            description: descriptor.description,
                        })
                }
                World::GetOnly(world) => world.call_descriptor(store).map(get_only::descriptor),
            }
        }

        /// Reads the component's default configuration JSON.
        pub fn call_default_config(
            &self,
            store: &mut Store<HostState>,
        ) -> wasmtime::Result<String> {
            match &self.world {
                World::Base(world) => world.call_default_config(store),
                World::ConfigPages(world) => world.call_default_config(store),
                World::GetOnly(world) => world.call_default_config(store),
            }
        }

        /// Reads authored pages, normalizing generated WIT types to the host's
        /// existing registry representation.
        pub fn call_config_pages(
            &self,
            store: &mut Store<HostState>,
        ) -> wasmtime::Result<Vec<super::types::ConfigPage>> {
            match &self.world {
                World::Base(_) | World::GetOnly(_) => Ok(vec![]),
                World::ConfigPages(world) => world.call_config_pages(store).map(|pages| {
                    pages
                        .into_iter()
                        .map(|page| super::types::ConfigPage {
                            name: page.name,
                            content: page.content,
                            enable_in_main_menu: page.enable_in_main_menu,
                        })
                        .collect()
                }),
            }
        }

        /// Reads the feature and egress declaration.
        pub fn call_capabilities(
            &self,
            store: &mut Store<HostState>,
        ) -> wasmtime::Result<metadata_v2::CapabilityDeclaration> {
            match &self.world {
                World::Base(world) => world.call_capabilities(store),
                World::ConfigPages(world) => world
                    .call_capabilities(store)
                    .map(capabilities_from_config_pages),
                World::GetOnly(world) => world.call_capabilities(store).map(get_only::capabilities),
            }
        }

        /// Reads the JSON configuration schema.
        pub fn call_config_schema(
            &self,
            store: &mut Store<HostState>,
        ) -> wasmtime::Result<metadata_v2::ConfigSchema> {
            match &self.world {
                World::Base(world) => world.call_config_schema(store),
                World::ConfigPages(world) => {
                    world
                        .call_config_schema(store)
                        .map(|schema| metadata_v2::ConfigSchema {
                            version: schema.version,
                            json_schema: schema.json_schema,
                        })
                }
                World::GetOnly(world) => world.call_config_schema(store).map(get_only::schema),
            }
        }

        /// Reads the optional provider identity.
        pub fn call_provider_info(
            &self,
            store: &mut Store<HostState>,
        ) -> wasmtime::Result<Option<metadata_v2::ProviderInfo>> {
            match &self.world {
                World::Base(world) => world.call_provider_info(store),
                World::ConfigPages(world) => world.call_provider_info(store).map(|info| {
                    info.map(|info| metadata_v2::ProviderInfo {
                        name: info.name,
                        supported_kinds: info.supported_kinds,
                    })
                }),
                World::GetOnly(world) => world
                    .call_provider_info(store)
                    .map(|info| info.map(get_only::provider_info)),
            }
        }

        /// Runs a guest configuration migration.
        pub fn call_migrate_config(
            &self,
            store: &mut Store<HostState>,
            from_version: u32,
            config_json: &String,
        ) -> wasmtime::Result<Result<String, String>> {
            match &self.world {
                World::Base(world) => world.call_migrate_config(store, from_version, config_json),
                World::ConfigPages(world) => {
                    world.call_migrate_config(store, from_version, config_json)
                }
                World::GetOnly(world) => {
                    world.call_migrate_config(store, from_version, config_json)
                }
            }
        }

        /// Runs the metadata-v2 lookup export.
        pub fn call_metadata_lookup_v2(
            &self,
            store: &mut Store<HostState>,
            context: &metadata_v2::LookupContext,
            config_json: &String,
        ) -> wasmtime::Result<Result<Option<metadata_v2::MetadataResult>, String>> {
            match &self.world {
                World::Base(world) => world.call_metadata_lookup_v2(store, context, config_json),
                World::ConfigPages(world) => {
                    let context = context_to_config_pages(context);
                    world
                        .call_metadata_lookup_v2(store, &context, config_json)
                        .map(|result| result.map(|value| value.map(metadata_from_config_pages)))
                }
                World::GetOnly(world) => {
                    let context = get_only::context(context);
                    world
                        .call_metadata_lookup_v2(store, &context, config_json)
                        .map(|result| result.map(|value| value.map(get_only::metadata)))
                }
            }
        }

        /// Runs the metadata identify export.
        pub fn call_identify(
            &self,
            store: &mut Store<HostState>,
            context: &metadata_v2::LookupContext,
            config_json: &String,
        ) -> wasmtime::Result<Result<Vec<metadata_v2::SearchResult>, String>> {
            match &self.world {
                World::Base(world) => world.call_identify(store, context, config_json),
                World::ConfigPages(world) => {
                    let context = context_to_config_pages(context);
                    world
                        .call_identify(store, &context, config_json)
                        .map(|result| {
                            result.map(|hits| {
                                hits.into_iter()
                                    .map(search_result_from_config_pages)
                                    .collect()
                            })
                        })
                }
                World::GetOnly(world) => {
                    let context = get_only::context(context);
                    world
                        .call_identify(store, &context, config_json)
                        .map(|result| {
                            result
                                .map(|hits| hits.into_iter().map(get_only::search_result).collect())
                        })
                }
            }
        }

        /// Runs the metadata search export.
        pub fn call_search(
            &self,
            store: &mut Store<HostState>,
            request: &metadata_v2::SearchRequest,
            config_json: &String,
        ) -> wasmtime::Result<Result<Vec<metadata_v2::SearchResult>, String>> {
            match &self.world {
                World::Base(world) => world.call_search(store, request, config_json),
                World::ConfigPages(world) => {
                    let request = search_request_to_config_pages(request);
                    world
                        .call_search(store, &request, config_json)
                        .map(|result| {
                            result.map(|hits| {
                                hits.into_iter()
                                    .map(search_result_from_config_pages)
                                    .collect()
                            })
                        })
                }
                World::GetOnly(world) => {
                    let request = get_only::search_request(request);
                    world
                        .call_search(store, &request, config_json)
                        .map(|result| {
                            result
                                .map(|hits| hits.into_iter().map(get_only::search_result).collect())
                        })
                }
            }
        }

        /// Runs the artwork-candidate export.
        pub fn call_artwork_candidates_v2(
            &self,
            store: &mut Store<HostState>,
            context: metadata_v2::LookupContext,
            wanted: Vec<String>,
            config_json: String,
            video_dimensions: Option<(u32, u32)>,
        ) -> wasmtime::Result<Result<Vec<metadata_v2::ArtworkCandidate>, String>> {
            if let Some(function) = &self.video_artwork {
                let (result,) =
                    function.call(store, (context, wanted, config_json, video_dimensions))?;
                return Ok(result);
            }
            match &self.world {
                World::Base(world) => {
                    world.call_artwork_candidates_v2(store, &context, &wanted, &config_json)
                }
                World::ConfigPages(world) => {
                    let context = context_to_config_pages(&context);
                    world
                        .call_artwork_candidates_v2(store, &context, &wanted, &config_json)
                        .map(|result| {
                            result.map(|candidates| {
                                candidates
                                    .into_iter()
                                    .map(artwork_from_config_pages)
                                    .collect()
                            })
                        })
                }
                World::GetOnly(world) => {
                    let context = get_only::context(&context);
                    world
                        .call_artwork_candidates_v2(store, &context, &wanted, &config_json)
                        .map(|result| {
                            result.map(|candidates| {
                                candidates.into_iter().map(get_only::artwork).collect()
                            })
                        })
                }
            }
        }
    }

    fn capabilities_from_config_pages(
        declaration: config_pages_types::CapabilityDeclaration,
    ) -> metadata_v2::CapabilityDeclaration {
        metadata_v2::CapabilityDeclaration {
            required: declaration.required,
            optional: declaration.optional,
            http_origins: declaration
                .http_origins
                .into_iter()
                .map(|grant| metadata_v2::HttpOriginGrant {
                    origin: grant.origin,
                    credential_ids: grant.credential_ids,
                })
                .collect(),
        }
    }

    fn context_to_config_pages(
        context: &metadata_v2::LookupContext,
    ) -> config_pages_types::LookupContext {
        config_pages_types::LookupContext {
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
                metadata_v2::PathScope::None => config_pages_types::PathScope::None,
                metadata_v2::PathScope::Filename => config_pages_types::PathScope::Filename,
                metadata_v2::PathScope::ReadOnlyPath => config_pages_types::PathScope::ReadOnlyPath,
            },
            provider_ids: context
                .provider_ids
                .iter()
                .map(|id| config_pages_types::ProviderId {
                    provider: id.provider.clone(),
                    id: id.id.clone(),
                })
                .collect(),
            library: config_pages_types::LibraryContext {
                library_id: context.library.library_id.clone(),
                collection_type: context.library.collection_type.clone(),
                refresh_kind: match &context.library.refresh_kind {
                    metadata_v2::RefreshKind::Scan => config_pages_types::RefreshKind::Scan,
                    metadata_v2::RefreshKind::Identify => config_pages_types::RefreshKind::Identify,
                    metadata_v2::RefreshKind::MetadataOnly => {
                        config_pages_types::RefreshKind::MetadataOnly
                    }
                    metadata_v2::RefreshKind::Backfill => config_pages_types::RefreshKind::Backfill,
                },
                preferred_language: context.library.preferred_language.clone(),
                preferred_country: context.library.preferred_country.clone(),
            },
        }
    }

    fn search_request_to_config_pages(
        request: &metadata_v2::SearchRequest,
    ) -> config_pages_types::SearchRequest {
        config_pages_types::SearchRequest {
            item_kind: request.item_kind.clone(),
            title: request.title.clone(),
            original_title: request.original_title.clone(),
            year: request.year,
            provider_ids: request
                .provider_ids
                .iter()
                .map(|id| config_pages_types::ProviderId {
                    provider: id.provider.clone(),
                    id: id.id.clone(),
                })
                .collect(),
            preferred_language: request.preferred_language.clone(),
            limit: request.limit,
        }
    }

    fn search_result_from_config_pages(
        hit: config_pages_types::SearchResult,
    ) -> metadata_v2::SearchResult {
        metadata_v2::SearchResult {
            title: hit.title,
            original_title: hit.original_title,
            sort_title: hit.sort_title,
            year: hit.year,
            premiere_date: hit.premiere_date,
            provider_ids: hit
                .provider_ids
                .into_iter()
                .map(|id| metadata_v2::ProviderId {
                    provider: id.provider,
                    id: id.id,
                })
                .collect(),
            result_language: hit.result_language,
            overview: hit.overview,
            image_url: hit.image_url,
        }
    }

    fn metadata_from_config_pages(
        value: config_pages_types::MetadataResult,
    ) -> metadata_v2::MetadataResult {
        metadata_v2::MetadataResult {
            title: value.title,
            original_title: value.original_title,
            sort_title: value.sort_title,
            premiere_date: value.premiere_date,
            result_language: value.result_language,
            people: value
                .people
                .into_iter()
                .map(|person| metadata_v2::Person {
                    name: person.name,
                    kind: match person.kind {
                        config_pages_types::PersonKind::Actor => metadata_v2::PersonKind::Actor,
                        config_pages_types::PersonKind::Director => {
                            metadata_v2::PersonKind::Director
                        }
                        config_pages_types::PersonKind::Writer => metadata_v2::PersonKind::Writer,
                        config_pages_types::PersonKind::Producer => {
                            metadata_v2::PersonKind::Producer
                        }
                        config_pages_types::PersonKind::Composer => {
                            metadata_v2::PersonKind::Composer
                        }
                        config_pages_types::PersonKind::GuestStar => {
                            metadata_v2::PersonKind::GuestStar
                        }
                        config_pages_types::PersonKind::Other => metadata_v2::PersonKind::Other,
                    },
                    role: person.role,
                    provider_ids: person
                        .provider_ids
                        .into_iter()
                        .map(|id| metadata_v2::ProviderId {
                            provider: id.provider,
                            id: id.id,
                        })
                        .collect(),
                })
                .collect(),
            overview: value.overview,
            production_year: value.production_year,
            community_rating: value.community_rating,
            genres: value.genres,
            provider_ids: value
                .provider_ids
                .into_iter()
                .map(|id| metadata_v2::ProviderId {
                    provider: id.provider,
                    id: id.id,
                })
                .collect(),
            tagline: value.tagline,
            studios: value.studios,
            tags: value.tags,
            official_rating: value.official_rating,
            end_date: value.end_date,
        }
    }

    fn artwork_from_config_pages(
        candidate: config_pages_types::ArtworkCandidate,
    ) -> metadata_v2::ArtworkCandidate {
        metadata_v2::ArtworkCandidate {
            id: candidate.id,
            kind: match candidate.kind {
                config_pages_types::ImageKind::Primary => metadata_v2::ImageKind::Primary,
                config_pages_types::ImageKind::Art => metadata_v2::ImageKind::Art,
                config_pages_types::ImageKind::Backdrop => metadata_v2::ImageKind::Backdrop,
                config_pages_types::ImageKind::Banner => metadata_v2::ImageKind::Banner,
                config_pages_types::ImageKind::Logo => metadata_v2::ImageKind::Logo,
                config_pages_types::ImageKind::Thumb => metadata_v2::ImageKind::Thumb,
                config_pages_types::ImageKind::Disc => metadata_v2::ImageKind::Disc,
                config_pages_types::ImageKind::Box => metadata_v2::ImageKind::Box,
                config_pages_types::ImageKind::Profile => metadata_v2::ImageKind::Profile,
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
                .map(|plan| metadata_v2::ImageProcessingPlan {
                    max_width: plan.max_width,
                    max_height: plan.max_height,
                    fit: match plan.fit {
                        config_pages_types::ImageFit::Contain => metadata_v2::ImageFit::Contain,
                        config_pages_types::ImageFit::Cover => metadata_v2::ImageFit::Cover,
                        config_pages_types::ImageFit::CenterCrop => {
                            metadata_v2::ImageFit::CenterCrop
                        }
                        config_pages_types::ImageFit::SmartCrop => metadata_v2::ImageFit::SmartCrop,
                        config_pages_types::ImageFit::RightCrop => metadata_v2::ImageFit::RightCrop,
                    },
                    watermark: plan.watermark.map(|mark| metadata_v2::Watermark {
                        text: mark.text,
                        rgba_overlay: mark.rgba_overlay.map(|overlay| metadata_v2::RgbaOverlay {
                            width: overlay.width,
                            height: overlay.height,
                            pixels: overlay.pixels,
                        }),
                        position: match mark.position {
                            config_pages_types::WatermarkPosition::TopLeft => {
                                metadata_v2::WatermarkPosition::TopLeft
                            }
                            config_pages_types::WatermarkPosition::TopRight => {
                                metadata_v2::WatermarkPosition::TopRight
                            }
                            config_pages_types::WatermarkPosition::BottomLeft => {
                                metadata_v2::WatermarkPosition::BottomLeft
                            }
                            config_pages_types::WatermarkPosition::BottomRight => {
                                metadata_v2::WatermarkPosition::BottomRight
                            }
                            config_pages_types::WatermarkPosition::Center => {
                                metadata_v2::WatermarkPosition::Center
                            }
                        },
                        opacity: mark.opacity,
                        margin_pixels: mark.margin_pixels,
                    }),
                }),
        }
    }
}

/// The 0.6 metadata world with its independently-versioned settings-page
/// export. Its metadata types mirror [`metadata_v2`] at the WIT boundary.
#[allow(missing_docs)]
pub mod metadata_v2_config_pages {
    pub use super::generated_metadata_v2_config_pages::MetadataProviderV2ConfigPages;
    pub use super::generated_metadata_v2_config_pages::ferrofin::plugin::metadata_v2;
}

/// The per-plugin data behind each `Store<HostState>`: the identity used to
/// tag log lines, the latest configuration snapshot, the resource limits
/// wasmtime enforces on the guest's linear memory, and a **locked-down**
/// WASI context.
///
/// The WASI context exists only so guests written against `std` (the
/// `wasm32-wasip2` target) can link their runtime imports — it grants
/// nothing: no preopened directories (⇒ no filesystem), no socket
/// capability (⇒ no network), no environment, no CLI args, null stdio. The
/// only real capabilities remain the `ferrofin:plugin/host` functions.
pub struct HostState {
    /// The plugin's display name, prefixed onto every guest log line.
    pub plugin_name: String,
    /// The plugin's stable id, tagged onto every guest log line.
    pub plugin_id: String,
    /// The most recent persisted configuration JSON, refreshed by the runtime
    /// before each guest call so `get-config` never needs an async hop.
    pub config_json: String,
    /// The memory ceiling handed to [`wasmtime::Store::limiter`].
    pub limits: StoreLimits,
    /// The memory ceiling in bytes — also caps `http-fetch` response bodies
    /// (a body that can't fit in guest memory is refused before the host
    /// buffers it).
    pub memory_limit_bytes: usize,
    /// The shared blocking HTTP client behind `http-fetch` (per host, with
    /// the call timeout baked in at construction).
    pub http: std::sync::Arc<crate::capabilities::GuestHttp>,
    /// The per-call timeout (the shared clients' is not readable). A fetch
    /// gets the smaller of it and the time left in the call
    /// ([`fetch_timeout`]).
    pub http_timeout: std::time::Duration,
    /// The operator-configured total state cap, in bytes
    /// (`FERROFIN_WASM_STATE_LIMIT_MB`, default 8 MiB).
    pub state_total_cap: usize,
    /// The operator-configured cap on one `write-lyrics`/`write-subtitles`
    /// payload, in bytes (`FERROFIN_WASM_WRITE_CONTENT_MB`, default 2 MiB).
    pub write_content_cap: usize,
    /// The operator-configured cap on one extracted subtitle track, in
    /// bytes (`FERROFIN_WASM_SUBTITLE_EXTRACT_MB`, default 10 MiB).
    pub subtitle_extract_cap: usize,
    /// Where this plugin's key/value state persists
    /// (`{plugins_dir}/{id}.state.json`). `None` until the plugin's id is
    /// known (during the identity calls at load) and in throwaway
    /// validation stores — state ops fail cleanly there.
    pub state_path: Option<std::path::PathBuf>,
    /// Whether THIS plugin may reach private/loopback destinations
    /// (`FERROFIN_WASM_PRIVATE_HTTP_ALLOW` names it or is `*`).
    pub private_http_allowed: bool,
    /// The plugin's declared public-egress allowlist (deny-by-default).
    pub egress: std::sync::Arc<crate::capabilities::EgressPolicy>,
    /// The manager handles behind `query-items`/`write-media-segments`,
    /// installed by the composition root after loading (empty during load).
    pub collaborators: std::sync::Arc<std::sync::OnceLock<crate::capabilities::Collaborators>>,
    /// True when this guest call attempted a write suppressed by live segment policy.
    pub segment_policy_skipped: bool,
    /// The `set-user-data` writes this guest call made, which
    /// [`HostState::log_user_data_writes`] logs once it returns.
    pub user_data_writes: usize,
    /// When the current guest call's time budget runs out, armed with the
    /// epoch deadline (`InstanceSpec::arm_deadline`). Epoch checks only run
    /// in wasm code, so WASI clock waits ([`DeadlineClocks`]) and the bounded
    /// host waits are capped at this instead.
    pub call_deadline: std::time::Instant,
    /// The empty WASI context (see the struct docs).
    pub wasi: wasmtime_wasi::WasiCtx,
    /// The resource table WASI's generated bindings require.
    pub table: wasmtime::component::ResourceTable,
}

impl HostState {
    /// Logs at info how many user-data writes the guest call that just
    /// returned made, naming the plugin, and starts the count again. Each
    /// write is logged at debug, as a sync plugin may write one per item in
    /// the library (LOGGING.md rule 1).
    pub fn log_user_data_writes(&mut self) {
        let writes = std::mem::take(&mut self.user_data_writes);
        if writes > 0 {
            tracing::info!(
                plugin = self.plugin_name,
                writes,
                "wasm plugin wrote user data"
            );
        }
    }

    /// The locked-down WASI context every plugin store gets: nothing
    /// attached, nothing inherited.
    ///
    /// Keep it that way: with no preopens, sockets or real stdio, the
    /// `monotonic-clock` subscribes are the only waits a guest can reach, so
    /// [`DeadlineClocks`] alone holds them to the call deadline. Granting any
    /// I/O here adds pollables that can block past it.
    #[must_use]
    pub fn empty_wasi() -> wasmtime_wasi::WasiCtx {
        wasmtime_wasi::WasiCtxBuilder::new().build()
    }
}

impl wasmtime_wasi::WasiView for HostState {
    fn ctx(&mut self) -> wasmtime_wasi::WasiCtxView<'_> {
        wasmtime_wasi::WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// `wasi:clocks/monotonic-clock` with every wait held to the guest call's
/// deadline. Linked over wasmtime-wasi's own (which `subscribe`s for any
/// duration, and waits forever on one it cannot represent): a guest blocked
/// in `pollable.block`/`poll` is in host code, where the epoch deadline
/// never fires. A wait is cut to the time left; once none is left, the
/// subscribe traps, as the epoch would. That covers every wait only while
/// the ctx grants no I/O ([`HostState::empty_wasi`]).
pub struct DeadlineClocks;

impl wasmtime::component::HasData for DeadlineClocks {
    type Data<'a> = DeadlineClocksView<'a>;
}

impl DeadlineClocks {
    /// The linker getter: the store's WASI clocks plus its call deadline.
    pub fn view(state: &mut HostState) -> DeadlineClocksView<'_> {
        let deadline = state.call_deadline;
        DeadlineClocksView {
            clocks: wasmtime_wasi::clocks::WasiClocksView::clocks(state),
            deadline,
        }
    }
}

/// What [`DeadlineClocks`] hands each `monotonic-clock` call.
pub struct DeadlineClocksView<'a> {
    clocks: wasmtime_wasi::clocks::WasiClocksCtxView<'a>,
    deadline: std::time::Instant,
}

impl DeadlineClocksView<'_> {
    /// Nanoseconds left in the call's budget, or the trap once it is spent.
    fn remaining_nanos(&self) -> wasmtime::Result<u64> {
        let left = self
            .deadline
            .saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err(wasmtime::Error::msg(
                "plugin call deadline exceeded while waiting on wasi:clocks",
            ));
        }
        Ok(u64::try_from(left.as_nanos()).unwrap_or(u64::MAX))
    }
}

impl monotonic_clock::Host for DeadlineClocksView<'_> {
    fn now(&mut self) -> wasmtime::Result<monotonic_clock::Instant> {
        monotonic_clock::Host::now(&mut self.clocks)
    }

    fn resolution(&mut self) -> wasmtime::Result<monotonic_clock::Duration> {
        monotonic_clock::Host::resolution(&mut self.clocks)
    }

    fn subscribe_instant(
        &mut self,
        when: monotonic_clock::Instant,
    ) -> wasmtime::Result<wasmtime::component::Resource<wasmtime_wasi::p2::DynPollable>> {
        let latest =
            monotonic_clock::Host::now(&mut self.clocks)?.saturating_add(self.remaining_nanos()?);
        monotonic_clock::Host::subscribe_instant(&mut self.clocks, when.min(latest))
    }

    fn subscribe_duration(
        &mut self,
        when: monotonic_clock::Duration,
    ) -> wasmtime::Result<wasmtime::component::Resource<wasmtime_wasi::p2::DynPollable>> {
        let left = self.remaining_nanos()?;
        monotonic_clock::Host::subscribe_duration(&mut self.clocks, when.min(left))
    }
}

// The `types` interface carries only type definitions; its generated host
// trait is empty but must still be implemented for the linker bound.
impl types::Host for HostState {}
impl metadata_v2::metadata_v2::Host for HostState {}

impl metadata_v2::http::Host for HostState {
    fn proxy_configured(&mut self, url: String) -> bool {
        self.egress.proxy_configured(&url)
    }

    fn post_form(
        &mut self,
        url: String,
        credential_id: Option<String>,
        body_form: String,
    ) -> Result<metadata_v2::http::Response, String> {
        crate::capabilities::metadata_post_form(
            self,
            &url,
            credential_id.as_deref(),
            body_form.into_bytes(),
        )
    }

    fn get(
        &mut self,
        url: String,
        credential_id: Option<String>,
    ) -> Result<metadata_v2::http::Response, String> {
        crate::capabilities::metadata_get(self, &url, credential_id.as_deref())
    }

    fn post_json(
        &mut self,
        url: String,
        credential_id: Option<String>,
        body_json: String,
    ) -> Result<metadata_v2::http::Response, String> {
        crate::capabilities::metadata_post_json(
            self,
            url,
            credential_id.as_deref(),
            body_json.into_bytes(),
        )
    }
}

/// The most of one guest log message written to the log, in bytes of the
/// guest's text; the rest is cut (on a character boundary) and the cut noted,
/// so one call cannot write megabytes into the log. The bound is on the input:
/// escaping control characters can lengthen the logged line (`\u{1}` is six
/// bytes). Candidate server setting; it ships as this constant (owner,
/// 2026-10-24).
const MAX_GUEST_LOG_MESSAGE_BYTES: usize = 8 * 1024;

/// `message` as the log records it: whole when it fits in
/// [`MAX_GUEST_LOG_MESSAGE_BYTES`], else its head and how long it was.
fn guest_log_text(message: &str) -> std::borrow::Cow<'_, str> {
    if message.len() <= MAX_GUEST_LOG_MESSAGE_BYTES {
        return std::borrow::Cow::Borrowed(message);
    }
    let mut end = MAX_GUEST_LOG_MESSAGE_BYTES;
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    std::borrow::Cow::Owned(format!(
        "{}… ({} bytes, truncated)",
        &message[..end],
        message.len()
    ))
}

/// The timeout one `http-fetch` gets: the call timeout, cut to the time left
/// before the guest call's `deadline` — a fetch that ran on would only see
/// the guest trap at its deadline the moment the response came back.
///
/// # Errors
/// [`OUT_OF_TIME`](crate::capabilities::OUT_OF_TIME) when no time is left.
pub fn fetch_timeout(
    call_timeout: std::time::Duration,
    deadline: std::time::Instant,
) -> Result<std::time::Duration, String> {
    let left = deadline.saturating_duration_since(std::time::Instant::now());
    if left.is_zero() {
        return Err(crate::capabilities::OUT_OF_TIME.to_owned());
    }
    Ok(call_timeout.min(left))
}

impl host::Host for HostState {
    fn log(&mut self, level: types::LogLevel, message: String) {
        // Guest text is data, not format. It is a field of its own: named
        // `message`, it would be the event's message, which the text log
        // writes raw (so a line break forged a line in the file behind
        // `/System/Logs`) and which replaces the static text in JSON. Debug
        // formatting quotes it and escapes line breaks, carriage returns and
        // escape sequences.
        let plugin = self.plugin_name.as_str();
        let plugin_id = self.plugin_id.as_str();
        let guest_message = guest_log_text(&message);
        match level {
            types::LogLevel::Trace => {
                trace!(plugin, plugin_id, ?guest_message, "wasm plugin log");
            }
            types::LogLevel::Debug => {
                debug!(plugin, plugin_id, ?guest_message, "wasm plugin log");
            }
            types::LogLevel::Info => info!(plugin, plugin_id, ?guest_message, "wasm plugin log"),
            types::LogLevel::Warn => warn!(plugin, plugin_id, ?guest_message, "wasm plugin log"),
            types::LogLevel::Error => {
                error!(plugin, plugin_id, ?guest_message, "wasm plugin log");
            }
        }
    }

    fn get_config(&mut self) -> String {
        self.config_json.clone()
    }

    fn http_fetch(&mut self, request: types::HttpRequest) -> Result<types::HttpResponse, String> {
        // Same load-time gate as query-items/write-media-segments: the
        // collaborators cell is armed only after ALL plugins have loaded, so
        // an unarmed cell means we are inside a `descriptor`/`default-config`/
        // `tasks` call. Those metadata exports run at boot even for a plugin
        // the admin disabled (they must, to appear in `/Plugins`), and
        // http-fetch is the one capability with outbound reach — deny it there
        // so "disabled" (and load itself) can never phone home.
        if self.collaborators.get().is_none() {
            return Err("http-fetch is not available during plugin load".to_owned());
        }
        crate::capabilities::http_fetch(
            &self.http,
            &self.plugin_name,
            self.memory_limit_bytes,
            self.private_http_allowed,
            &self.egress,
            fetch_timeout(self.http_timeout, self.call_deadline)?,
            &request,
        )
    }

    fn get_state(&mut self, key: String) -> Option<Vec<u8>> {
        // `host:`-prefixed keys are the HOST'S bookkeeping (e.g. the
        // analysis pass's switch-over from its old watermark) — invisible
        // and unwritable from the guest, or a plugin could steer which items
        // the host counts as offered to it.
        if key.starts_with("host:") {
            return None;
        }
        crate::capabilities::get_state(self.state_path.as_deref(), &key)
    }

    fn set_state(&mut self, key: String, value: Option<Vec<u8>>) -> Result<(), String> {
        if key.starts_with("host:") {
            return Err("keys prefixed `host:` are reserved for the server".to_owned());
        }
        crate::capabilities::set_state_capped(
            self.state_path.as_deref(),
            &key,
            value,
            self.state_total_cap,
        )
    }

    fn next_up(&mut self, user_id: String, limit: u32) -> Result<Vec<types::ItemSummary>, String> {
        let cx = self
            .collaborators
            .get()
            .ok_or("next-up is not available during plugin load")?;
        crate::capabilities::next_up(cx, self.call_deadline, &user_id, limit)
    }

    fn set_user_data(
        &mut self,
        user_id: String,
        item_id: String,
        update: types::UserDataUpdate,
    ) -> Result<(), String> {
        let cx = self
            .collaborators
            .get()
            .ok_or("set-user-data is not available during plugin load")?;
        crate::capabilities::set_user_data(cx, &self.plugin_name, &user_id, &item_id, &update)?;
        self.user_data_writes += 1;
        Ok(())
    }

    fn write_lyrics(
        &mut self,
        item_id: String,
        format: String,
        content: Vec<u8>,
    ) -> Result<(), String> {
        let cx = self
            .collaborators
            .get()
            .ok_or("write-lyrics is not available during plugin load")?;
        crate::capabilities::write_lyrics(cx, self.write_content_cap, &item_id, &format, &content)
    }

    fn write_subtitles(
        &mut self,
        item_id: String,
        language: String,
        format: String,
        content: Vec<u8>,
    ) -> Result<(), String> {
        let cx = self
            .collaborators
            .get()
            .ok_or("write-subtitles is not available during plugin load")?;
        crate::capabilities::write_subtitles(
            cx,
            self.write_content_cap,
            &item_id,
            &language,
            &format,
            &content,
        )
    }

    fn create_collection(&mut self, name: String, item_ids: Vec<String>) -> Result<String, String> {
        let cx = self
            .collaborators
            .get()
            .ok_or("create-collection is not available during plugin load")?;
        crate::capabilities::create_collection(
            cx,
            self.state_path.as_deref(),
            self.state_total_cap,
            &name,
            &item_ids,
        )
    }

    fn update_collection(
        &mut self,
        collection_id: String,
        add: Vec<String>,
        remove: Vec<String>,
    ) -> Result<(), String> {
        let cx = self
            .collaborators
            .get()
            .ok_or("update-collection is not available during plugin load")?;
        crate::capabilities::update_collection(
            cx,
            self.state_path.as_deref(),
            &collection_id,
            &add,
            &remove,
        )
    }

    fn extract_subtitle_track(
        &mut self,
        item_id: String,
        stream_index: u32,
    ) -> Result<Vec<u8>, String> {
        let cx = self
            .collaborators
            .get()
            .ok_or("extract-subtitle-track is not available during plugin load")?;
        crate::capabilities::extract_subtitle_track(
            cx,
            self.call_deadline,
            self.subtitle_extract_cap,
            &item_id,
            stream_index,
        )
    }

    fn media_info(&mut self, item_id: String) -> Result<types::MediaTechnicalInfo, String> {
        let cx = self
            .collaborators
            .get()
            .ok_or("media-info is not available during plugin load")?;
        crate::capabilities::media_info(cx, self.call_deadline, &item_id)
    }

    fn extract_audio(&mut self, window: types::AudioWindow) -> Result<types::AudioChunk, String> {
        let cx = self
            .collaborators
            .get()
            .ok_or("extract-audio is not available during plugin load")?;
        crate::capabilities::extract_audio(cx, self.call_deadline, self.memory_limit_bytes, &window)
    }

    fn extract_frames(
        &mut self,
        request: types::FrameRequest,
    ) -> Result<Vec<types::VideoFrame>, String> {
        let cx = self
            .collaborators
            .get()
            .ok_or("extract-frames is not available during plugin load")?;
        crate::capabilities::extract_frames(cx, self.call_deadline, &request)
    }

    fn query_items(&mut self, query: types::ItemQuery) -> Result<Vec<types::ItemSummary>, String> {
        let cx = self
            .collaborators
            .get()
            .ok_or("query-items is not available during plugin load")?;
        crate::capabilities::query_items(cx, self.call_deadline, &query)
    }

    fn write_media_segments(
        &mut self,
        item_id: String,
        segments: Vec<types::MediaSegment>,
    ) -> Result<(), String> {
        let cx = self
            .collaborators
            .get()
            .ok_or("write-media-segments is not available during plugin load")?;
        // Each plugin writes under its own provider id, so replacement can
        // never touch another provider's (or a user's) segments.
        let provider_id = format!("wasm:{}", self.plugin_id);
        crate::capabilities::write_media_segments_from_plugin(
            cx,
            &self.plugin_name,
            &provider_id,
            self.state_path.as_deref(),
            &item_id,
            &segments,
        )
        .map(|outcome| {
            self.segment_policy_skipped |=
                outcome == crate::capabilities::SegmentWriteOutcome::PolicySkipped;
        })
    }
}
