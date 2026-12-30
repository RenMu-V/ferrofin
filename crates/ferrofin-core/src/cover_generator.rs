//! [`FerrofinCoverGenerator`] — core dynamic library cover generator backed by
//! the vendored `wio-ki/MoviePilot-Plugins` rendering engine (`covergen/`).
//!
//! Reads artwork directly from Ferrofin's own [`ItemRepository`] (no HTTP
//! loopback, no plugin wrapper), stages local files into a temporary directory,
//! runs `covergen/render.py` under a bounded concurrency semaphore, and saves
//! the finished static or animated cover directly via [`ProviderManager::save_image`].

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ferrofin_db::Database;
use ferrofin_model::cover_generator::{
    ALLOWED_AUTO_ROTATE_DAYS, CoverCatalogDto, CoverFontDto, CoverGenerateRequestDto,
    CoverGenerateResultDto, CoverStyleDto,
};
use ferrofin_model::data::BaseItemKind;
use ferrofin_model::dto::SortOrder;
use ferrofin_model::entities::ImageType;
use ferrofin_model::live_tv::ItemSortBy;
use ferrofin_traits::cover_generator::CoverGenerator;
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::options::{InternalItemsQuery, ItemImageInfo};
use ferrofin_traits::persistence::ItemRepository;
use ferrofin_traits::providers::ProviderManager;
use rand::SeedableRng as _;
use rand::seq::SliceRandom as _;
use serde::Deserialize;
use serde_json::json;
use tokio::io::AsyncWriteExt as _;
use tokio::sync::Semaphore;
use tracing::{info, warn};
use uuid::Uuid;

/// Prefix for per-library cover generator settings stored in `FerrofinMeta`.
const META_KEY_PREFIX: &str = "cover_gen:";

/// Maximum number of concurrent cover renders (protects RAM/CPU on small VPSes).
const MAX_CONCURRENT_RENDERS: usize = 2;

/// Hard timeout per render invocation (animated WebP/GIF encoding uses ffmpeg).
const RENDER_TIMEOUT: Duration = Duration::from_secs(180);

/// Initial delay after server boot before the first due-cover rotation check.
const ROTATION_STARTUP_DELAY: Duration = Duration::from_secs(120);

/// Polling cadence for checking libraries with automatic cover rotation enabled.
const ROTATION_CHECK_INTERVAL: Duration = Duration::from_secs(30 * 60);

/// Minimum and maximum candidate IDs requested from SQLite per random sampling
/// pass. SQLite `ORDER BY RANDOM() LIMIT N` still draws uniformly from the
/// entire library (no fixed 256-item pool cap) while avoiding loading tens of
/// thousands of UUIDs into memory for large libraries.
const SAMPLE_BATCH_MIN: usize = 32;
const SAMPLE_BATCH_MAX: usize = 128;

/// Upper bound on recently-seen item IDs pushed into SQL `NOT IN (...)` so
/// long shuffle histories never exceed SQLite's bind-parameter limit.
const MAX_SQL_EXCLUDE_IDS: usize = 512;

/// Parameters for one library artwork sampling pass.
struct SamplePlan<'a> {
    library_id: Uuid,
    prefer_poster: bool,
    target_count: usize,
    seed: u64,
    pin_ids: &'a [Uuid],
    exclude_ids: &'a [Uuid],
}

