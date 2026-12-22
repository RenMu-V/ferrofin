//! Host-only artwork acquisition and in-memory transformations.
use crate::{WasmMetadataProvider, bindings::metadata_v2::metadata_v2 as wire};
use ferrofin_model::entities::ImageType;
use ferrofin_traits::{
    error::ServiceError,
    providers::{
        DynamicArtworkCandidate, DynamicArtworkDownload, DynamicMetadataLookup,
        DynamicMetadataLookupContext,
    },
};
use fontdue::{Font, FontSettings};
use image::{ImageEncoder, ImageReader, Pixel, RgbaImage};
use std::{io::Cursor, sync::Arc};

// Limit simultaneous decode buffers independently of the per-guest wasm heap.
pub(super) static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub(super) struct Candidate {
    pub kind: ImageType,
    pub info: DynamicArtworkCandidate,
    pub plan: Option<wire::ImageProcessingPlan>,
}

struct SelectedDownload {
    plugin: Arc<crate::LoadedPlugin>,
    http: Arc<crate::capabilities::GuestHttp>,
    collaborators: Arc<std::sync::OnceLock<crate::capabilities::Collaborators>>,
    url: String,
    plan: Option<wire::ImageProcessingPlan>,
    cap: usize,
    timeout: std::time::Duration,
}

#[async_trait::async_trait]
impl DynamicArtworkDownload for SelectedDownload {
    async fn download(&self) -> Result<Vec<u8>, ServiceError> {
        let collaborators = self
            .collaborators
            .get()
            .ok_or_else(|| ServiceError::backend("plugin host is not ready"))?;
        if !collaborators
            .plugins
            .get_plugin(self.plugin.descriptor.id)
            .await?
            .is_some_and(|plugin| plugin.enabled)
        {
            return Err(ServiceError::backend("artwork plugin is disabled"));
        }
        let plugin = Arc::clone(&self.plugin);
        let http = Arc::clone(&self.http);
        let url = self.url.clone();
        let plan = self.plan.clone();
        let cap = self.cap;
        let timeout = self.timeout;
        let slot = SLOTS
            .acquire()
            .await
            .map_err(|_| ServiceError::backend("artwork processor is unavailable"))?;
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            crate::capabilities::download_image(
                &http,
                &plugin.descriptor.name,
                plugin.private_http_allowed,
                &plugin.egress,
                cap,
                timeout,
                &url,
            )
            .and_then(|bytes| process(bytes, plan.as_ref(), cap))
            .map_err(ServiceError::backend)
        })
        .await
        .map_err(|error| ServiceError::backend(format!("artwork download task failed: {error}")))?
    }
}

