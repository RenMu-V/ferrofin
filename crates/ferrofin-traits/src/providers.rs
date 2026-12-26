//! Metadata/image provider manager trait — refresh orchestration.
//!
//! Port of `MediaBrowser.Controller.Providers.IProviderManager` (the manager
//! only; the per-strategy `I*MetadataProvider` / `I*ImageProvider` / `IExternalId`
//! interfaces are intentionally **not** ported — they become match-on-item-kind
//! logic in `ferrofin-core`).
//!
//! Port rules applied:
//! - The C# `BaseItem` receivers become [`uuid::Uuid`] identity arguments; the
//!   image bytes overloads of `SaveImage` collapse to one `save_image` taking a
//!   MIME type plus owned bytes (a `Stream` cannot cross an object-safe async
//!   boundary cheaply).
//! - `AddParts` (registers the strategy interfaces that are not ported) and the
//!   `.NET` refresh events are dropped.
//! - Remote-image lookups reuse [`RemoteImageInfo`]/[`RemoteImageQuery`]/
//!   [`ImageProviderInfo`]; external-link lookups reuse
//!   [`ExternalIdInfo`]; metadata options reuse
//!   [`MetadataOptions`]/[`MetadataPluginSummary`] from `ferrofin-model`.
//! - The refresh-request/priority/update value types
//!   ([`MetadataRefreshOptions`], [`RefreshPriority`], [`ItemUpdateType`]) live
//!   under `MediaBrowser.Controller`/`.Model.Entities` and are ported here as
//!   local service-layer types. `ItemUpdateType` is a wire enum echoed in API
//!   responses and is flagged in the port report as a candidate for
//!   `ferrofin-model`.
//! - `Task<T>` → `async fn -> Result<T, ServiceError>`; `CancellationToken` /
//!   `IProgress` are dropped for v1.
//!
//! The trait is object-safe and carries a `_assert_object_safe_*` assertion.

use std::collections::HashMap;

use async_trait::async_trait;
use ferrofin_model::configuration::{MetadataOptions, MetadataPluginSummary};
use ferrofin_model::data::BaseItemKind;
use ferrofin_model::entities::ImageType;
use ferrofin_model::providers::{
    ExternalIdInfo, ImageProviderInfo, ItemLookupInfo, RemoteImageInfo, RemoteImageQuery,
    RemoteSearchResult, SongInfo,
};
use uuid::Uuid;

use crate::error::ServiceError;

/// The priority a queued refresh runs at.
///
/// Port of `MediaBrowser.Controller.Providers.RefreshPriority`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RefreshPriority {
    /// A background/idle refresh.
    #[default]
    Low,
    /// A user-visible but non-blocking refresh.
    Normal,
    /// A refresh the caller is waiting on.
    High,
}

/// How aggressively a refresh should re-fetch and overwrite metadata.
///
/// Port of the `MetadataRefreshMode` enum carried by C#
/// `MetadataRefreshOptions`; only the mode field is retained (the directory
/// service / per-provider replace flags are impl-internal).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MetadataRefreshMode {
    /// Do not refresh.
    #[default]
    None,
    /// Validate only what is already present.
    ValidationOnly,
    /// Fetch missing metadata only.
    Default,
    /// Fetch all metadata (respecting cache).
    FullRefresh,
}

/// The options driving a metadata/image refresh.
///
/// Port of `MediaBrowser.Controller.Providers.MetadataRefreshOptions`, reduced
/// to the fields the manager surface actually needs. [`Default`] mirrors the
/// C# constructor: both modes `Default` (fetch what is missing), nothing
/// replaced.
// Upstream's independent flags, one field each (`ReplaceAllMetadata`,
// `ReplaceAllImages`, `RemoveOldMetadata`, `ForceSave`,
// `RegenerateTrickplay`): they are not states of one machine.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataRefreshOptions {
    /// How metadata should be (re)fetched.
    pub metadata_refresh_mode: MetadataRefreshMode,
    /// How images should be (re)fetched.
    pub image_refresh_mode: MetadataRefreshMode,
    /// Replace all existing metadata rather than filling gaps.
    pub replace_all_metadata: bool,
    /// Replace all existing images rather than filling gaps.
    pub replace_all_images: bool,
    /// The "Identify" result the user chose (`POST /Items/RemoteSearch/Apply`):
    /// its provider ids replace the item's and bind the fetch to that exact
    /// record, its name/year drive any fallback search (the C#
    /// `MetadataService.ApplySearchResult`).
    pub search_result: Option<RemoteSearchResult>,
    /// `MetadataRefreshOptions.RemoveOldMetadata`: do NOT re-add the item's
    /// existing metadata to the providers' result before merging it back.
    ///
    /// With `replace_all_metadata`, that turns the merge into a REPLACEMENT:
    /// every provider-supplied field no enabled fetcher re-supplied is cleared
    /// (C# `MetadataService.RefreshWithProviders` skips its "add existing
    /// metadata to provider result" `MergeData` when this is set), and with
    /// `replace_all_images` the existing images are removed first. Only the
    /// Identify flow (`POST /Items/RemoteSearch/Apply/{itemId}`) and a folder
    /// refresh with `ReplaceAllMetadata` (`ItemRefreshController`:
    /// `RemoveOldMetadata = replaceAllMetadata`) set it — picking a new record
    /// must not leave the old record's genres behind.
    pub remove_old_metadata: bool,
    /// `MetadataRefreshOptions.ForceSave`: save every refreshed item whatever
    /// the refresh changed. The scan triggers leave it off; the item-refresh
    /// route sets it by [`Self::for_item_refresh`]'s rule.
    pub force_save: bool,
    /// `MetadataRefreshOptions.RegenerateTrickplay`: replace an item's
    /// trickplay tiles during the refresh (upstream's `TrickplayProvider`
    /// honours it only in a `FullRefresh`).
    pub regenerate_trickplay: bool,
    /// `MetadataRefreshOptions.EnableRemoteContentProbe`: probe a `.strm`
    /// shortcut's remote target. A library scan never does
    /// (`FFProbeVideoInfo`: `!item.IsShortcut || EnableRemoteContentProbe`);
    /// opening an item for playback with a probe allowed does
    /// (`MediaSourceManager.GetPlaybackMediaSources`).
    pub enable_remote_content_probe: bool,
    /// `ImageRefreshOptions.IsAutomated`: `true` (the default) for a scan,
    /// `false` only for `POST /Items/{itemId}/Refresh`
    /// (`ItemRefreshController.cs:86`). A refresh that is not automated also
    /// refreshes each album's artists known only by name
    /// (`MusicAlbum.RefreshAllMetadata`, `MusicAlbum.cs:212-215`).
    pub is_automated: bool,
}