/// Static definition of the 16 cover styles ported from `wio-ki/MoviePilot-Plugins`.
const STYLES: &[(u8, &str, &str, &str, u8, bool)] = &[
    (
        1,
        "序幕",
        "满屏竖幅画廊，一幅展开，标题和标签落在展开的画面里",
        "画幅舒展换位，标题淡出再升起",
        6,
        true,
    ),
    (
        2,
        "巨幕",
        "满幅大图配粗宋体片名，角落的玻璃小窗预告下一张",
        "镜头推近叠化，小窗上滑换片",
        4,
        false,
    ),
    (
        3,
        "404",
        "黑底上巨大的 404 透出一整幅图，主副标题清楚地写在下面",
        "一阵信号不良的闪烁后变成完整大图，再闪回下一张的 404",
        4,
        false,
    ),
    (
        4,
        "预告",
        "右侧平行四边形的大图，左下角一排同样斜度的细刻度和编号",
        "斜切成条错开滑入，刻度点亮下一根",
        4,
        false,
    ),
    (
        5,
        "环幕",
        "站在弧形巨幕中间，两侧画面朝你包过来，标题居中",
        "整圈弧幕平稳转动",
        6,
        true,
    ),
    (
        6,
        "景深",
        "大卡后面层层后退的卡片，标题落在最前面一张上",
        "前卡飞向镜头，后卡依次上前",
        5,
        false,
    ),
    (
        7,
        "详情",
        "虚化背景上的预告大卡，右侧标题和播放键，下方露出同系列",
        "缩略图放大成主卡，其余左移补位",
        6,
        false,
    ),
    (
        8,
        "扇面",
        "海报沿大圆弧排成扇形，粗宋体标题居中在上方",
        "扇面转动一格，带一点回弹",
        8,
        true,
    ),
    (
        9,
        "百叶",
        "海报三色调印在立体百叶窗上，片名在左，完整海报在右",
        "整幅画面像百叶窗一样逐条翻面",
        3,
        true,
    ),
    (
        10,
        "对开",
        "整幅海报在左，右边是取自海报的色块和片名，前后两张颜色不重样",
        "新海报从上往下切入，色块带着片名从下往上升起",
        3,
        true,
    ),
    (
        11,
        "月洞",
        "深色墙上开一扇顶天的大拱龛，整幅海报装在卡纸里，片名刻在右侧墙上",
        "旧画顺着龛口滑上去，下一幅从下面推上来，墙的颜色跟着换",
        3,
        true,
    ),
    (
        12,
        "展墙",
        "纸墙上一块说明板写着竖排片名，横杆上挂着一排大小不一的画",
        "整排挂画缓缓向左滑过，一幅接一幅从板后出来",
        3,
        true,
    ),
    (
        13,
        "焦距",
        "现代微单取景器构图：四角对焦括号、十字准星与曝光标尺",
        "绿框合焦锁定，双帘快门中缝合拢闪拍切出新画",
        4,
        false,
    ),
    (
        14,
        "叠影",
        "美术馆典藏展墙光影与渐层粗宋体，右侧三张海报错层悬浮",
        "前卡右上弧线飞旋钻回牌底，后卡弹性扶正迎光扫过",
        3,
        true,
    ),
    (
        15,
        "胶卷",
        "大斜角 35mm 电影胶片带斜贯画布，镂空齿孔映出暗房流光",
        "整条胶片带连同齿孔疾速斜向过片，带抓片回弹",
        4,
        false,
    ),
    (
        16,
        "窥视",
        "暗红血脉缠绕的漆黑深渊中央，巨眼透视剧照与划刻片名",
        "血脉脉动蔓延，巨眼闭合成猩红血缝切出新画再骤然睁开",
        4,
        false,
    ),
];

/// Built-in font presets bundled in the Ferrofin runtime image.
const FONTS: &[(&str, &str, bool)] = &[
    ("auto", "跟随风格", true),
    ("glowbold", "未来荧黑 Bold", true),
    ("glowheavy", "未来荧黑 Heavy", true),
    ("serifblack", "思源宋体 Black", true),
    ("smiley", "得意黑", true),
    ("interbold", "Inter Bold (英文)", false),
    ("interblack", "Inter Black (英文)", false),
    ("intersemi", "Inter SemiBold (英文)", false),
    ("dmserif", "DM Serif Display (英文)", false),
];

/// Builds the full 16-style catalog DTO.
#[must_use]
pub fn builtin_catalog() -> CoverCatalogDto {
    let styles = STYLES
        .iter()
        .map(
            |&(index, name, desc, motion, slots, poster)| CoverStyleDto {
                index,
                name: name.to_owned(),
                description: desc.to_owned(),
                motion: motion.to_owned(),
                slots,
                poster,
            },
        )
        .collect();
    let fonts = FONTS
        .iter()
        .map(|&(key, label, cjk)| CoverFontDto {
            key: key.to_owned(),
            label: label.to_owned(),
            cjk,
        })
        .collect();
    CoverCatalogDto { styles, fonts }
}

fn style_meta(index: u8) -> (u8, &'static str, u8, bool) {
    STYLES
        .iter()
        .find(|s| s.0 == index)
        .copied()
        .map_or((1, "序幕", 6, true), |s| (s.0, s.1, s.4, s.5))
}

/// RAII temporary directory guard (avoids adding `tempfile` to non-dev deps).
struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn create() -> Result<Self, ServiceError> {
        let dir =
            std::env::temp_dir().join(format!("ferrofin-covergen-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir)
            .map_err(|err| ServiceError::backend(format!("creating covergen temp dir: {err}")))?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Deserialize)]
struct RenderOutput {
    ok: bool,
    #[serde(default)]
    mime_type: String,
    #[serde(default)]
    error: Option<String>,
}

/// Concrete core library cover generator.
#[derive(Clone)]
pub struct FerrofinCoverGenerator {
    db: Database,
    items: Arc<dyn ItemRepository>,
    providers: Arc<dyn ProviderManager>,
    script_path: PathBuf,
    fonts_dir: PathBuf,
    cache_fonts_dir: PathBuf,
    semaphore: Arc<Semaphore>,
}

impl std::fmt::Debug for FerrofinCoverGenerator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FerrofinCoverGenerator")
            .field("script_path", &self.script_path)
            .field("fonts_dir", &self.fonts_dir)
            .finish_non_exhaustive()
    }
}