impl WasmMetadataProvider {
    // Chooser and Identify clients may show these URLs directly. Apply the
    // same origin checks as downloads before returning a preview to them.
    pub(super) fn allows_image_url(&self, value: &str) -> bool {
        let Ok(url) = reqwest::Url::parse(value) else {
            return false;
        };
        let Some(host) = url.host_str() else {
            return false;
        };
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return false;
        }
        if !self.plugin.private_http_allowed
            && (host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(ferrofin_providers::destination::is_private_address))
        {
            return false;
        }
        if self.plugin.is_metadata_v2() {
            self.plugin.egress.check_origin(&url, None).is_ok()
        } else {
            self.plugin.private_http_allowed || self.plugin.egress.allows(host)
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Translate and validate both dynamic artwork ABIs in one ordered pass"
    )]
    pub(super) async fn candidates(
        &self,
        item: &DynamicMetadataLookup,
        wanted: &[ImageType],
    ) -> Result<Vec<Candidate>, ServiceError> {
        let Some(config) = self.gate().await? else {
            return Ok(vec![]);
        };
        let mut result = vec![];
        if self.plugin.is_metadata_v2() {
            let context = crate::metadata_v2::context(&DynamicMetadataLookupContext {
                lookup: item.clone(),
                ..Default::default()
            });
            let names: Vec<_> = wanted.iter().map(|kind| format!("{kind:?}")).collect();
            let video_dimensions = item.video_dimensions;
            let candidates = self
                .plugin
                .runtime
                .metadata_v2(move |instance, store| {
                    instance.call_artwork_candidates_v2(
                        store,
                        context,
                        names,
                        config,
                        video_dimensions,
                    )
                })
                .await
                .map_err(ServiceError::backend)?;
            for c in candidates.into_iter().take(256) {
                use wire::ImageKind;
                let kind = match c.kind {
                    ImageKind::Primary => ImageType::Primary,
                    ImageKind::Art => ImageType::Art,
                    ImageKind::Backdrop => ImageType::Backdrop,
                    ImageKind::Banner => ImageType::Banner,
                    ImageKind::Logo => ImageType::Logo,
                    ImageKind::Thumb => ImageType::Thumb,
                    ImageKind::Disc => ImageType::Disc,
                    ImageKind::Box => ImageType::Box,
                    ImageKind::Profile => ImageType::Profile,
                };
                if (!wanted.is_empty() && !wanted.contains(&kind)) || !self.allows_image_url(&c.url)
                {
                    continue;
                }
                let download: Arc<dyn DynamicArtworkDownload> = Arc::new(SelectedDownload {
                    plugin: Arc::clone(&self.plugin),
                    http: Arc::clone(&self.http),
                    collaborators: Arc::clone(&self.collaborators),
                    url: c.url.clone(),
                    plan: c.processing.clone(),
                    cap: self.image_download_cap,
                    timeout: self.image_download_timeout,
                });
                let info = DynamicArtworkCandidate {
                    kind: format!("{kind:?}"),
                    url: c.url,
                    download: Some(download),
                    thumbnail_url: c.thumbnail_url.filter(|url| self.allows_image_url(url)),
                    width: c.width.and_then(|v| v.try_into().ok()),
                    height: c.height.and_then(|v| v.try_into().ok()),
                    language: c.language,
                    community_rating: c.community_rating.filter(|v| v.is_finite()),
                    vote_count: c.vote_count.and_then(|v| v.try_into().ok()),
                };
                result.push(Candidate {
                    kind,
                    info,
                    plan: c.processing,
                });
            }
        } else {
            let candidates = self
                .plugin
                .runtime
                .remote_images(crate::scan_wire_item(item), config)
                .await
                .map_err(ServiceError::backend)?;
            for c in candidates.into_iter().take(256) {
                let Ok(kind) =
                    serde_json::from_value::<ImageType>(serde_json::Value::String(c.kind.clone()))
                else {
                    continue;
                };
                if (!wanted.is_empty() && !wanted.contains(&kind)) || !self.allows_image_url(&c.url)
                {
                    continue;
                }
                let download: Arc<dyn DynamicArtworkDownload> = Arc::new(SelectedDownload {
                    plugin: Arc::clone(&self.plugin),
                    http: Arc::clone(&self.http),
                    collaborators: Arc::clone(&self.collaborators),
                    url: c.url.clone(),
                    plan: None,
                    cap: self.image_download_cap,
                    timeout: self.image_download_timeout,
                });
                let info = DynamicArtworkCandidate {
                    kind: c.kind,
                    url: c.url,
                    download: Some(download),
                    language: c.language,
                    width: c.width.and_then(|v| v.try_into().ok()),
                    height: c.height.and_then(|v| v.try_into().ok()),
                    ..Default::default()
                };
                result.push(Candidate {
                    kind,
                    info,
                    plan: None,
                });
            }
        }
        Ok(result)
    }
}

