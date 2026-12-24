//! Host-owned dynamic artwork persistence and replacement safety.

use std::sync::{Arc, Mutex};

use ferrofin_db::entities::base_items::BaseItemEntity;
use ferrofin_model::{
    configuration::{ImageOption, LibraryOptions, TypeOptions},
    entities::{ImageType, MediaStreamType},
    entities_media::MediaStream,
};
use ferrofin_traits::{
    error::ServiceError,
    library::VirtualFolderManager,
    options::ItemImageInfo,
    providers::{DynamicMetadataLookup, DynamicMetadataProvider},
};
use uuid::Uuid;

use super::{ArtworkCache, ArtworkPass, FetcherPolicy, ImageFetch, LibraryScanner};
use crate::{
    file_system::FerrofinFileSystem, item_persistence_service::FerrofinItemPersistenceService,
    virtual_folder_manager::FerrofinVirtualFolderManager,
};

#[derive(Default)]
struct ArtworkRecorder {
    offered: Arc<Mutex<Vec<ImageType>>>,
    provider_ids: Arc<Mutex<Vec<(String, String)>>>,
    video_dimensions: Mutex<Option<(u32, u32)>>,
    fail: bool,
    png: Vec<u8>,
}

#[async_trait::async_trait]
impl DynamicMetadataProvider for ArtworkRecorder {
    fn name(&self) -> &'static str {
        "ArtworkPlugin"
    }

    fn library_gated(&self) -> bool {
        true
    }

    fn supported_image_types(&self) -> Vec<ImageType> {
        vec![ImageType::Primary, ImageType::Thumb, ImageType::Backdrop]
    }

    async fn lookup(
        &self,
        _: &DynamicMetadataLookup,
    ) -> Result<Option<ferrofin_traits::providers::DynamicMetadataResult>, ServiceError> {
        Ok(None)
    }

    async fn images(
        &self,
        item: &DynamicMetadataLookup,
        wanted: &[ImageType],
    ) -> Result<Vec<(ImageType, Vec<u8>)>, ServiceError> {
        *self.offered.lock().expect("offered") = wanted.to_vec();
        *self.provider_ids.lock().expect("provider ids") = item.provider_ids.clone();
        *self.video_dimensions.lock().expect("video dimensions") = item.video_dimensions;
        if self.fail {
            return Err(ServiceError::backend("test image download failure"));
        }
        Ok(wanted
            .iter()
            .map(|kind| (*kind, self.png.clone()))
            .collect())
    }
}

fn test_png() -> Vec<u8> {
    test_png_with_color([20, 30, 40, 255])
}

fn test_png_with_color(color: [u8; 4]) -> Vec<u8> {
    let mut encoded = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(2, 2, image::Rgba(color))
        .write_to(&mut encoded, image::ImageFormat::Png)
        .expect("encode png");
    encoded.into_inner()
}

async fn scanner(tmp: &std::path::Path, provider: Arc<ArtworkRecorder>) -> LibraryScanner {
    let db = ferrofin_db::database::Database::connect_in_memory()
        .await
        .expect("database");
    db.run_migrations().await.expect("migrations");
    let persistence = Arc::new(FerrofinItemPersistenceService::new(db));
    let folders: Arc<dyn VirtualFolderManager> = Arc::new(
        FerrofinVirtualFolderManager::new(tmp.join("views")).with_item_store(persistence.clone()),
    );
    LibraryScanner::new(folders, Arc::new(FerrofinFileSystem::new()), persistence)
        .with_metadata_dir(tmp.join("metadata"))
        .with_dynamic_providers(vec![provider])
}

fn options() -> LibraryOptions {
    LibraryOptions {
        type_options: vec![TypeOptions {
            type_: Some("Movie".to_owned()),
            image_fetchers: vec!["ArtworkPlugin".to_owned()],
            image_fetcher_order: vec!["ArtworkPlugin".to_owned()],
            image_options: vec![
                ImageOption {
                    type_: ImageType::Primary,
                    limit: 1,
                    min_width: 0,
                },
                ImageOption {
                    type_: ImageType::Thumb,
                    limit: 1,
                    min_width: 0,
                },
                ImageOption {
                    type_: ImageType::Backdrop,
                    limit: 3,
                    min_width: 0,
                },
            ],
            ..TypeOptions::default()
        }],
        ..LibraryOptions::default()
    }
}

fn item(id: Uuid) -> BaseItemEntity {
    BaseItemEntity {
        id: id.to_string(),
        type_: "MediaBrowser.Controller.Entities.Movies.Movie".to_owned(),
        name: Some("Translated display title".to_owned()),
        ..BaseItemEntity::default()
    }
}

fn pass<'a>(
    entity: &'a BaseItemEntity,
    options: &'a LibraryOptions,
    stored: Option<&'a [ItemImageInfo]>,
    cancel: &'a super::ScanCancel,
    remove_existing: bool,
) -> ArtworkPass<'a> {
    ArtworkPass {
        entity,
        streams: &[],
        policy: FetcherPolicy {
            options: Some(options),
            replace_images: remove_existing,
            ..FetcherPolicy::default()
        },
        embedded_images: Vec::new(),
        nfo_images: Vec::new(),
        remote: ImageFetch::All,
        remove_existing,
        dynamic_images: true,
        stored,
        locked: false,
        judge_local_images: false,
        prefer_local_images: false,
        cancel,
    }
}