impl FerrofinCoverGenerator {
    /// Creates the generator pointing at the baked-in `covergen/` assets
    /// (overrideable via `FERROFIN_COVERGEN_DIR` for tests/dev).
    #[must_use]
    pub fn new(
        db: Database,
        items: Arc<dyn ItemRepository>,
        providers: Arc<dyn ProviderManager>,
        cache_dir: &Path,
    ) -> Self {
        let root = std::env::var_os("FERROFIN_COVERGEN_DIR").map_or_else(
            || PathBuf::from("/usr/share/ferrofin/covergen"),
            PathBuf::from,
        );
        let script_path = root.join("render.py");
        let fonts_dir = root.join("fonts");
        let cache_fonts_dir = cache_dir.join("cover-fonts");
        Self {
            db,
            items,
            providers,
            script_path,
            fonts_dir,
            cache_fonts_dir,
            semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_RENDERS)),
        }
    }

    async fn library_name(&self, library_id: Uuid) -> Result<String, ServiceError> {
        let item = self
            .items
            .retrieve_item(library_id)
            .await?
            .ok_or_else(|| ServiceError::not_found(format!("library {library_id}")))?;
        Ok(item
            .name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| "媒体库".to_owned()))
    }

    async fn read_stored_config(&self, library_id: Uuid) -> Option<CoverGenerateRequestDto> {
        let key = format!("{META_KEY_PREFIX}{library_id}");
        self.db
            .meta_get(&key)
            .await
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<CoverGenerateRequestDto>(&raw).ok())
    }

    /// Checks all libraries with persisted cover configs and regenerates covers
    /// whose configured `auto_rotate_days` interval has elapsed.
    ///
    /// Runs sequentially so multiple due libraries never compete for CPU/RAM.
    ///
    /// # Errors
    /// Returns [`ServiceError`] if listing metadata from SQLite fails.
    pub async fn rotate_due_covers(&self) -> Result<usize, ServiceError> {
        let entries = self
            .db
            .meta_list_prefix(META_KEY_PREFIX)
            .await
            .map_err(|err| ServiceError::backend(format!("listing cover configs: {err}")))?;
        let now = Utc::now();
        let mut rotated = 0usize;

        for (key, raw) in entries {
            let Some(id_str) = key.strip_prefix(META_KEY_PREFIX) else {
                continue;
            };
            let Ok(library_id) = Uuid::parse_str(id_str) else {
                continue;
            };
            let Ok(cfg) = serde_json::from_str::<CoverGenerateRequestDto>(&raw) else {
                continue;
            };
            if !is_rotation_due(&cfg, now) {
                continue;
            }
            match self.items.retrieve_item(library_id).await {
                Ok(Some(_)) => {}
                Ok(None) => continue,
                Err(err) => {
                    warn!(
                        %err,
                        %library_id,
                        "auto cover rotation skipped: failed to query library"
                    );
                    continue;
                }
            }
            let rotate_req = CoverGenerateRequestDto {
                seed: Some(default_seed()),
                exclude_item_ids: cfg.last_sampled_item_ids.clone(),
                pin_item_ids: Vec::new(),
                ..cfg
            };
            match self.render(library_id, rotate_req, true).await {
                Ok(_) => {
                    rotated += 1;
                    info!(%library_id, "automatically rotated library cover");
                }
                Err(err) => {
                    warn!(%err, %library_id, "automatic library cover rotation failed");
                }
            }
        }
        Ok(rotated)
    }

    /// Spawns the background loop that periodically rotates due library covers.
    #[must_use]
    pub fn start_rotation_loop(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let generator = Arc::clone(self);
        tokio::spawn(tracing::Instrument::instrument(
            async move {
                tokio::time::sleep(ROTATION_STARTUP_DELAY).await;
                let mut ticker = tokio::time::interval(ROTATION_CHECK_INTERVAL);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    ticker.tick().await;
                    if let Err(err) = generator.rotate_due_covers().await {
                        warn!(%err, "scheduled cover rotation pass failed");
                    }
                }
            },
            tracing::info_span!(
                parent: None,
                "cover_auto_rotate",
                task = "cover_auto_rotate",
                trigger = "interval"
            ),
        ))
    }

    /// Samples up to `plan.target_count` items from `plan.library_id` that have
    /// local poster/backdrop artwork and stages them into `dest_dir` using the
    /// `framing.py` convention (`1.<ext>` + optional `1.alt.<ext>`).
    ///
    /// Counts the true number of eligible items across the entire library (with
    /// no hardcoded 256-item ceiling) and draws uniformly via SQLite
    /// `ORDER BY RANDOM()` while excluding recently seen IDs directly in SQL.
    async fn stage_library_artwork(
        &self,
        plan: &SamplePlan<'_>,
        dest_dir: &Path,
    ) -> Result<(Vec<Uuid>, usize), ServiceError> {
        let typed_kinds = typed_media_kinds();
        let img_types = artwork_image_types();

        let typed_count = self
            .count_eligible_items(plan.library_id, typed_kinds.clone(), &img_types)
            .await?;

        let include_untyped = typed_count < plan.target_count.saturating_mul(4);
        let pool_count = if include_untyped {
            let any_count = self
                .count_eligible_items(plan.library_id, Vec::new(), &img_types)
                .await?;
            typed_count.max(any_count)
        } else {
            typed_count
        };

        let batch_limit = sample_batch_limit(plan.target_count);
        let sql_excludes = build_sql_exclude_ids(plan.library_id, plan.pin_ids, plan.exclude_ids);
        let mut staged_ids = Vec::with_capacity(plan.target_count);
        let mut tried_ids = HashSet::with_capacity(plan.target_count.saturating_mul(4));

        // 1. Honor pinned items first (e.g. "Generate & Apply" reusing preview).
        self.stage_candidates(
            plan.pin_ids,
            plan.prefer_poster,
            plan.target_count,
            dest_dir,
            &mut staged_ids,
            &mut tried_ids,
        )
        .await;

        // 2. Sample unseen typed media items across the entire library.
        if staged_ids.len() < plan.target_count && typed_count > 0 {
            self.stage_random_batch(
                plan,
                typed_kinds.clone(),
                &img_types,
                sql_excludes.clone(),
                batch_limit,
                dest_dir,
                &mut staged_ids,
                &mut tried_ids,
            )
            .await?;
        }

        // 3. Supplement with untyped descendants (e.g. Folder items with local
        // artwork) when typed items are sparse or could not fill all slots.
        if staged_ids.len() < plan.target_count && (include_untyped || staged_ids.is_empty()) {
            self.stage_random_batch(
                plan,
                Vec::new(),
                &img_types,
                sql_excludes,
                batch_limit,
                dest_dir,
                &mut staged_ids,
                &mut tried_ids,
            )
            .await?;
        }

        // 4. Fallback when `exclude_ids` exhausted unseen items: sample again
        // across the full library without `exclude_ids` so every slot fills.
        if staged_ids.len() < plan.target_count && !plan.exclude_ids.is_empty() {
            let fallback_kinds = if include_untyped {
                Vec::new()
            } else {
                typed_kinds
            };
            self.stage_random_batch(
                plan,
                fallback_kinds,
                &img_types,
                vec![plan.library_id],
                batch_limit,
                dest_dir,
                &mut staged_ids,
                &mut tried_ids,
            )
            .await?;
        }

        let effective_pool = pool_count.max(staged_ids.len());
        Ok((staged_ids, effective_pool))
    }

    async fn count_eligible_items(
        &self,
        library_id: Uuid,
        include_item_types: Vec<BaseItemKind>,
        image_types: &[ImageType],
    ) -> Result<usize, ServiceError> {
        let page = self
            .items
            .get_items(&InternalItemsQuery {
                parent_id: library_id,
                recursive: true,
                include_item_types,
                image_types: image_types.to_vec(),
                exclude_item_ids: vec![library_id],
                limit: Some(0),
                enable_total_record_count: true,
                ..InternalItemsQuery::default()
            })
            .await?;
        Ok(usize::try_from(page.total_record_count.max(0)).unwrap_or(0))
    }

    #[allow(clippy::too_many_arguments)]
    async fn stage_random_batch(
        &self,
        plan: &SamplePlan<'_>,
        include_item_types: Vec<BaseItemKind>,
        image_types: &[ImageType],
        exclude_item_ids: Vec<Uuid>,
        limit: i32,
        dest_dir: &Path,
        staged_ids: &mut Vec<Uuid>,
        tried_ids: &mut HashSet<Uuid>,
    ) -> Result<(), ServiceError> {
        let batch = self
            .items
            .get_item_ids(&InternalItemsQuery {
                parent_id: plan.library_id,
                recursive: true,
                include_item_types,
                image_types: image_types.to_vec(),
                exclude_item_ids,
                order_by: vec![(ItemSortBy::Random, SortOrder::Ascending)],
                limit: Some(limit),
                ..InternalItemsQuery::default()
            })
            .await?;
        let ordered = order_candidates(&batch, &[], plan.exclude_ids, plan.seed);
        self.stage_candidates(
            &ordered,
            plan.prefer_poster,
            plan.target_count,
            dest_dir,
            staged_ids,
            tried_ids,
        )
        .await;
        Ok(())
    }

    async fn stage_candidates(
        &self,
        candidates: &[Uuid],
        prefer_poster: bool,
        target_count: usize,
        dest_dir: &Path,
        staged_ids: &mut Vec<Uuid>,
        tried_ids: &mut HashSet<Uuid>,
    ) {
        for &id in candidates {
            if staged_ids.len() >= target_count {
                break;
            }
            if !tried_ids.insert(id) {
                continue;
            }
            let Ok(served) = self.items.get_image_infos_to_serve(id).await else {
                continue;
            };
            let (main_img, alt_img) = pick_pair(&served.images, prefer_poster);
            let Some(main_path) = main_img else {
                continue;
            };
            let idx = staged_ids.len() + 1;
            if stage_image_file(&main_path, dest_dir, &idx.to_string()).await {
                if let Some(alt_path) = alt_img {
                    let _ = stage_image_file(&alt_path, dest_dir, &format!("{idx}.alt")).await;
                }
                staged_ids.push(id);
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn render(
        &self,
        library_id: Uuid,
        req: CoverGenerateRequestDto,
        apply: bool,
    ) -> Result<CoverGenerateResultDto, ServiceError> {
        let library_name = self.library_name(library_id).await?;
        let auto_rotate_days = validate_auto_rotate_days(req.auto_rotate_days)?;
        let (style_index, style_name, slots, prefer_poster) = style_meta(req.style_index);
        let animated = apply && req.animated;
        let seed = req.seed.unwrap_or_else(default_seed);
        let target_count = if animated {
            usize::from(slots).max(6)
        } else {
            usize::from(slots)
        };

        let temp = TempDirGuard::create()?;
        let media_dir = temp.path().join("media");
        tokio::fs::create_dir_all(&media_dir)
            .await
            .map_err(|err| ServiceError::backend(format!("creating media dir: {err}")))?;

        let pin_ids: Vec<Uuid> = req
            .pin_item_ids
            .iter()
            .filter_map(|s| Uuid::parse_str(s).ok())
            .collect();
        let exclude_ids: Vec<Uuid> = req
            .exclude_item_ids
            .iter()
            .filter_map(|s| Uuid::parse_str(s).ok())
            .collect();
        let sample_plan = SamplePlan {
            library_id,
            prefer_poster,
            target_count,
            seed,
            pin_ids: &pin_ids,
            exclude_ids: &exclude_ids,
        };
        let (staged_ids, pool_count) = self.stage_library_artwork(&sample_plan, &media_dir).await?;
        let source_count = staged_ids.len();
        if source_count == 0 {
            return Err(ServiceError::invalid_input(
                "该媒体库暂无可用的本地海报或背景图，请先扫描并刮削媒体库后再生成封面",
            ));
        }

        let output_path = temp.path().join("cover.bin");
        let title_zh = req
            .title_zh
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&library_name)
            .to_owned();
        let title_en = req.title_en.as_deref().map_or("", str::trim).to_owned();

        let job_json = json!({
            "mode": if apply { "generate" } else { "preview" },
            "style_index": style_index,
            "animated": animated,
            "animation_format": normalize_anim_format(&req.animation_format),
            "animation_duration": req.animation_duration.clamp(4, 24),
            "animation_fps": req.animation_fps.clamp(6, 24),
            "library_dir": media_dir.to_string_lossy(),
            "fonts_dir": self.fonts_dir.to_string_lossy(),
            "cache_fonts_dir": self.cache_fonts_dir.to_string_lossy(),
            "output_path": output_path.to_string_lossy(),
            "title_zh": title_zh,
            "title_en": title_en,
            "main_font": req.main_font,
            "sub_font": req.sub_font,
            "accent_color": req.accent_color,
            "blur_size": req.blur_size.min(120),
            "color_ratio": req.color_ratio.clamp(0.0, 1.0),
        });

        let _permit = self
            .semaphore
            .acquire()
            .await
            .map_err(|_| ServiceError::backend("cover generator semaphore closed"))?;

        let (mime_type, bytes) = self.invoke_renderer(&job_json, &output_path).await?;
        let size_bytes = bytes.len();

        let sampled_item_ids: Vec<String> = staged_ids
            .into_iter()
            .map(|id| id.to_string())
            .collect();

        if apply {
            self.providers
                .save_image(library_id, &bytes, &mime_type, ImageType::Primary, None)
                .await?;
            let saved_cfg = CoverGenerateRequestDto {
                style_index,
                animated: req.animated,
                animation_format: normalize_anim_format(&req.animation_format).to_owned(),
                animation_duration: req.animation_duration.clamp(4, 24),
                animation_fps: req.animation_fps.clamp(6, 24),
                title_zh: Some(title_zh),
                title_en: (!title_en.is_empty()).then_some(title_en),
                main_font: req.main_font,
                sub_font: req.sub_font,
                accent_color: req.accent_color.filter(|s| !s.trim().is_empty()),
                blur_size: req.blur_size.min(120),
                color_ratio: req.color_ratio.clamp(0.0, 1.0),
                seed: Some(seed),
                exclude_item_ids: Vec::new(),
                pin_item_ids: Vec::new(),
                auto_rotate_days,
                last_rotated_at: Some(Utc::now().to_rfc3339()),
                last_sampled_item_ids: sampled_item_ids.clone(),
            };
            if let Ok(raw) = serde_json::to_string(&saved_cfg) {
                let key = format!("{META_KEY_PREFIX}{library_id}");
                if let Err(err) = self.db.meta_set(&key, &raw).await {
                    warn!(%err, %library_id, "failed to persist library cover config");
                }
            }
            info!(
                %library_id,
                style_index,
                style_name,
                animated,
                mime_type,
                size_bytes,
                source_count,
                pool_count,
                auto_rotate_days,
                "applied dynamically generated library cover"
            );
        }

        Ok(CoverGenerateResultDto {
            mime_type,
            data_base64: encode_base64(&bytes),
            size_bytes,
            source_count,
            style_index,
            style_name: style_name.to_owned(),
            animated,
            applied: apply,
            seed,
            sampled_item_ids,
            pool_count,
        })
    }

    async fn invoke_renderer(
        &self,
        job_json: &serde_json::Value,
        output_path: &Path,
    ) -> Result<(String, Vec<u8>), ServiceError> {
        if !self.script_path.is_file() {
            return Err(ServiceError::backend(format!(
                "cover renderer script missing at {}",
                self.script_path.display()
            )));
        }

        let mut child = tokio::process::Command::new("python3")
            .arg(&self.script_path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| ServiceError::backend(format!("spawning python3 covergen: {err}")))?;

        let input = serde_json::to_vec(job_json)
            .map_err(|err| ServiceError::backend(format!("serializing covergen job: {err}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(&input)
                .await
                .map_err(|err| ServiceError::backend(format!("writing covergen stdin: {err}")))?;
        }

        let out = tokio::time::timeout(RENDER_TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| ServiceError::backend("cover generation timed out after 180s"))?
            .map_err(|err| ServiceError::backend(format!("waiting for covergen: {err}")))?;

        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let last_line = stdout
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        let parsed: RenderOutput = serde_json::from_str(last_line).map_err(|err| {
            ServiceError::backend(format!(
                "invalid covergen output (status={:?}): {err}; stderr={}",
                out.status.code(),
                stderr.trim()
            ))
        })?;

        if !out.status.success() || !parsed.ok {
            let reason = parsed.error.unwrap_or_else(|| stderr.trim().to_owned());
            return Err(ServiceError::backend(format!(
                "cover generation failed: {reason}"
            )));
        }

        let bytes = tokio::fs::read(output_path)
            .await
            .map_err(|err| ServiceError::backend(format!("reading rendered cover: {err}")))?;
        if bytes.is_empty() {
            return Err(ServiceError::backend("rendered cover file was empty"));
        }
        Ok((parsed.mime_type, bytes))
    }
}

#[async_trait]
impl CoverGenerator for FerrofinCoverGenerator {
    fn catalog(&self) -> CoverCatalogDto {
        builtin_catalog()
    }

    async fn get_config(&self, library_id: Uuid) -> Result<CoverGenerateRequestDto, ServiceError> {
        let name = self.library_name(library_id).await?;
        if let Some(mut cfg) = self.read_stored_config(library_id).await {
            if cfg.title_zh.as_deref().is_none_or(|s| s.trim().is_empty()) {
                cfg.title_zh = Some(name);
            }
            return Ok(cfg);
        }
        Ok(CoverGenerateRequestDto {
            title_zh: Some(name),
            ..CoverGenerateRequestDto::default()
        })
    }

    async fn save_config(
        &self,
        library_id: Uuid,
        req: CoverGenerateRequestDto,
    ) -> Result<CoverGenerateRequestDto, ServiceError> {
        let library_name = self.library_name(library_id).await?;
        let auto_rotate_days = validate_auto_rotate_days(req.auto_rotate_days)?;
        let (style_index, _, _, _) = style_meta(req.style_index);
        let existing = self.read_stored_config(library_id).await;
        let title_zh = req
            .title_zh
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&library_name)
            .to_owned();
        let title_en = req
            .title_en
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let saved = CoverGenerateRequestDto {
            style_index,
            animated: req.animated,
            animation_format: normalize_anim_format(&req.animation_format).to_owned(),
            animation_duration: req.animation_duration.clamp(4, 24),
            animation_fps: req.animation_fps.clamp(6, 24),
            title_zh: Some(title_zh),
            title_en,
            main_font: req.main_font,
            sub_font: req.sub_font,
            accent_color: req.accent_color.filter(|s| !s.trim().is_empty()),
            blur_size: req.blur_size.min(120),
            color_ratio: req.color_ratio.clamp(0.0, 1.0),
            seed: req.seed.or_else(|| existing.as_ref().and_then(|c| c.seed)),
            exclude_item_ids: Vec::new(),
            pin_item_ids: Vec::new(),
            auto_rotate_days,
            last_rotated_at: existing.as_ref().and_then(|c| c.last_rotated_at.clone()),
            last_sampled_item_ids: existing
                .map(|c| c.last_sampled_item_ids)
                .unwrap_or_default(),
        };
        let raw = serde_json::to_string(&saved)
            .map_err(|err| ServiceError::backend(format!("serializing cover config: {err}")))?;
        let key = format!("{META_KEY_PREFIX}{library_id}");
        self.db
            .meta_set(&key, &raw)
            .await
            .map_err(|err| ServiceError::backend(format!("persisting cover config: {err}")))?;
        Ok(saved)
    }

    async fn preview(
        &self,
        library_id: Uuid,
        req: CoverGenerateRequestDto,
    ) -> Result<CoverGenerateResultDto, ServiceError> {
        self.render(library_id, req, false).await
    }

    async fn generate_and_apply(
        &self,
        library_id: Uuid,
        req: CoverGenerateRequestDto,
    ) -> Result<CoverGenerateResultDto, ServiceError> {
        self.render(library_id, req, true).await
    }
}

fn normalize_anim_format(raw: &str) -> &'static str {
    if raw.eq_ignore_ascii_case("gif") {
        "gif"
    } else {
        "webp"
    }
}

fn validate_auto_rotate_days(days: u16) -> Result<u16, ServiceError> {
    if ALLOWED_AUTO_ROTATE_DAYS.contains(&days) {
        Ok(days)
    } else {
        Err(ServiceError::invalid_input(
            "自动轮换频率仅支持关闭（0）、1天、3天、7天或30天",
        ))
    }
}

fn is_rotation_due(cfg: &CoverGenerateRequestDto, now: DateTime<Utc>) -> bool {
    if cfg.auto_rotate_days == 0 {
        return false;
    }
    let Some(raw) = cfg.last_rotated_at.as_deref() else {
        return true;
    };
    let Ok(last) = DateTime::parse_from_rfc3339(raw) else {
        return true;
    };
    now.signed_duration_since(last.with_timezone(&Utc))
        >= chrono::Duration::days(i64::from(cfg.auto_rotate_days))
}

fn typed_media_kinds() -> Vec<BaseItemKind> {
    vec![
        BaseItemKind::Movie,
        BaseItemKind::Series,
        BaseItemKind::MusicAlbum,
        BaseItemKind::Video,
        BaseItemKind::BoxSet,
        BaseItemKind::Photo,
    ]
}

fn artwork_image_types() -> Vec<ImageType> {
    vec![ImageType::Primary, ImageType::Backdrop, ImageType::Thumb]
}

/// Computes the per-query random candidate batch size for `target_count` slots.
fn sample_batch_limit(target_count: usize) -> i32 {
    let desired = target_count
        .saturating_mul(8)
        .clamp(SAMPLE_BATCH_MIN, SAMPLE_BATCH_MAX);
    i32::try_from(desired).unwrap_or(64)
}

/// Builds the bounded `exclude_item_ids` list pushed down into SQLite:
/// always excludes `library_id` and `pin_ids`, plus up to
/// [`MAX_SQL_EXCLUDE_IDS`] of the most recently seen `exclude_ids`.
fn build_sql_exclude_ids(library_id: Uuid, pin_ids: &[Uuid], exclude_ids: &[Uuid]) -> Vec<Uuid> {
    let mut seen =
        HashSet::with_capacity(1 + pin_ids.len() + exclude_ids.len().min(MAX_SQL_EXCLUDE_IDS));
    let mut out =
        Vec::with_capacity(1 + pin_ids.len() + exclude_ids.len().min(MAX_SQL_EXCLUDE_IDS));

    if seen.insert(library_id) {
        out.push(library_id);
    }
    for &id in pin_ids {
        if seen.insert(id) {
            out.push(id);
        }
    }

    let mut added_excludes = 0usize;
    for &id in exclude_ids.iter().rev() {
        if added_excludes >= MAX_SQL_EXCLUDE_IDS {
            break;
        }
        if seen.insert(id) {
            out.push(id);
            added_excludes += 1;
        }
    }
    out
}

/// Orders candidates so pinned items come first, followed by shuffled unseen
/// items (not in `exclude_ids`), and finally shuffled previously-seen items as
/// fallback when the library has few items with artwork.
fn order_candidates(
    pool_ids: &[Uuid],
    pin_ids: &[Uuid],
    exclude_ids: &[Uuid],
    seed: u64,
) -> Vec<Uuid> {
    let excluded: HashSet<Uuid> = exclude_ids.iter().copied().collect();
    let mut emitted = HashSet::with_capacity(pool_ids.len() + pin_ids.len());
    let mut ordered = Vec::with_capacity(pool_ids.len() + pin_ids.len());

    for &id in pin_ids {
        if emitted.insert(id) {
            ordered.push(id);
        }
    }

    let mut unseen = Vec::new();
    let mut deferred = Vec::new();
    for &id in pool_ids {
        if !emitted.insert(id) {
            continue;
        }
        if excluded.contains(&id) {
            deferred.push(id);
        } else {
            unseen.push(id);
        }
    }

    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
    unseen.shuffle(&mut rng);
    deferred.shuffle(&mut rng);
    ordered.extend(unseen);
    ordered.extend(deferred);
    ordered
}

fn default_seed() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    u64::try_from(nanos & u128::from(u64::MAX)).unwrap_or(0)
}