// Crop before scaling. Resizing an extreme aspect ratio to cover the output
// first can create a temporary buffer thousands of times larger than either.
fn crop(image: &RgbaImage, w: u32, h: u32, smart: bool) -> RgbaImage {
    let (iw, ih) = image.dimensions();
    let cw = iw.min((ih * w / h).max(1));
    let ch = ih.min((iw * h / w).max(1));
    let offsets = |n| ((iw - cw) * n / 4u32, (ih - ch) * n / 4u32);
    let best = if smart {
        // Compare five windows by contrast on a fixed sampling grid.
        [0, 4, 1, 3, 2]
            .into_iter()
            .max_by_key(|&n| {
                let (left, top) = offsets(n);
                let mut score = 0u32;
                for y in (top..top + ch).step_by((ch / 32).max(1) as usize) {
                    for x in (left..left + cw).step_by((cw / 32).max(1) as usize) {
                        let luma = image.get_pixel(x, y).to_luma()[0];
                        let neighbor = image
                            .get_pixel((x + 1).min(iw - 1), (y + 1).min(ih - 1))
                            .to_luma()[0];
                        score += u32::from(luma.abs_diff(neighbor));
                    }
                }
                score
            })
            .unwrap_or(2)
    } else {
        2
    };
    let (x, y) = offsets(best);
    image::imageops::crop_imm(image, x, y, cw, ch).to_image()
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "Positive dimensions are multiplied by the reference crop ratio and bounded by width"
)]
fn crop_right(image: &RgbaImage) -> RgbaImage {
    let (iw, ih) = image.dimensions();
    if f64::from(ih) >= f64::from(iw) * 1.4 {
        return image.clone();
    }
    let cw = iw.min((f64::from(ih) * 0.675) as u32).max(1);
    let ratio = f64::from(iw) / f64::from(ih);
    let x = if (1.35..1.62).contains(&ratio) {
        iw - cw
    } else {
        (iw - cw) / 2
    };
    image::imageops::crop_imm(image, x, 0, cw, ih).to_image()
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    reason = "Validated image and glyph bounds make raster coordinate and alpha casts safe"
)]
fn watermark(image: &mut RgbaImage, mark: &wire::Watermark) -> Result<(), String> {
    use wire::WatermarkPosition as Position;
    if !(0.0..=1.0).contains(&mark.opacity) || mark.margin_pixels > 1024 {
        return Err("invalid watermark".into());
    }
    let (w, h) = image.dimensions();
    if let Some(rgba) = &mark.rgba_overlay {
        let size = (rgba.width as usize)
            .checked_mul(rgba.height as usize)
            .and_then(|n| n.checked_mul(4))
            .filter(|&n| (1..=4 * 1024 * 1024).contains(&n))
            .ok_or("invalid RGBA overlay dimensions")?;
        if rgba.width > 1024
            || rgba.height > 1024
            || rgba.pixels.len() != size
            || !mark.text.is_empty()
        {
            return Err("invalid RGBA overlay".into());
        }
        let overlay = RgbaImage::from_raw(rgba.width, rgba.height, rgba.pixels.clone())
            .ok_or("invalid RGBA overlay pixels")?;
        let short_edge = w.min(h);
        let margin = mark.margin_pixels.min(short_edge / 4);
        let max_width = (w * 35 * 7 / 800)
            .min(w - 2 * margin)
            .min(rgba.width * short_edge * 7 / 1728)
            .max(1);
        let max_height = (h * 25 * 7 / 800)
            .min(h - 2 * margin)
            .min(rgba.height * short_edge * 7 / 1728)
            .max(1);
        let overlay = image::DynamicImage::ImageRgba8(overlay)
            .resize(max_width, max_height, image::imageops::FilterType::Triangle)
            .into_rgba8();
        let (overlay_width, overlay_height) = overlay.dimensions();
        let (left, top) = match mark.position {
            Position::TopLeft => (margin, margin),
            Position::TopRight => (w - overlay_width - margin, margin),
            Position::BottomLeft => (margin, h - overlay_height - margin),
            Position::BottomRight => (w - overlay_width - margin, h - overlay_height - margin),
            Position::Center => ((w - overlay_width) / 2, (h - overlay_height) / 2),
        };
        for (x, y, pixel) in overlay.enumerate_pixels() {
            let mut foreground = *pixel;
            foreground.0[3] = (f32::from(foreground.0[3]) * mark.opacity).round() as u8;
            image.get_pixel_mut(left + x, top + y).blend(&foreground);
        }
        return Ok(());
    }
    if mark.text.trim().is_empty()
        || mark.text.len() > 64
        || mark.text.chars().count() > 32
        || mark.text.chars().any(char::is_control)
    {
        return Err("invalid watermark".into());
    }
    let font = Font::from_bytes(
        include_bytes!("../assets/watermark/ZCOOLKuaiLe-Regular.ttf") as &[u8],
        FontSettings::default(),
    )
    .map_err(|_| "embedded watermark font is invalid")?;
    // Scale from image size, with an absolute cap for unusually large art.
    let px = (w.min(h) as f32 / 12.0).clamp(12.0, 72.0);
    let mut pen_x = 0.0_f32;
    let mut glyphs = Vec::with_capacity(mark.text.chars().count());
    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_y = i32::MAX;
    let mut max_y = i32::MIN;
    for ch in mark.text.chars() {
        if font.lookup_glyph_index(ch) == 0 {
            return Err("unsupported watermark glyph".into());
        }
        let (metrics, bitmap) = font.rasterize(ch, px);
        let x = pen_x.round() as i32;
        let left = x + metrics.xmin;
        let top =
            -metrics.ymin - i32::try_from(metrics.height).map_err(|_| "watermark too large")?;
        let right = left + i32::try_from(metrics.width).map_err(|_| "watermark too large")?;
        let bottom = top + i32::try_from(metrics.height).map_err(|_| "watermark too large")?;
        if metrics.width > 0 && metrics.height > 0 {
            min_x = min_x.min(left);
            max_x = max_x.max(right);
            min_y = min_y.min(top);
            max_y = max_y.max(bottom);
        }
        if !metrics.advance_width.is_finite() {
            return Err("invalid watermark metrics".into());
        }
        glyphs.push((x, metrics, bitmap));
        pen_x += metrics.advance_width;
    }
    if min_x == i32::MAX || max_x <= min_x || max_y <= min_y {
        return Err("watermark has no drawable glyphs".into());
    }
    let width = u32::try_from(max_x - min_x).map_err(|_| "watermark too large")?;
    let height = u32::try_from(max_y - min_y).map_err(|_| "watermark too large")?;
    let margin = mark.margin_pixels;
    if width.saturating_add(margin.saturating_mul(2)) > w
        || height.saturating_add(margin.saturating_mul(2)) > h
    {
        return Err("watermark does not fit".into());
    }
    let (left, top) = match mark.position {
        Position::TopLeft => (margin, margin),
        Position::TopRight => (w - width - margin, margin),
        Position::BottomLeft => (margin, h - height - margin),
        Position::BottomRight => (w - width - margin, h - height - margin),
        Position::Center => ((w - width) / 2, (h - height) / 2),
    };
    let left = i32::try_from(left).map_err(|_| "watermark position overflow")?;
    let top = i32::try_from(top).map_err(|_| "watermark position overflow")?;
    for (x, metrics, bitmap) in glyphs {
        let glyph_left = left + x + metrics.xmin - min_x;
        let glyph_top = top
            - metrics.ymin
            - i32::try_from(metrics.height).map_err(|_| "watermark too large")?
            - min_y;
        for gy in 0..metrics.height {
            for gx in 0..metrics.width {
                let coverage = bitmap[gy * metrics.width + gx];
                let alpha = (f32::from(coverage) * mark.opacity).round() as u8;
                if alpha == 0 {
                    continue;
                }
                let px = u32::try_from(
                    glyph_left + i32::try_from(gx).map_err(|_| "watermark too large")?,
                )
                .map_err(|_| "watermark position overflow")?;
                let py = u32::try_from(
                    glyph_top + i32::try_from(gy).map_err(|_| "watermark too large")?,
                )
                .map_err(|_| "watermark position overflow")?;
                image
                    .get_pixel_mut(px, py)
                    .blend(&image::Rgba([255, 255, 255, alpha]));
            }
        }
    }
    Ok(())
}

