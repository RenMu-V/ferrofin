//! Wire DTOs for Ferrofin's built-in dynamic library cover generator
//! (`/Ferrofin/LibraryCover/*`, ported from `wio-ki/MoviePilot-Plugins`).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Metadata for one of the 16 built-in cover styles (`1`..=`16`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct CoverStyleDto {
    /// Style number (`1`..=`16`).
    pub index: u8,
    /// Display name (e.g. `序幕`, `巨幕`, `404`, ...).
    pub name: String,
    /// Static layout description.
    pub description: String,
    /// Animated motion description.
    pub motion: String,
    /// Number of source images required for one screen.
    pub slots: u8,
    /// Whether the style showcases full portrait posters (`true`) or landscape backdrops (`false`).
    pub poster: bool,
}

/// One selectable font preset for cover titles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct CoverFontDto {
    /// Font key (`auto`, `glowbold`, `serifblack`, `smiley`, ...).
    pub key: String,
    /// Human-readable font label.
    pub label: String,
    /// Whether this font supports CJK characters.
    pub cjk: bool,
}

/// Catalog returned by `GET /Ferrofin/LibraryCover/Styles`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct CoverCatalogDto {
    /// All 16 built-in styles in catalog order.
    pub styles: Vec<CoverStyleDto>,
    /// Available title font presets.
    pub fonts: Vec<CoverFontDto>,
}

/// Supported automatic cover rotation intervals in days (`0` disables auto-rotation).
pub const ALLOWED_AUTO_ROTATE_DAYS: &[u16] = &[0, 1, 3, 7, 30];

/// Request / persisted per-library cover generation configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase", default)]
pub struct CoverGenerateRequestDto {
    /// Style index (`1`..=`16`, default `1`).
    pub style_index: u8,
    /// Whether to generate an animated cover (`true`) or 1080p static JPEG (`false`).
    pub animated: bool,
    /// Animated output container: `"webp"` or `"gif"`.
    pub animation_format: String,
    /// Animation loop duration in seconds (`4`..=`24`, default `10`).
    pub animation_duration: u8,
    /// Animation frame rate (`6`..=`24`, default `12`).
    pub animation_fps: u8,
    /// Primary title (defaults to the library's name when empty).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_zh: Option<String>,
    /// Optional secondary/English subtitle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_en: Option<String>,
    /// Main title font key (`"auto"` follows the style).
    pub main_font: String,
    /// Subtitle font key (`"auto"` follows the style).
    pub sub_font: String,
    /// Optional accent color override (`#RRGGBB`); empty uses style/image color.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<String>,
    /// Background blur radius (`0`..=`120`, default `50`).
    pub blur_size: u16,
    /// Background color tint ratio (`0.0`..=`1.0`, default `0.8`).
    pub color_ratio: f32,
    /// Optional shuffle seed so users can pick a fresh batch of artwork.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    /// Recently previewed item IDs to avoid repeating when shuffling.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_item_ids: Vec<String>,
    /// Optional pinned item IDs (e.g. from the approved preview) to reuse first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pin_item_ids: Vec<String>,
    /// Automatic rotation interval in days (`0` = disabled, or `1` / `3` / `7` / `30`).
    #[serde(default)]
    pub auto_rotate_days: u16,
    /// RFC 3339 UTC timestamp of the last applied cover generation or rotation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_rotated_at: Option<String>,
    /// Item IDs used in the last applied cover, excluded on the next automatic rotation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub last_sampled_item_ids: Vec<String>,
}

impl Default for CoverGenerateRequestDto {
    fn default() -> Self {
        Self {
            style_index: 1,
            animated: true,
            animation_format: "webp".to_owned(),
            animation_duration: 10,
            animation_fps: 12,
            title_zh: None,
            title_en: None,
            main_font: "auto".to_owned(),
            sub_font: "auto".to_owned(),
            accent_color: None,
            blur_size: 50,
            color_ratio: 0.8,
            seed: None,
            exclude_item_ids: Vec::new(),
            pin_item_ids: Vec::new(),
            auto_rotate_days: 0,
            last_rotated_at: None,
            last_sampled_item_ids: Vec::new(),
        }
    }
}

/// Result returned by `POST /Ferrofin/LibraryCover/{libraryId}/Preview` and
/// `POST /Ferrofin/LibraryCover/{libraryId}/Generate`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct CoverGenerateResultDto {
    /// Output image MIME type (`image/jpeg`, `image/webp`, or `image/gif`).
    pub mime_type: String,
    /// Encoded image bytes as standard Base64 for immediate UI preview.
    pub data_base64: String,
    /// Raw size of the generated cover in bytes.
    pub size_bytes: usize,
    /// Number of library items whose artwork was sampled.
    pub source_count: usize,
    /// Style index rendered (`1`..=`16`).
    pub style_index: u8,
    /// Style name rendered.
    pub style_name: String,
    /// Whether the returned bytes are an animated cover.
    pub animated: bool,
    /// Whether the cover was saved as the library's `Primary` image.
    pub applied: bool,
    /// Effective shuffle seed used for this render.
    pub seed: u64,
    /// Exact item IDs whose artwork was staged for this render.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sampled_item_ids: Vec<String>,
    /// Number of candidate items with artwork found in this library sample pool.
    #[serde(default)]
    pub pool_count: usize,
}