impl Default for MetadataRefreshOptions {
    fn default() -> Self {
        Self {
            metadata_refresh_mode: MetadataRefreshMode::Default,
            // `ImageRefreshOptions()` also defaults to `Default`.
            image_refresh_mode: MetadataRefreshMode::Default,
            replace_all_metadata: false,
            replace_all_images: false,
            search_result: None,
            remove_old_metadata: false,
            force_save: false,
            regenerate_trickplay: false,
            enable_remote_content_probe: false,
            // `ImageRefreshOptions()` sets `IsAutomated = true`.
            is_automated: true,
        }
    }
}

impl MetadataRefreshOptions {
    /// The options `POST /Items/{itemId}/Refresh` refreshes with — port of
    /// `ItemRefreshController.RefreshItem` (`ItemRefreshController.cs:76-89`):
    /// `ForceSave` for a full refresh of either kind or any replace,
    /// `RemoveOldMetadata` exactly when replacing all metadata, and
    /// `IsAutomated = false`.
    #[must_use]
    pub fn for_item_refresh(
        metadata_refresh_mode: MetadataRefreshMode,
        image_refresh_mode: MetadataRefreshMode,
        replace_all_metadata: bool,
        replace_all_images: bool,
        regenerate_trickplay: bool,
    ) -> Self {
        Self {
            metadata_refresh_mode,
            image_refresh_mode,
            replace_all_metadata,
            replace_all_images,
            search_result: None,
            remove_old_metadata: replace_all_metadata,
            force_save: metadata_refresh_mode == MetadataRefreshMode::FullRefresh
                || image_refresh_mode == MetadataRefreshMode::FullRefresh
                || replace_all_images
                || replace_all_metadata,
            regenerate_trickplay,
            enable_remote_content_probe: false,
            is_automated: false,
        }
    }
}

/// Which parts of an item a refresh changed.
///
/// Port of `MediaBrowser.Model.Entities.ItemUpdateType` (a `[Flags]` enum). It
/// is echoed in API responses, so it is a candidate for `ferrofin-model` — see
/// the port report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ItemUpdateType {
    /// Nothing changed.
    #[default]
    None,
    /// Metadata was imported from a local reader or media probe.
    MetadataImport,
    /// Only metadata was downloaded/updated.
    MetadataDownload,
    /// Metadata was edited (locally or imported).
    MetadataEdit,
    /// Images changed.
    ImageUpdate,
}

/// A type-erased remote metadata search request.
///
/// The C# `GetRemoteSearchResults<TItemType, TLookupType>` is generic over the
/// item type and the lookup-info type. Those generics cannot cross an
/// object-safe async boundary, so the handler collapses each concrete
/// `RemoteSearchQuery<XInfo>` into this single value: the item kind that selects
/// which remote providers apply, the shared [`ItemLookupInfo`] search criteria,
/// and the query knobs (`ItemId` reference, provider-name filter, and the
/// disabled-provider inclusion flag).
///
/// The type-specific extension fields of the concrete `*Info` types (album
/// artists, artist provider ids, contained song infos, music-video artists,
/// book series name) ride alongside the base so the per-kind fetchers
/// (MusicBrainz album/artist, …) see exactly what their C# `GetSearchResults`
/// overloads read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteSearchRequest {
    /// The kind of item being searched for (selects the applicable providers).
    pub item_kind: BaseItemKind,
    /// The shared lookup-info search criteria.
    pub search_info: ItemLookupInfo,
    /// The id of an existing item used as the search reference (nil when unset).
    pub item_id: Uuid,
    /// Restrict the search to the named provider when set.
    pub search_provider_name: Option<String>,
    /// Whether disabled providers should be included.
    pub include_disabled_providers: bool,
    /// `AlbumInfo.AlbumArtists` — the album's artists by name.
    pub album_artists: Vec<String>,
    /// `AlbumInfo.ArtistProviderIds` — the album artist's provider ids
    /// (`MusicBrainzArtist` drives the `arid:` release search).
    pub artist_provider_ids: Option<HashMap<String, String>>,
    /// `AlbumInfo.SongInfos` / `ArtistInfo.SongInfos` — the contained tracks,
    /// whose album artists / provider ids are the C# fallbacks.
    pub song_infos: Vec<SongInfo>,
    /// `MusicVideoInfo.Artists` — the music video's artists by name.
    pub artists: Vec<String>,
    /// `BookInfo.SeriesName` — the book's series.
    pub series_name: Option<String>,
}