/// Known DMM `NOW PRINTING` placeholder responses served by `pics.dmm.co.jp`
/// with HTTP 200 instead of 404: `(byte_len, crc32, (width, height))`.
const DMM_PLACEHOLDERS: &[(usize, u32, (u32, u32))] = &[
    (19_378, 0x5a0f_4868, (590, 800)),
    (3_424, 0x4ab1_073f, (147, 200)),
    (2_732, 0x85c7_29cf, (90, 122)),
];

pub(super) struct ProcessedArtwork {
    pub bytes: Vec<u8>,
    pub source_width: u32,
    pub source_height: u32,
}

impl ProcessedArtwork {
    pub(super) fn source_pixels(&self) -> u64 {
        u64::from(self.source_width) * u64::from(self.source_height)
    }

    pub(super) fn is_high_resolution(&self) -> bool {
        let long = self.source_width.max(self.source_height);
        let short = self.source_width.min(self.source_height);
        long >= 1000 && short >= 500
    }

    pub(super) fn is_low_resolution(&self) -> bool {
        self.source_width < 300 || self.source_height < 200
    }

    pub(super) fn quality_rank(&self) -> (bool, u64) {
        (!self.is_low_resolution(), self.source_pixels())
    }
}

fn is_known_placeholder(raw: &[u8], dims: (u32, u32)) -> bool {
    DMM_PLACEHOLDERS.iter().any(|&(len, crc, expected_dims)| {
        raw.len() == len && dims == expected_dims && crc32fast::hash(raw) == crc
    })
}