fn pick_pair(images: &[ItemImageInfo], prefer_poster: bool) -> (Option<PathBuf>, Option<PathBuf>) {
    let first_of = |kind: ImageType| {
        images
            .iter()
            .find(|img| img.image_type == kind && img.is_local_file())
            .map(|img| PathBuf::from(&img.path))
    };
    let primary = first_of(ImageType::Primary);
    let landscape = first_of(ImageType::Backdrop).or_else(|| first_of(ImageType::Thumb));

    if prefer_poster {
        match (primary, landscape) {
            (Some(p), alt) => (Some(p), alt),
            (None, Some(l)) => (Some(l), None),
            (None, None) => (None, None),
        }
    } else {
        match (landscape, primary) {
            (Some(l), alt) => (Some(l), alt),
            (None, Some(p)) => (Some(p), None),
            (None, None) => (None, None),
        }
    }
}

async fn stage_image_file(src: &Path, dest_dir: &Path, stem: &str) -> bool {
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|e| matches!(e.as_str(), "jpg" | "jpeg" | "png" | "webp" | "bmp"))
        .unwrap_or_else(|| "jpg".to_owned());
    let Ok(meta) = tokio::fs::metadata(src).await else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 {
        return false;
    }
    let dst = dest_dir.join(format!("{stem}.{ext}"));
    #[cfg(unix)]
    if tokio::fs::symlink(src, &dst).await.is_ok() {
        return true;
    }
    tokio::fs::copy(src, &dst).await.is_ok()
}