/// Orchestrates metadata and image refreshing for library items.
///
/// Port of `IProviderManager` (manager surface only).
#[async_trait]
pub trait ProviderManager: Send + Sync {
    /// Queues an asynchronous refresh of an item at the given priority.
    async fn queue_refresh(
        &self,
        item_id: Uuid,
        options: &MetadataRefreshOptions,
        priority: RefreshPriority,
    ) -> Result<(), ServiceError>;

    /// Refreshes an item and all of its children. An Identify's result in
    /// `options` was chosen for this item, whose ids it becomes.
    async fn refresh_full_item(
        &self,
        item_id: Uuid,
        options: &MetadataRefreshOptions,
    ) -> Result<(), ServiceError>;

    /// Refreshes a single item, returning what changed. An Identify's result
    /// in `options` was chosen for an item above this one, whose refresh
    /// hands its options to its children (`Series.RefreshAllMetadata`): a
    /// season or an episode looks its series up by the result's ids
    /// (`ApplySearchResult`), and no item takes them as its own.
    async fn refresh_single_item(
        &self,
        item_id: Uuid,
        options: &MetadataRefreshOptions,
    ) -> Result<ItemUpdateType, ServiceError>;

    /// Holds `item_id`'s metadata for one read-modify-write of its row. The
    /// provider manager's refresh holds it from reading the row again after
    /// its fetches to its last save, a metadata edit (`POST /Items/{itemId}`)
    /// around its own load and save and then around each child row its
    /// cascade rewrites, one at a time, and the library scan around its check
    /// for an edit and the save that follows (`scan_item`), so none saves
    /// over another with the row it loaded first. No holder waits for a
    /// second item's lock while it holds one.
    ///
    /// Upstream needs no lock: the edit and the refresh both change the cached
    /// `BaseItem` that `LibraryManager.GetItemById` hands out, so the
    /// refresh's save carries an edit made while it ran. Ferrofin loads a row
    /// per caller instead. A manager that runs no refresh has nothing to
    /// exclude, so the default holds a lock no one else shares.
    ///
    /// A delete (`LibraryManager::delete_item`) holds it too, after the
    /// item's refresh lock ([`lock_item_refresh`](Self::lock_item_refresh)),
    /// from before it reads the row until the delete is done, so no refresh
    /// saves the deleted item back. Upstream has that window; Ferrofin closes
    /// it.
    async fn lock_item_metadata(&self, item_id: Uuid) -> tokio::sync::OwnedMutexGuard<()> {
        let _ = item_id;
        std::sync::Arc::new(tokio::sync::Mutex::new(()))
            .lock_owned()
            .await
    }

    /// Holds `item_id`'s refresh. The provider manager's single-item refresh
    /// holds it from its start to its last save, its fetches and image writes
    /// included, so two refreshes of one item run one after the other; a
    /// delete (`LibraryManager::delete_item`) holds it, then
    /// [`lock_item_metadata`](Self::lock_item_metadata), until the delete is
    /// done, so no refresh writes the deleted item's images or folder back.
    /// An edit never takes it. Take it before
    /// [`lock_item_metadata`](Self::lock_item_metadata), never while holding
    /// that. The default holds a lock no one else shares, as
    /// [`lock_item_metadata`](Self::lock_item_metadata)'s does.
    async fn lock_item_refresh(&self, item_id: Uuid) -> tokio::sync::OwnedMutexGuard<()> {
        let _ = item_id;
        std::sync::Arc::new(tokio::sync::Mutex::new(()))
            .lock_owned()
            .await
    }

    /// Whether the refresh queue's worker is running
    /// (`ProviderManager._isProcessingRefreshQueue`): from the first queued
    /// refresh until it has finished the last one. Unlike
    /// [`get_refresh_queue`](Self::get_refresh_queue), it covers the refresh
    /// the worker has taken off the queue and is still running.
    async fn is_processing_refresh_queue(&self) -> bool {
        false
    }

    /// Downloads and stores an image for an item from a URL.
    async fn save_image_from_url(
        &self,
        item_id: Uuid,
        url: &str,
        image_type: ImageType,
        image_index: Option<i32>,
    ) -> Result<(), ServiceError>;

    /// The local copy of a remote image row's `path`, downloaded into the
    /// server's remote-image cache on first use.
    ///
    /// Port of the download half of `LibraryManager.ConvertImageToLocal`,
    /// which `ImageController` calls for an image that is not a local file and
    /// `GuideManager.PreCacheImages` calls ahead of time: `path` may hold
    /// several `|`-separated URLs, tried in order. Upstream then rewrites the
    /// row to the downloaded file. Ferrofin leaves the row at its URL and
    /// keeps the file in a cache keyed by the URL, because the Live TV
    /// refresh compares a row's path with the listing's URL to tell whether
    /// its artwork changed: a rewritten row never matches again, so every
    /// refresh would re-download every logo and guide image.
    ///
    /// The default has no cache.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Backend`] when no URL could be downloaded as an image,
    /// or no cache is wired. The error never names the URL: tuner and guide
    /// image URLs can carry credentials, and the image routes repeat it.
    async fn cached_remote_image(&self, path: &str) -> Result<String, ServiceError> {
        let _ = path;
        Err(ServiceError::backend("no remote image cache is wired"))
    }

    /// Stores caller-supplied image bytes for an item.
    async fn save_image(
        &self,
        item_id: Uuid,
        content: &[u8],
        mime_type: &str,
        image_type: ImageType,
        image_index: Option<i32>,
    ) -> Result<(), ServiceError>;