pub(super) fn process(
    bytes: Vec<u8>,
    plan: Option<&wire::ImageProcessingPlan>,
    cap: usize,
) -> Result<Vec<u8>, String> {
    process_with_quality(bytes, plan, cap).map(|artwork| artwork.bytes)
}

pub(super) fn process_with_quality(
    bytes: Vec<u8>,
    plan: Option<&wire::ImageProcessingPlan>,
    cap: usize,
) -> Result<ProcessedArtwork, String> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    let mut reader = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    reader.limits(limits);
    let decoded = reader.decode().map_err(|e| e.to_string())?;
    let source_width = decoded.width();
    let source_height = decoded.height();
    if is_known_placeholder(&bytes, (source_width, source_height)) {
        return Err("known placeholder artwork".into());
    }
    let Some(plan) = plan else {
        return Ok(ProcessedArtwork {
            bytes,
            source_width,
            source_height,
        });
    };
    if [plan.max_width, plan.max_height]
        .into_iter()
        .flatten()
        .any(|v| !(1..=4096).contains(&v))
    {
        return Err("invalid artwork dimensions".into());
    }
    let (w, h) = (
        plan.max_width.unwrap_or(4096),
        plan.max_height.unwrap_or(4096),
    );
    let mut pixels = decoded.into_rgba8();
    if plan.max_width.is_some()
        && plan.max_height.is_some()
        && !matches!(plan.fit, wire::ImageFit::Contain)
    {
        pixels = if matches!(plan.fit, wire::ImageFit::RightCrop) {
            crop_right(&pixels)
        } else {
            crop(&pixels, w, h, matches!(plan.fit, wire::ImageFit::SmartCrop))
        };
    }
    if pixels.width() > w || pixels.height() > h {
        pixels = image::DynamicImage::ImageRgba8(pixels)
            .thumbnail(w, h)
            .into_rgba8();
    }
    if let Some(mark) = &plan.watermark {
        watermark(&mut pixels, mark)?;
    }
    let mut output = vec![0; cap.min(pixels.len() * 2 + 4096)];
    let mut writer = Cursor::new(output.as_mut_slice());
    image::codecs::png::PngEncoder::new(&mut writer)
        .write_image(
            &pixels,
            pixels.width(),
            pixels.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
    let written = usize::try_from(writer.position()).map_err(|_| "image too large")?;
    output.truncate(written);
    Ok(ProcessedArtwork {
        bytes: output,
        source_width,
        source_height,
    })
}