/// Encodes `input` as standard RFC 4648 Base64 (zero extra crate).
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_contains_all_16_styles_and_fonts() {
        let cat = builtin_catalog();
        assert_eq!(cat.styles.len(), 16);
        assert_eq!(cat.styles[0].index, 1);
        assert_eq!(cat.styles[0].name, "序幕");
        assert_eq!(cat.styles[15].index, 16);
        assert_eq!(cat.styles[15].name, "窥视");
        assert!(cat.fonts.iter().any(|f| f.key == "auto"));
        assert!(cat.fonts.iter().any(|f| f.key == "glowbold"));
    }

    #[test]
    fn base64_encoder_matches_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn order_candidates_prefers_pinned_then_unseen_then_seen() {
        let ids: Vec<Uuid> = (1..=6).map(Uuid::from_u128).collect();
        let pinned = [ids[0]];
        let excluded = [ids[1], ids[2]];
        let ordered = order_candidates(&ids, &pinned, &excluded, 42);
        assert_eq!(ordered.len(), 6);
        assert_eq!(ordered[0], ids[0]);
        // Unseen items (3, 4, 5) must appear before excluded items (1, 2).
        let unseen_slice = &ordered[1..4];
        assert!(unseen_slice.contains(&ids[3]));
        assert!(unseen_slice.contains(&ids[4]));
        assert!(unseen_slice.contains(&ids[5]));
        let seen_slice = &ordered[4..6];
        assert!(seen_slice.contains(&ids[1]));
        assert!(seen_slice.contains(&ids[2]));
    }

    #[test]
    fn sample_batch_limit_scales_within_bounds() {
        assert_eq!(sample_batch_limit(3), 32);
        assert_eq!(sample_batch_limit(4), 32);
        assert_eq!(sample_batch_limit(6), 48);
        assert_eq!(sample_batch_limit(8), 64);
        assert_eq!(sample_batch_limit(100), 128);
    }

    #[test]
    fn build_sql_exclude_ids_keeps_recent_entries_and_bounds_bind_count() {
        let lib = Uuid::from_u128(999_999);
        let pinned = [Uuid::from_u128(10), Uuid::from_u128(20)];
        let history: Vec<Uuid> = (1..=600).map(Uuid::from_u128).collect();
        let excludes = build_sql_exclude_ids(lib, &pinned, &history);
        assert_eq!(excludes.len(), 1 + pinned.len() + MAX_SQL_EXCLUDE_IDS);
        assert!(excludes.contains(&lib));
        assert!(excludes.contains(&pinned[0]));
        assert!(excludes.contains(&pinned[1]));
        // Most recent entries are retained; oldest entries past 512 are dropped.
        assert!(excludes.contains(&Uuid::from_u128(600)));
        assert!(!excludes.contains(&Uuid::from_u128(1)));
    }

    #[test]
    fn auto_rotate_validation_and_due_check_match_schedule() {
        for valid in [0, 1, 3, 7, 30] {
            assert_eq!(validate_auto_rotate_days(valid).unwrap(), valid);
        }
        for invalid in [2, 5, 14, 60] {
            assert!(validate_auto_rotate_days(invalid).is_err());
        }

        let now = Utc::now();
        let mut cfg = CoverGenerateRequestDto::default();
        assert!(!is_rotation_due(&cfg, now));

        cfg.auto_rotate_days = 7;
        assert!(is_rotation_due(&cfg, now));

        cfg.last_rotated_at = Some((now - chrono::Duration::days(6)).to_rfc3339());
        assert!(!is_rotation_due(&cfg, now));

        cfg.last_rotated_at = Some((now - chrono::Duration::days(7)).to_rfc3339());
        assert!(is_rotation_due(&cfg, now));

        cfg.auto_rotate_days = 1;
        cfg.last_rotated_at = Some((now - chrono::Duration::hours(23)).to_rfc3339());
        assert!(!is_rotation_due(&cfg, now));
        cfg.last_rotated_at = Some((now - chrono::Duration::hours(24)).to_rfc3339());
        assert!(is_rotation_due(&cfg, now));

        cfg.auto_rotate_days = 30;
        cfg.last_rotated_at = Some((now - chrono::Duration::days(29)).to_rfc3339());
        assert!(!is_rotation_due(&cfg, now));
        cfg.last_rotated_at = Some((now - chrono::Duration::days(30)).to_rfc3339());
        assert!(is_rotation_due(&cfg, now));
    }
}