    /// Deletes an item's image of `image_type` at `image_index` (default `0`).
    ///
    /// Port of `BaseItem.DeleteImageAsync(imageType, index)` (the fan-in target of
    /// `ImageController.DeleteItemImage`/`DeleteItemImageByIndex`): deletes a
    /// local image's on-disk file, then removes its stored row; a file that
    /// cannot be deleted fails the call with the row kept. A Chapter image is
    /// the file its chapter names, deleted with the chapter row left as it is.
    /// Shared album artwork and a Live TV channel's or programme's file
    /// outside the internal metadata directory stay. The default implementation (for
    /// stub/test managers with no image store) reports the operation as unwired;
    /// the concrete provider manager overrides it.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Backend`] from a manager without an image store, or
    /// whatever error the concrete deletion surfaces.
    async fn delete_image(
        &self,
        item_id: Uuid,
        image_type: ImageType,
        image_index: Option<i32>,
    ) -> Result<(), ServiceError> {
        let _ = (item_id, image_type, image_index);
        Err(ServiceError::backend(
            "delete_image needs an item-image store, which this provider manager has none of",
        ))
    }

    /// Gets the remote images available for an item.
    async fn get_available_remote_images(
        &self,
        item_id: Uuid,
        query: &RemoteImageQuery,
    ) -> Result<Vec<RemoteImageInfo>, ServiceError>;

    /// Lists the remote image providers usable for an item.
    async fn get_remote_image_provider_info(
        &self,
        item_id: Uuid,
    ) -> Result<Vec<ImageProviderInfo>, ServiceError>;

    /// Persists an item's metadata, recording the update type.
    async fn save_metadata(
        &self,
        item_id: Uuid,
        update_type: ItemUpdateType,
    ) -> Result<(), ServiceError>;

    /// The repository save an artwork change performs
    /// (`BaseItem.UpdateToRepositoryAsync`): runs the metadata savers like
    /// [`save_metadata`](Self::save_metadata), stamps the item's save time so
    /// its Etag moves, and announces the update to library-changed listeners.
    ///
    /// The default only runs the savers (for managers without a repository).
    ///
    /// # Errors
    ///
    /// Whatever [`save_metadata`](Self::save_metadata) or the repository
    /// save surfaces.
    async fn update_to_repository(
        &self,
        item_id: Uuid,
        update_type: ItemUpdateType,
    ) -> Result<(), ServiceError> {
        self.save_metadata(item_id, update_type).await
    }

    /// `LibraryManager.UpdateImagesAsync(item)`, not forced, which
    /// `ImageController.GetItemImageInfos` runs before it lists an item's
    /// images: each local image whose size or blurhash is missing or whose
    /// file's write time moved is measured and dated by its file, and one whose
    /// file is gone is dropped. Returns whether the stored images changed.
    ///
    /// The default does nothing (for managers without an image store).
    ///
    /// # Errors
    ///
    /// Whatever the image store's read or save surfaces.
    async fn update_outdated_images(&self, item_id: Uuid) -> Result<bool, ServiceError> {
        let _ = item_id;
        Ok(false)
    }

    /// Gets the external-id descriptors applicable to an item.
    async fn get_external_id_infos(
        &self,
        item_id: Uuid,
    ) -> Result<Vec<ExternalIdInfo>, ServiceError>;

    /// Runs a remote metadata search and returns the deduplicated candidates.
    ///
    /// Port of `IProviderManager.GetRemoteSearchResults<TItemType, TLookupType>`:
    /// gathers the `IRemoteSearchProvider`s applicable to `request.item_kind`
    /// (optionally filtered to `request.search_provider_name`), queries each with
    /// the shared lookup info, stamps every result's `SearchProviderName`, and
    /// merges duplicates by shared provider id (first hit wins; later hits only
    /// fill in missing provider ids / image url).
    ///
    /// The default implementation (stub/test managers with no fetchers
    /// registered) returns an empty `Vec`, exactly as Jellyfin returns `[]`
    /// when no provider matches; the concrete provider manager fans out over
    /// its registered TMDB/TVDB/OMDb/MusicBrainz/TheAudioDb fetchers.
    ///
    /// # Errors
    ///
    /// [`ServiceError`] if resolving the reference item or a provider query fails
    /// (individual provider failures are swallowed by the port, matching the C#
    /// which logs and continues).
    async fn remote_search(
        &self,
        request: &RemoteSearchRequest,
    ) -> Result<Vec<RemoteSearchResult>, ServiceError> {
        let _ = request;
        Ok(Vec::new())
    }

    /// Gets a summary of every registered metadata plugin.
    async fn get_all_metadata_plugins(&self) -> Result<Vec<MetadataPluginSummary>, ServiceError>;

    /// Assembles the available library options (metadata/image/subtitle/segment
    /// providers) for a library whose representative item types are `item_types`.
    ///
    /// Backs `GET /Libraries/AvailableOptions`. Defaults to an empty result so
    /// stub/test managers compile unchanged; the concrete provider manager
    /// overrides it to project the compiled-in provider registry.
    ///
    /// `is_new_library` is the request's `isNewLibrary` flag: the add-library
    /// wizard passes `true`, which changes which providers report
    /// `DefaultEnabled` (C# `IsSaverEnabledByDefault` /
    /// `IsMetadataFetcherEnabledByDefault` / `IsImageFetcherEnabledByDefault`),
    /// so a freshly created library does not silently start writing NFO
    /// sidecars or querying every remote provider.
    async fn get_library_options_info(
        &self,
        item_types: &[String],
        is_new_library: bool,
    ) -> Result<ferrofin_model::configuration::LibraryOptionsResultDto, ServiceError> {
        let _ = (item_types, is_new_library);
        Ok(ferrofin_model::configuration::LibraryOptionsResultDto::default())
    }

    /// Gets the configured metadata options for an item.
    async fn get_metadata_options(&self, item_id: Uuid) -> Result<MetadataOptions, ServiceError>;