#[cfg(test)]
mod tests {
    use super::{process, wire};
    #[test]
    fn right_crop_matches_classic_dvd_front_cover_selection() {
        let mut image = image::RgbaImage::from_pixel(1500, 1000, image::Rgba([255, 0, 0, 255]));
        for y in 0..1000 {
            for x in 1000..1500 {
                image.put_pixel(x, y, image::Rgba([0, 0, 255, 255]));
            }
        }
        let cropped = super::crop_right(&image);
        assert!(cropped.width() < image.width());
        assert!(
            cropped.pixels().filter(|pixel| pixel[2] > pixel[0]).count()
                > cropped.pixels().count() / 2
        );
        let portrait = image::RgbaImage::from_pixel(600, 900, image::Rgba([1, 2, 3, 255]));
        assert_eq!(
            super::crop_right(&portrait).dimensions(),
            portrait.dimensions()
        );
    }
    #[test]
    fn chinese_watermark_renders_with_alpha_and_rejects_missing_glyphs() {
        let mut image = image::RgbaImage::from_pixel(400, 200, image::Rgba([0, 0, 0, 255]));
        let plan = wire::ImageProcessingPlan {
            max_width: None,
            max_height: None,
            fit: wire::ImageFit::Contain,
            watermark: Some(wire::Watermark {
                text: "中文字幕 无码 破解".into(),
                rgba_overlay: None,
                opacity: 0.5,
                margin_pixels: 8,
                position: wire::WatermarkPosition::BottomRight,
            }),
        };
        let output = process(encode_test_image(), Some(&plan), 1_000_000).unwrap();
        let rendered = image::load_from_memory(&output).unwrap().into_rgba8();
        assert!(rendered.pixels().any(|pixel| {
            pixel[0] > 80 && pixel[0] < 190 && pixel[1] == pixel[0] && pixel[3] == 255
        }));
        assert_eq!(image.dimensions(), (400, 200));

        let mark = wire::Watermark {
            text: "unsupported 🧪".into(),
            rgba_overlay: None,
            opacity: 1.0,
            margin_pixels: 0,
            position: wire::WatermarkPosition::Center,
        };
        assert!(super::watermark(&mut image, &mark).is_err());
        assert!(
            image
                .pixels()
                .all(|pixel| *pixel == image::Rgba([0, 0, 0, 255]))
        );
    }

    fn encode_test_image() -> Vec<u8> {
        let mut buffer = std::io::Cursor::new(vec![]);
        image::RgbaImage::from_pixel(400, 200, image::Rgba([0, 0, 0, 255]))
            .write_to(&mut buffer, image::ImageFormat::Png)
            .unwrap();
        buffer.into_inner()
    }

    #[test]
    fn rgba_badge_scales_to_fit_small_artwork() {
        let mut image = image::RgbaImage::from_pixel(40, 60, image::Rgba([0, 0, 0, 255]));
        let overlay = image::RgbaImage::from_pixel(160, 80, image::Rgba([200, 0, 0, 255]));
        let mark = wire::Watermark {
            text: String::new(),
            rgba_overlay: Some(wire::RgbaOverlay {
                width: overlay.width(),
                height: overlay.height(),
                pixels: overlay.into_raw(),
            }),
            position: wire::WatermarkPosition::BottomRight,
            opacity: 0.5,
            margin_pixels: 12,
        };
        super::watermark(&mut image, &mark).unwrap();
        let [red, green, blue, alpha] = image.get_pixel(20, 45).0;
        assert_eq!([red, green, blue], [100, 0, 0]);
        assert!(alpha >= 254);
        assert_eq!(image.get_pixel(20, 50).0, [0, 0, 0, 255]);
        assert_eq!(image.get_pixel(30, 45).0, [0, 0, 0, 255]);
        assert_eq!(image.get_pixel(0, 0).0, [0, 0, 0, 255]);
    }