#[tokio::test]
async fn image_refresh_uses_settled_ids_and_declared_types_with_limits() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let provider = Arc::new(ArtworkRecorder {
        png: test_png(),
        ..Default::default()
    });
    let scanner = scanner(tmp.path(), Arc::clone(&provider)).await;
    let id = Uuid::new_v4();
    let mut entity = item(id);
    let mut probe = super::MediaInfo::default();
    probe.media_source.media_streams.push(MediaStream {
        stream_type: MediaStreamType::Video,
        width: Some(2560),
        height: Some(1440),
        ..Default::default()
    });
    LibraryScanner::apply_probe(&mut entity, Some(&probe), false, FetcherPolicy::default());
    let mut cache = ArtworkCache::default();
    let settled = vec![("MetaTube".to_owned(), "42".to_owned())];
    cache
        .item_provider_ids
        .insert(entity.id.clone(), settled.clone());
    let cancel = super::ScanCancel::new();
    let library_options = options();

    let (images, cut_short, _) = scanner
        .collect_artwork(
            id,
            pass(&entity, &library_options, None, &cancel, false),
            &mut cache,
        )
        .await;

    assert!(!cut_short);
    let images = images.expect("downloaded artwork");
    for kind in [ImageType::Primary, ImageType::Thumb, ImageType::Backdrop] {
        assert!(
            images.iter().any(|image| image.image_type == kind),
            "{kind:?}"
        );
    }
    assert_eq!(
        images
            .iter()
            .filter(|image| image.image_type == ImageType::Backdrop)
            .count(),
        3
    );
    assert!(
        images
            .iter()
            .all(|image| std::path::Path::new(&image.path).is_file())
    );
    assert_eq!(
        *provider.provider_ids.lock().expect("provider ids"),
        settled
    );
    assert_eq!(
        *provider.video_dimensions.lock().expect("video dimensions"),
        Some((2560, 1440))
    );
    assert_eq!(
        *provider.offered.lock().expect("offered"),
        [
            ImageType::Primary,
            ImageType::Thumb,
            ImageType::Backdrop,
            ImageType::Backdrop,
            ImageType::Backdrop
        ]
    );
}

#[tokio::test]
async fn failed_full_replacement_keeps_the_previous_art_and_ids() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let provider = Arc::new(ArtworkRecorder {
        fail: true,
        png: test_png(),
        ..Default::default()
    });
    let scanner = scanner(tmp.path(), Arc::clone(&provider)).await;
    let id = Uuid::new_v4();
    let entity = item(id);
    let settled = vec![("MetaTube".to_owned(), "42".to_owned())];
    let directory = ferrofin_providers::local_images::own_art_dir(&tmp.path().join("metadata"), id);
    std::fs::create_dir_all(&directory).expect("art directory");
    let old_path = directory.join("poster.png");
    std::fs::write(&old_path, test_png()).expect("old poster");
    let old = ItemImageInfo {
        path: old_path.to_string_lossy().into_owned(),
        image_type: ImageType::Primary,
        date_modified: chrono::Utc::now(),
        width: 2,
        height: 2,
        blur_hash: None,
    };
    let stored = [old.clone()];
    let mut cache = ArtworkCache::default();
    cache
        .item_provider_ids
        .insert(entity.id.clone(), settled.clone());
    let cancel = super::ScanCancel::new();
    let library_options = options();

    let (images, _, _) = scanner
        .collect_artwork(
            id,
            pass(&entity, &library_options, Some(&stored), &cancel, true),
            &mut cache,
        )
        .await;

    assert!(old_path.is_file());
    assert_eq!(std::fs::read(&old_path).expect("old bytes"), test_png());
    assert!(
        images
            .expect("stored artwork")
            .iter()
            .any(|image| image.path == old.path)
    );
    assert_eq!(
        *provider.provider_ids.lock().expect("provider ids"),
        settled
    );
}

#[tokio::test]
async fn successful_full_replacement_updates_the_previous_art() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let new_png = test_png();
    let provider = Arc::new(ArtworkRecorder {
        png: new_png.clone(),
        ..Default::default()
    });
    let scanner = scanner(tmp.path(), Arc::clone(&provider)).await;
    let id = Uuid::new_v4();
    let entity = item(id);
    let settled = vec![("MetaTube".to_owned(), "42".to_owned())];
    let directory = ferrofin_providers::local_images::own_art_dir(&tmp.path().join("metadata"), id);
    std::fs::create_dir_all(&directory).expect("art directory");
    let old_path = directory.join("poster.png");
    std::fs::write(&old_path, test_png_with_color([220, 30, 40, 255])).expect("old poster");
    let old = ItemImageInfo {
        path: old_path.to_string_lossy().into_owned(),
        image_type: ImageType::Primary,
        date_modified: chrono::Utc::now(),
        width: 2,
        height: 2,
        blur_hash: None,
    };
    let stored = [old];
    let mut cache = ArtworkCache::default();
    cache
        .item_provider_ids
        .insert(entity.id.clone(), settled.clone());
    let cancel = super::ScanCancel::new();
    let library_options = options();

    let (images, _, _) = scanner
        .collect_artwork(
            id,
            pass(&entity, &library_options, Some(&stored), &cancel, true),
            &mut cache,
        )
        .await;

    assert_eq!(
        std::fs::read(&old_path).expect("replacement poster"),
        new_png
    );
    assert!(images.expect("replacement artwork").iter().any(|image| {
        image.image_type == ImageType::Primary && image.path == old_path.to_string_lossy()
    }));
    assert_eq!(
        *provider.provider_ids.lock().expect("provider ids"),
        settled
    );
}