    /// Gets the ids of items currently queued for refresh.
    async fn get_refresh_queue(&self) -> Result<Vec<Uuid>, ServiceError>;

    /// The image part of TheMovieDb's client configuration
    /// (`TmdbClientManager.GetClientConfiguration().Images`), which the TMDb
    /// settings page lists its image sizes from; `None` when TMDb's
    /// configuration has no images.
    ///
    /// # Errors
    ///
    /// When TMDb answers with no configuration, or the manager has no TMDb
    /// client to ask, as the default does.
    async fn tmdb_image_configuration(
        &self,
    ) -> Result<Option<ferrofin_model::dto::ConfigImageTypes>, ServiceError> {
        Err(ServiceError::backend(
            "this provider manager has no TheMovieDb client",
        ))
    }
}

fn _assert_object_safe_provider_manager(_: &dyn ProviderManager) {}

/// What a [`DynamicMetadataProvider`] is asked about: the item's lookup
/// info, as every remote provider of the pass is asked by it
/// (`ItemLookupInfo`). Plain data (no entity/DTO) so the seam stays stable
/// for out-of-tree implementations (the Tier-1b WASM plugin host).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DynamicMetadataLookup {
    /// The item's id.
    pub item_id: Uuid,
    /// The simple kind name (`Movie`, `Series`, `Episode`, …).
    pub kind: String,
    /// The item's display name.
    pub name: String,
    /// Release year, when known.
    pub production_year: Option<i32>,
    /// Probed (width, height) of the main video stream, when requesting artwork.
    pub video_dimensions: Option<(u32, u32)>,
    /// Filesystem path, when the item has one.
    pub path: Option<String>,
    /// External ids known so far, as (provider name, id) pairs: the item's
    /// own, then every id a provider that ran before this one in the same
    /// pass answered with (`MergeNewData`).
    pub provider_ids: Vec<(String, String)>,
}

/// Metadata a dynamic provider contributes: one remote provider's answer
/// (upstream's `MetadataResult` with `HasMetadata`). The scanner folds it
/// into the pass's result at the provider's rank, exactly like a built-in
/// provider's answer (`ExecuteRemoteProviders`' `MergeData(result, temp, [],
/// false, false)`): a field an answer from a provider ranked above it
/// already filled stands, an empty one takes this answer's value, and the
/// list fields that union (studios, tags) union. The pass's result is then
/// merged onto the stored item by the refresh mode, as every provider's is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DynamicMetadataResult {
    /// Plot/description text.
    pub overview: Option<String>,
    /// Release year.
    pub production_year: Option<i32>,
    /// Community rating on the 0–10 scale.
    pub community_rating: Option<f64>,
    /// Genre names (taken only where no provider ranked above supplied any).
    pub genres: Vec<String>,
    /// External ids to record, as (provider name, id) pairs. An id of a name
    /// a provider ranked above already answered with stands.
    pub provider_ids: Vec<(String, String)>,
    /// Tagline.
    pub tagline: Option<String>,
    /// Studio names (unioned with the other answers').
    pub studios: Vec<String>,
    /// Tag names (unioned with the other answers').
    pub tags: Vec<String>,
    /// Parental rating.
    pub official_rating: Option<String>,
    /// End date, ISO-8601 (RFC 3339; another shape is ignored).
    pub end_date: Option<String>,
}

/// Refresh facts supplied to an extended dynamic provider. `path` is omitted
/// by the default adapter, which discloses only the filename. Implementations
/// that expose a path must be backed by an explicit host capability.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DynamicMetadataLookupContext {
    /// The stable lookup data shared with 0.5 providers.
    pub lookup: DynamicMetadataLookup,
    /// Original-language title if known.
    pub original_title: Option<String>,
    /// Explicit sort title.
    pub sort_title: Option<String>,
    /// Known premiere date (YYYY-MM-DD).
    pub premiere_date: Option<String>,
    /// Owning library id, when the item belongs to a scanned library.
    pub library_id: Option<Uuid>,
    /// Collection type of the owning library, when known.
    pub collection_type: Option<String>,
    /// Refresh operation currently being performed.
    pub refresh_kind: DynamicMetadataRefreshKind,
    /// Resolved preferred language for this refresh.
    pub preferred_language: Option<String>,
    /// Resolved preferred country for this refresh.
    pub preferred_country: Option<String>,
    /// Filename component only. It is safe to expose without a path grant.
    pub filename: Option<String>,
    /// Full path, absent unless separately granted by the host.
    pub path: Option<String>,
}

/// The kind of metadata operation the host is performing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DynamicMetadataRefreshKind {
    /// A library scan or an item refresh.
    #[default]
    Scan,
    /// An Identify operation selected a provider/result.
    Identify,
    /// A metadata-only refresh.
    MetadataOnly,
    /// A fill-missing backfill pass.
    Backfill,
}

/// One credited person contributed by an extended dynamic provider.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DynamicMetadataPerson {
    /// Person's display name.
    pub name: String,
    /// Jellyfin person type, such as `Actor`, `Director`, or `Writer`.
    pub person_type: Option<String>,
    /// Role or character name.
    pub role: Option<String>,
    /// Provider-specific person identifiers.
    pub provider_ids: Vec<(String, String)>,
}

/// Extended metadata answer used by the 0.6 adapter. Fields left unset keep
/// the ordinary provider-order fold and local metadata precedence.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DynamicMetadataResultV2 {
    /// The fields shared with the frozen 0.5 contract.
    pub base: DynamicMetadataResult,
    /// Display title.
    pub title: Option<String>,
    /// Original-language title.
    pub original_title: Option<String>,
    /// Sort title.
    pub sort_title: Option<String>,
    /// Premiere/release date in ISO-8601 form.
    pub premiere_date: Option<String>,
    /// Language the provider answered in, as a BCP-47 tag.
    pub result_language: Option<String>,
    /// Cast and crew credits.
    pub people: Vec<DynamicMetadataPerson>,
}