    #[test]
    fn rgba_badge_covers_only_a_corner_at_mobile_and_web_card_sizes() {
        use image::imageops::{FilterType, resize};

        for (art_width, art_height) in [(135, 200), (540, 800)] {
            for (overlay_width, overlay_height) in [(68, 30), (240, 42), (90, 230)] {
                let overlay = image::RgbaImage::from_pixel(
                    overlay_width,
                    overlay_height,
                    image::Rgba([200, 0, 0, 255]),
                );
                let mark = wire::Watermark {
                    text: String::new(),
                    rgba_overlay: Some(wire::RgbaOverlay {
                        width: overlay_width,
                        height: overlay_height,
                        pixels: overlay.into_raw(),
                    }),
                    position: wire::WatermarkPosition::TopLeft,
                    opacity: 0.85,
                    margin_pixels: 12,
                };
                let mut artwork = image::RgbaImage::from_pixel(
                    art_width,
                    art_height,
                    image::Rgba([0, 0, 0, 255]),
                );
                super::watermark(&mut artwork, &mark).unwrap();
                for (card_width, card_height) in [(140, 210), (180, 270), (300, 450)] {
                    let card = resize(&artwork, card_width, card_height, FilterType::Triangle);
                    let mut left = card_width;
                    let mut right = 0;
                    let mut top = card_height;
                    let mut bottom = 0;
                    for (column, row, pixel) in card.enumerate_pixels() {
                        if pixel.0[0] >= 128 {
                            left = left.min(column);
                            right = right.max(column + 1);
                            top = top.min(row);
                            bottom = bottom.max(row + 1);
                        }
                    }
                    assert!(right > left && bottom > top);
                    let badge_width = right - left;
                    let badge_height = bottom - top;
                    assert!(badge_width <= card_width * 35 * 7 / 800 + 1);
                    assert!(badge_height <= card_height * 25 * 7 / 800 + 1);
                    if overlay_width == 68 {
                        assert!(badge_width >= card_width * 26 / 100 - 1);
                        assert!(badge_width <= card_width * 29 / 100 + 1);
                    }
                    assert!(right < card_width * 48 / 100);
                    assert!(bottom < card_height * 34 / 100);
                }
            }
        }
    }

    #[test]
    fn image_limits_reject_bad_dimensions_and_invalid_watermarks() {
        let mut buffer = std::io::Cursor::new(vec![]);
        image::RgbImage::new(40, 40)
            .write_to(&mut buffer, image::ImageFormat::Png)
            .unwrap();
        let bytes = buffer.into_inner();
        assert!(process(b"not an image".to_vec(), None, 1024).is_err());
        let mut plan = wire::ImageProcessingPlan {
            max_width: Some(u32::MAX),
            max_height: Some(32),
            fit: wire::ImageFit::Cover,
            watermark: None,
        };
        for width in [u32::MAX, 0, 4097] {
            plan.max_width = Some(width);
            assert!(process(bytes.clone(), Some(&plan), 1024).is_err());
        }
        plan.max_width = Some(32);
        assert!(process(bytes.clone(), Some(&plan), 24).is_err());
        for (text, opacity, margin_pixels) in [
            ("A", f32::NAN, 1),
            ("A", 1.1, 1),
            ("A", 1.0, u32::MAX),
            ("too long for frame", 1.0, 1),
        ] {
            plan.watermark = Some(wire::Watermark {
                text: text.into(),
                rgba_overlay: None,
                opacity,
                margin_pixels,
                position: wire::WatermarkPosition::BottomRight,
            });
            assert!(process(bytes.clone(), Some(&plan), 1024).is_err());
        }
    }

    #[test]
    fn quality_ranking_prefers_high_resolution_and_penalizes_thumbnails() {
        let make = |source_width, source_height| super::ProcessedArtwork {
            bytes: Vec::new(),
            source_width,
            source_height,
        };
        let thumb = make(147, 200);
        let madou_small = make(240, 180);
        let squashed = make(800, 438);
        let standard = make(800, 538);
        let hd = make(2184, 1468);
        assert!(thumb.is_low_resolution());
        assert!(madou_small.is_low_resolution());
        assert!(!standard.is_low_resolution());
        assert!(!standard.is_high_resolution());
        assert!(hd.is_high_resolution());
        assert!(make(1100, 619).is_high_resolution());
        assert!(standard.quality_rank() > squashed.quality_rank());
        assert!(squashed.quality_rank() > thumb.quality_rank());
        assert!(hd.quality_rank() > standard.quality_rank());
        assert_eq!(make(32, 32).quality_rank(), make(32, 32).quality_rank());
    }
}