/// A provider's search request, shared by Identify and Search operations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DynamicMetadataSearchRequest {
    /// Item kind, such as `Movie` or `Series`.
    pub kind: String,
    /// Search title.
    pub title: Option<String>,
    /// Original-language title.
    pub original_title: Option<String>,
    /// Production year.
    pub year: Option<i32>,
    /// Known external identifiers.
    pub provider_ids: Vec<(String, String)>,
    /// Preferred metadata language.
    pub preferred_language: Option<String>,
    /// Host-bounded result count.
    pub limit: u32,
}

/// A candidate returned by provider Identify/Search.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DynamicMetadataSearchResult {
    /// Display title.
    pub title: String,
    /// Original-language title.
    pub original_title: Option<String>,
    /// Sort title.
    pub sort_title: Option<String>,
    /// Production year.
    pub year: Option<i32>,
    /// Premiere date in ISO-8601 form.
    pub premiere_date: Option<String>,
    /// External identifiers for the result.
    pub provider_ids: Vec<(String, String)>,
    /// Language of the result text.
    pub result_language: Option<String>,
    /// Overview shown by Identify.
    pub overview: Option<String>,
    /// Optional preview image URL. The host still owns its download.
    pub image_url: Option<String>,
}

/// A server-side action bound to one artwork offer. The caller supplies no
/// destination, credentials or transformation instructions.
#[async_trait]
pub trait DynamicArtworkDownload: Send + Sync {
    /// Fetch the selected image using the provider's current permissions.
    ///
    /// # Errors
    /// The plugin is disabled or the exact offer failed to download or process.
    async fn download(&self) -> Result<Vec<u8>, ServiceError>;
}

/// An artwork candidate exposed to the manual image chooser. Automatic refresh
/// still asks for bytes through [`DynamicMetadataProvider::images`].
#[derive(Clone, Default)]
pub struct DynamicArtworkCandidate {
    /// Image slot name, matching `ImageType` serde names.
    pub kind: String,
    /// Full-resolution image URL, used only as a preview fallback.
    pub url: String,
    /// Opaque, host-owned download operation. The chooser omits candidates
    /// without one so a plugin offer can never use a generic URL download.
    pub download: Option<std::sync::Arc<dyn DynamicArtworkDownload>>,
    /// Optional smaller preview URL.
    pub thumbnail_url: Option<String>,
    /// Pixel width, when known.
    pub width: Option<i32>,
    /// Pixel height, when known.
    pub height: Option<i32>,
    /// BCP-47 language tag, when known.
    pub language: Option<String>,
    /// Community rating, when known.
    pub community_rating: Option<f64>,
    /// Vote count, when known.
    pub vote_count: Option<i32>,
}

/// A dynamically-registered remote metadata provider — the seam Tier-1b WASM
/// plugins implement (`metadata-lookup` in the `ferrofin:plugin` world).
///
/// The scanner runs it as one of the item kind's remote providers
/// (`IRemoteMetadataProvider`), in the same fold as the built-in ones
/// (`MetadataService.ExecuteRemoteProviders`), at its rank in upstream's
/// order (`ProviderManager.GetMetadataProvidersInternal`):
///
/// 1. the position of its [`name`](Self::name) in the library's
///    `MetadataFetcherOrder` for the kind (else the server-wide one; a
///    provider the order leaves out ranks last);
/// 2. its default order: upstream's `GetDefaultOrder` 50 for a provider that
///    declares no `IHasOrder`, as a plugin cannot declare one — after
///    TheMovieDb's movie, series and episode providers (1), OMDb (2, its
///    episode provider 1), MusicBrainz (0) and TheAudioDB (1). The scanner
///    and the library-options lists read it from one table
///    (`ferrofin_providers::library_options::DEFAULT_ORDER`);
/// 3. registration, Ferrofin's tie rule: these sources first (in
///    registration order), compiled-in extensions second, the built-in
///    providers last — as Jellyfin registers its plugins' providers before
///    the server's — so a plugin precedes TheTVDB and TheMovieDb's season
///    provider (also 50) where the order ranks them alike.
///
/// Ranked first, its answer wins every field it fills among the remote
/// providers (what the item's local readers found still comes first);
/// ranked after another provider, it fills only what that one left empty.
/// It reports no answer
/// language, so the fold counts its answer as one in the preferred language
/// (`MatchesPreferredLanguage`): its overview or tagline replaces one an
/// earlier provider supplied only as another-language fallback (OMDb's and
/// TheAudioDB's English in a library of another language).
///
/// Implementations must be cheap to call with `None`-meaning results: most
/// items are none of a given provider's business.
#[async_trait]
pub trait DynamicMetadataProvider: Send + Sync {
    /// A stable display name for logs (typically the plugin name). For a
    /// [`library_gated`](Self::library_gated) provider, the name the
    /// library-options fetcher lists advertise and `MetadataFetcherOrder`
    /// stores.
    fn name(&self) -> &str;

    /// Whether this source is a NAMED provider the admin manages per
    /// library (its [`name`](Self::name) appears in the library-options
    /// fetcher lists). A gated source runs only where the library's
    /// `TypeOptions` (or the server-wide options) enable it, at its rank in
    /// the saved order. An ungated source appears in no list, so the admin
    /// can neither turn it off nor rank it: it always runs, ranked as a
    /// provider the order leaves out. Default: ungated.
    fn library_gated(&self) -> bool {
        false
    }

    /// Whether this provider handles the named item kind. An unnamed legacy
    /// provider may keep the default and be queried for every kind.
    fn supports_metadata_kind(&self, _kind: &str) -> bool {
        true
    }

    /// Offers metadata for one item, or `Ok(None)` when this source has
    /// nothing to contribute.
    ///
    /// # Errors
    /// Provider-internal failure. The scanner counts it as a provider failure
    /// (the refresh is not recorded as complete, so the next scan asks
    /// again), logs it and runs the remaining providers (one bad source
    /// never fails a scan).
    async fn lookup(
        &self,
        item: &DynamicMetadataLookup,
    ) -> Result<Option<DynamicMetadataResult>, ServiceError>;

    /// Extended lookup operation. The default projects into the frozen 0.5
    /// method and returns safe defaults for 0.6-only fields.
    async fn lookup_v2(
        &self,
        context: &DynamicMetadataLookupContext,
    ) -> Result<Option<DynamicMetadataResultV2>, ServiceError> {
        self.lookup(&context.lookup).await.map(|answer| {
            answer.map(|base| DynamicMetadataResultV2 {
                base,
                ..DynamicMetadataResultV2::default()
            })
        })
    }

    /// Identify candidates for an item. Legacy providers return no candidates.
    async fn identify(
        &self,
        _context: &DynamicMetadataLookupContext,
    ) -> Result<Vec<DynamicMetadataSearchResult>, ServiceError> {
        Ok(Vec::new())
    }

    /// Search candidates by title or external identifiers. The host clamps
    /// `limit` before calling providers.
    async fn search(
        &self,
        _request: &DynamicMetadataSearchRequest,
    ) -> Result<Vec<DynamicMetadataSearchResult>, ServiceError> {
        Ok(Vec::new())
    }

    /// Lists remote artwork candidates for the manual chooser. Legacy
    /// providers remain absent from that chooser by default.
    async fn artwork_candidates(
        &self,
        _item: &DynamicMetadataLookup,
        _wanted: &[ferrofin_model::entities::ImageType],
    ) -> Result<Vec<DynamicArtworkCandidate>, ServiceError> {
        Ok(Vec::new())
    }

    /// Image types this provider may return for automatic acquisition and
    /// the chooser. An empty list disables both. The host filters actual
    /// candidates against this declaration.
    fn supported_image_types(&self) -> Vec<ferrofin_model::entities::ImageType> {
        Vec::new()
    }

    /// Whether `url` belongs to this provider's egress policy. The manual
    /// chooser uses this to reject a stale plugin URL instead of falling back
    /// to the server's generic URL downloader.
    fn claims_artwork_url(&self, _url: &str) -> bool {
        false
    }

    /// Downloads remote artwork for `item`, at most one image per entry in
    /// `wanted`. Repeated types request additional slots, bounded by the
    /// caller's library limits. The implementation returns bytes. For
    /// WASM plugins the host performs the download through the plugin's
    /// declared egress). Default: no artwork.
    async fn images(
        &self,
        item: &DynamicMetadataLookup,
        wanted: &[ferrofin_model::entities::ImageType],
    ) -> Result<Vec<(ferrofin_model::entities::ImageType, Vec<u8>)>, ServiceError> {
        let _ = (item, wanted);
        Ok(Vec::new())
    }
}

fn _assert_object_safe_dynamic_metadata_provider(_: &dyn DynamicMetadataProvider) {}

/// The providers that draw an item's Primary from other items' artwork: a
/// genre's, music genre's, playlist's or user view's collage, a photo album's
/// or folder's copied image.
///
/// Port of upstream's `BaseDynamicImageProvider<T>` family as an item refresh
/// runs it: an `ICustomMetadataProvider` that is also an `IForcedProvider` and
/// an `IHasItemChangeMonitor` (`MetadataService.GetProviders`). The library
/// scan calls the implementation directly; this is the seam the provider
/// manager, below it in the crate graph, and the user-view manager's view
/// refresh reach it through.
#[async_trait]
pub trait GeneratedImageProvider: Send + Sync {
    /// `FetchAsync` for one item: draws its Primary and reports
    /// [`ItemUpdateType::ImageUpdate`], or reports [`ItemUpdateType::None`] for
    /// a kind no provider supports, a Primary outside the item's metadata
    /// folder (remote, or a local file elsewhere, such as an upload saved
    /// beside a genre's or playlist's path), or an item with nothing to draw
    /// from.
    ///
    /// `force` is the refresh's `runAllProviders`; without it the provider
    /// draws only when its `HasChanged` gate opens (no Primary yet, or the
    /// generated file changed on disk). The caller skips a locked item, as
    /// `MetadataService.RefreshWithProviders` does: the provider itself does
    /// not look at the lock.
    ///
    /// # Errors
    ///
    /// A repository read/write failure, an unwritable art folder, or a
    /// collage the image processor could not composite.
    async fn refresh_generated_image(
        &self,
        item: &ferrofin_db::entities::base_items::BaseItemEntity,
        force: bool,
    ) -> Result<ItemUpdateType, ServiceError>;
}

fn _assert_object_safe_generated_image_provider(_: &dyn GeneratedImageProvider) {}

/// What an item's refresh stores as its parental score.
///
/// Port of `BaseItem.OnMetadataChanged`, which `LibraryManager.UpdateItemsAsync`
/// runs before every save and `MetadataService.BeforeSave` on every refresh:
/// `GetParentalRatingScore`, the item's custom rating,
/// else its official rating, each found along its display chain
/// (`CustomRatingForComparison`, `OfficialRatingForComparison`), scored
/// against its `GetPreferredMetadataCountryCode()`. The library scan and a
/// metadata edit call the implementation directly; this is the seam the
/// provider manager and the Live TV guide refresh, below it in the crate
/// graph, reach it through.
#[async_trait]
pub trait ParentalRatingScorer: Send + Sync {
    /// Sets each row's `InheritedParentalRatingValue` and
    /// `InheritedParentalRatingSubValue` (both `None` when nothing in its
    /// display chain is rated, or the rating has no score), and the
    /// `UnratedType` its kind blocks under, from the row as passed and its
    /// ancestors as stored.
    ///
    /// # Errors
    ///
    /// A storage read failure, or a parent chain that loops.
    async fn update_rating_scores(
        &self,
        items: &mut [ferrofin_db::entities::base_items::BaseItemEntity],
    ) -> Result<(), ServiceError>;
}

fn _assert_object_safe_parental_rating_scorer(_: &dyn ParentalRatingScorer) {}

#[cfg(test)]
mod tests {
    use super::DynamicMetadataProvider as _;
    use super::{ItemUpdateType, MetadataRefreshMode, MetadataRefreshOptions, RefreshPriority};
    use async_trait::async_trait;

    #[test]
    fn enums_default_to_the_no_op_variant() {
        assert_eq!(RefreshPriority::default(), RefreshPriority::Low);
        assert_eq!(MetadataRefreshMode::default(), MetadataRefreshMode::None);
        assert_eq!(ItemUpdateType::default(), ItemUpdateType::None);
    }

    #[test]
    fn refresh_options_default_mirrors_the_c_sharp_constructor() {
        let o = MetadataRefreshOptions::default();
        assert!(!o.replace_all_metadata);
        assert!(!o.replace_all_images);
        // `new MetadataRefreshOptions(directoryService)` sets the metadata
        // mode to `Default`, and its base `ImageRefreshOptions()` constructor
        // sets `ImageRefreshMode = Default` too (`ImageRefreshOptions.cs:14`).
        assert_eq!(o.metadata_refresh_mode, MetadataRefreshMode::Default);
        assert_eq!(o.image_refresh_mode, MetadataRefreshMode::Default);
        assert!(o.search_result.is_none());
        assert!(!o.force_save);
        assert!(!o.regenerate_trickplay);
    }

    /// `ItemRefreshController.cs:76-89`: `ForceSave` is any full refresh or
    /// any replace, `RemoveOldMetadata` is `replaceAllMetadata`. The three
    /// dashboard choices (`refreshdialog.js:76-90`) map as the plan's table.
    #[test]
    fn item_refresh_options_follow_the_controller_rule() {
        use MetadataRefreshMode::{Default, FullRefresh, None as NoRefresh};
        let scan = MetadataRefreshOptions::for_item_refresh(Default, Default, false, false, false);
        assert!(!scan.force_save && !scan.remove_old_metadata);
        let missing =
            MetadataRefreshOptions::for_item_refresh(FullRefresh, FullRefresh, false, true, true);
        assert!(missing.force_save && !missing.remove_old_metadata);
        assert!(missing.replace_all_images && missing.regenerate_trickplay);
        let replace =
            MetadataRefreshOptions::for_item_refresh(FullRefresh, FullRefresh, true, false, false);
        assert!(replace.force_save && replace.remove_old_metadata);
        // The route's own defaults (`None`/`None`) save nothing by force.
        let bare =
            MetadataRefreshOptions::for_item_refresh(NoRefresh, NoRefresh, false, false, false);
        assert!(!bare.force_save);
        assert!(
            MetadataRefreshOptions::for_item_refresh(NoRefresh, FullRefresh, false, false, false)
                .force_save
        );
        assert!(
            MetadataRefreshOptions::for_item_refresh(NoRefresh, NoRefresh, false, true, false)
                .force_save
        );
    }

    struct LegacyDynamicProvider;

    #[async_trait]
    impl super::DynamicMetadataProvider for LegacyDynamicProvider {
        fn name(&self) -> &'static str {
            "Legacy"
        }

        async fn lookup(
            &self,
            _: &super::DynamicMetadataLookup,
        ) -> Result<Option<super::DynamicMetadataResult>, super::ServiceError> {
            Ok(Some(super::DynamicMetadataResult {
                overview: Some("legacy overview".to_owned()),
                ..Default::default()
            }))
        }
    }

    #[tokio::test]
    async fn legacy_dynamic_provider_projects_with_safe_v2_defaults() {
        let lookup = super::DynamicMetadataLookup {
            item_id: uuid::Uuid::new_v4(),
            ..Default::default()
        };
        let context = super::DynamicMetadataLookupContext {
            lookup,
            filename: Some("movie.mkv".to_owned()),
            ..Default::default()
        };
        let answer = LegacyDynamicProvider
            .lookup_v2(&context)
            .await
            .expect("lookup")
            .expect("answer");
        assert_eq!(answer.base.overview.as_deref(), Some("legacy overview"));
        assert!(answer.title.is_none());
        assert!(answer.original_title.is_none());
        assert!(answer.sort_title.is_none());
        assert!(answer.premiere_date.is_none());
        assert!(answer.result_language.is_none());
        assert_eq!(answer.people, Vec::<super::DynamicMetadataPerson>::new());
        assert_eq!(
            LegacyDynamicProvider.identify(&context).await.unwrap(),
            Vec::<super::DynamicMetadataSearchResult>::new()
        );
        assert_eq!(
            LegacyDynamicProvider
                .search(&super::DynamicMetadataSearchRequest::default())
                .await
                .unwrap(),
            Vec::<super::DynamicMetadataSearchResult>::new()
        );
        assert!(
            LegacyDynamicProvider
                .artwork_candidates(&context.lookup, &[])
                .await
                .unwrap()
                .is_empty()
        );
    }
}
