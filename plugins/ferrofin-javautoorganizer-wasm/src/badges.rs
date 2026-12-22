use base64::{engine::general_purpose::STANDARD, Engine as _};
use regex::Regex;
use serde::Deserialize;
use std::{collections::BTreeMap, sync::OnceLock};
use tiny_skia::{
    Color, FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, PremultipliedColorU8, Rect, Transform,
};

use crate::WatermarkPosition;

pub const LAYOUT: &str = include_str!("../assets/badge-layout.json");
pub const FONTS: &str = include_str!("../assets/badge-fonts.json");

#[derive(Clone, Copy, Debug, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    #[default]
    PillRow,
    Glass,
    Ribbon,
    Capsule,
    Gold,
    CuteGlass,
}

impl Style {
    fn id(self) -> &'static str {
        match self {
            Self::PillRow => "pill_row",
            Self::Glass => "glass",
            Self::Ribbon => "ribbon",
            Self::Capsule => "capsule",
            Self::Gold => "gold",
            Self::CuteGlass => "cute_glass",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Subtitle,
    Leak,
    Cracked,
    Uncensored,
    #[serde(rename = "4k")]
    UltraHd,
    #[serde(rename = "8k")]
    EightK,
}

impl Kind {
    pub const ALL: [Self; 6] = [
        Self::Subtitle,
        Self::Leak,
        Self::Cracked,
        Self::Uncensored,
        Self::UltraHd,
        Self::EightK,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::Subtitle => "subtitle",
            Self::Leak => "leak",
            Self::Cracked => "cracked",
            Self::Uncensored => "uncensored",
            Self::UltraHd => "4k",
            Self::EightK => "8k",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Badge {
    pub kind: Kind,
    pub label: &'static str,
}

pub fn detect(
    filename: &str,
    number: &str,
    video_dimensions: Option<(u32, u32)>,
    show_model: bool,
    allowed: &[Kind],
) -> Vec<Badge> {
    static MODELS: OnceLock<Vec<(&str, Regex)>> = OnceLock::new();
    static TAGS: OnceLock<Regex> = OnceLock::new();
    static UNCENSORED_NUMBER: OnceLock<Regex> = OnceLock::new();
    let stem = filename.rsplit_once('.').map_or(filename, |(stem, ext)| {
        if [
            "strm", "mp4", "mkv", "avi", "mov", "wmv", "m4v", "ts", "webm", "flv", "m2ts", "iso",
        ]
        .iter()
        .any(|suffix| ext.eq_ignore_ascii_case(suffix))
        {
            stem
        } else {
            filename
        }
    });
    let text = stem.to_uppercase();
    let tags = TAGS
        .get_or_init(|| Regex::new(r"[A-Z0-9]+").expect("valid tag regex"))
        .find_iter(&text)
        .map(|token| token.as_str())
        .collect::<Vec<_>>();
    let model = MODELS
        .get_or_init(|| {
            [
                ("LTX", "LTX"),
                ("TECO", "TECO(?:GAN)?"),
                ("TGP", "TGP|TG[-_]?PLUS"),
                ("LADEN", "LADEN?"),
                ("DCP", "DEEPCREAM|DCP"),
                ("JP", "JAVPLAYER"),
                (
                    "AI",
                    "AI(?:[-_ ]?)(?:破解|去[码马碼馬]|解[码碼]|[无無][码碼])",
                ),
            ]
            .into_iter()
            .map(|(label, pattern)| {
                let regex = Regex::new(&format!(r"(?:^|[^A-Z0-9])(?:{pattern})(?:[^A-Z0-9]|$)"))
                    .expect("valid model regex");
                (label, regex)
            })
            .collect()
        })
        .iter()
        .find(|(_, pattern)| pattern.is_match(&text))
        .map(|(label, _)| *label);
    let has_word = |words: &[&str]| words.iter().any(|tag| tags.contains(tag));
    let has_text = |words: &[&str]| words.iter().any(|word| text.contains(word));
    let has_subtitle = has_word(&[
        "UC", "C", "CHINESE", "CHS", "CHT", "SUB", "SUBS", "ZHO", "CHI",
    ]) || has_text(&["中字", "中文", "中文字幕", "漢化", "汉化"]);
    let leaked = has_word(&["LEAK", "LEAKED"]) || text.contains("流出");
    let cracked = model.is_some() || has_word(&["UC", "U", "CRACKED"]) || text.contains("破解");
    let uncensored = UNCENSORED_NUMBER
        .get_or_init(|| {
            Regex::new(r"(?i)^(?:FC2-|HEYZO-|[0-9]{6}[-_][0-9]{2,3}$)").expect("valid number regex")
        })
        .is_match(number)
        || has_word(&[
            "UNCENSORED",
            "1PONDO",
            "CARIB",
            "CARIBBEANCOM",
            "10MUSUME",
            "PACO",
            "PACOPACOMAMA",
            "TOKYOHOT",
            "KIN8",
            "MESUBUTA",
        ])
        || has_text(&["无码", "無碼", "TOKYO-HOT"]);
    let mut badges = Vec::new();
    let mut add = |kind, label| {
        if allowed.contains(&kind) {
            badges.push(Badge { kind, label });
        }
    };
    if has_subtitle {
        add(Kind::Subtitle, "中字");
    }
    if leaked {
        add(Kind::Leak, "流出");
    } else if cracked {
        add(
            Kind::Cracked,
            model.filter(|_| show_model).unwrap_or("破解"),
        );
    } else if uncensored {
        add(Kind::Uncensored, "无码");
    }
    if let Some((width, height)) =
        video_dimensions.filter(|&(width, height)| width > 0 && height > 0)
    {
        let long_edge = width.max(height);
        let short_edge = width.min(height);
        let dci_2k = matches!((long_edge, short_edge), (1998, 1080) | (2048, 858 | 1080));
        if long_edge >= 7680 && short_edge > 1080 {
            add(Kind::EightK, "8K");
        } else if short_edge >= 1440 || (long_edge >= 2048 && short_edge > 1080) || dci_2k {
            add(Kind::UltraHd, "4K");
        }
    }
    badges
}

#[derive(Deserialize)]
struct FontData<'a> {
    glyphs: String,
    cell: usize,
    #[serde(borrow)]
    presets: BTreeMap<String, &'a str>,
}

struct Atlas<'a> {
    glyphs: &'a str,
    cell: usize,
    pixels: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Glyph<'a> {
    width: usize,
    height: usize,
    alpha: &'a [u8],
}

impl<'a> Atlas<'a> {
    fn new(preset: &str, custom: &str) -> Option<Self> {
        static FONTS_PARSED: OnceLock<FontData> = OnceLock::new();
        let fonts =
            FONTS_PARSED.get_or_init(|| serde_json::from_str(FONTS).expect("valid font atlas"));
        let stride = fonts.cell * fonts.cell + 2;
        let expected = stride * fonts.glyphs.chars().count();
        let load = |encoded: &str| {
            if encoded.len() != expected.div_ceil(3) * 4 {
                return None;
            }
            let pixels = STANDARD.decode(encoded).ok()?;
            if pixels.len() != expected
                || pixels.chunks_exact(stride).any(|glyph| {
                    !(1..=fonts.cell).contains(&usize::from(glyph[0]))
                        || !(1..=fonts.cell).contains(&usize::from(glyph[1]))
                        || !glyph[2..].iter().any(|alpha| *alpha != 0)
                })
            {
                return None;
            }
            Some(pixels)
        };
        let pixels = if preset == "custom" {
            load(custom)
        } else {
            fonts.presets.get(preset).and_then(|encoded| load(encoded))
        }
        .or_else(|| load(fonts.presets["rounded"]))?;
        Some(Self {
            glyphs: &fonts.glyphs,
            cell: fonts.cell,
            pixels,
        })
    }

    fn glyph(&self, character: char) -> Option<Glyph<'_>> {
        let index = self.glyphs.chars().position(|symbol| symbol == character)?;
        let stride = self.cell * self.cell + 2;
        let tile = &self.pixels[index * stride..(index + 1) * stride];
        Some(Glyph {
            width: tile[0].into(),
            height: tile[1].into(),
            alpha: &tile[2..],
        })
    }
}

type Rgba = [u8; 4];

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Geometry {
    size: f32,
    pad_x: f32,
    pad_y: f32,
    gap: f32,
    radius: f32,
    border: f32,
    shadow: u8,
}

#[derive(Deserialize)]
struct Layout {
    styles: BTreeMap<String, Geometry>,
    colors: BTreeMap<String, BTreeMap<String, Rgba>>,
}

struct Label<'a> {
    glyphs: Vec<Glyph<'a>>,
    color: Rgba,
    width: f32,
    height: f32,
}

impl Label<'_> {
    fn draw(&self, canvas: &mut Pixmap, rect: Rect, scale: f32, cell: usize, color: Rgba) {
        let mut left = rect.left() + (rect.width() - self.width) / 2.0;
        for glyph in &self.glyphs {
            let mut tile =
                Pixmap::new(glyph.width as u32, glyph.height as u32).expect("bounded glyph");
            for (row, pixels) in tile.pixels_mut().chunks_exact_mut(glyph.width).enumerate() {
                for (column, pixel) in pixels.iter_mut().enumerate() {
                    *pixel = tiny_skia::ColorU8::from_rgba(
                        color[0],
                        color[1],
                        color[2],
                        glyph.alpha[row * cell + column],
                    )
                    .premultiply();
                }
            }
            let top = rect.top()
                + (rect.height() - self.height) / 2.0
                + (self.height - glyph.height as f32 * scale);
            canvas.draw_pixmap(
                0,
                0,
                tile.as_ref(),
                &PixmapPaint {
                    quality: tiny_skia::FilterQuality::Bilinear,
                    ..PixmapPaint::default()
                },
                Transform::from_scale(scale, scale).post_translate(left, top),
                None,
            );
            left += (glyph.width as f32 + 2.0) * scale;
        }
    }
}

fn rounded_path(rect: Rect, radius: f32) -> Option<tiny_skia::Path> {
    let radius = radius.min(rect.width().min(rect.height()) / 2.0);
    let (left, right, top, bottom) = (rect.left(), rect.right(), rect.top(), rect.bottom());
    let mut path = PathBuilder::new();
    path.move_to(left + radius, top);
    path.line_to(right - radius, top);
    path.quad_to(right, top, right, top + radius);
    path.line_to(right, bottom - radius);
    path.quad_to(right, bottom, right - radius, bottom);
    path.line_to(left + radius, bottom);
    path.quad_to(left, bottom, left, bottom - radius);
    path.line_to(left, top + radius);
    path.quad_to(left, top, left + radius, top);
    path.close();
    path.finish()
}

fn rounded_rect(canvas: &mut Pixmap, rect: Rect, radius: f32, color: Rgba) {
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(color[0], color[1], color[2], color[3]));
    if radius == 0.0 {
        canvas.fill_rect(rect, &paint, Transform::identity(), None);
    } else if let Some(path) = rounded_path(rect, radius) {
        canvas.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn stroke_rect(
    canvas: &mut Pixmap,
    rect: Rect,
    radius: f32,
    width: f32,
    color: Rgba,
) -> Option<()> {
    let inset = width / 2.0;
    let rect = Rect::from_xywh(
        rect.left() + inset,
        rect.top() + inset,
        rect.width() - width,
        rect.height() - width,
    )?;
    let path = rounded_path(rect, (radius - inset).max(0.0))?;
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(color[0], color[1], color[2], color[3]));
    canvas.stroke_path(
        &path,
        &paint,
        &tiny_skia::Stroke {
            width,
            ..Default::default()
        },
        Transform::identity(),
        None,
    );
    Some(())
}

const WHITE: Rgba = [255, 255, 255, 255];

fn draw_ribbons(
    labels: &[Label<'_>],
    geometry: Geometry,
    position: WatermarkPosition,
    cell: usize,
) -> Option<Pixmap> {
    let right = matches!(
        position,
        WatermarkPosition::TopRight | WatermarkPosition::BottomRight
    );
    let bottom = matches!(
        position,
        WatermarkPosition::BottomLeft | WatermarkPosition::BottomRight
    );
    let center = position == WatermarkPosition::Center;
    let strip_width = 264.0;
    let strip_height = (geometry.size * 1.55).ceil();
    let hypotenuse = ((strip_width + strip_height) * std::f32::consts::FRAC_1_SQRT_2).ceil();
    let step = (strip_height + geometry.gap) * 1.15;
    let extent = (hypotenuse * 0.75 + step * (labels.len() - 1) as f32).ceil() as u32;
    let mut canvas = Pixmap::new(extent, extent)?;
    let angle = if right == bottom { -45.0 } else { 45.0 };
    let rect = Rect::from_xywh(0.0, 0.0, strip_width, strip_height)?;
    for (index, label) in labels.iter().enumerate() {
        let mut strip = Pixmap::new(strip_width as u32, strip_height as u32)?;
        rounded_rect(&mut strip, rect, 0.0, label.color);
        for inset in [2.0, strip_height - 4.0] {
            rounded_rect(
                &mut strip,
                Rect::from_xywh(0.0, inset, strip_width, 2.0)?,
                0.0,
                [255, 255, 255, 160],
            );
        }
        label.draw(&mut strip, rect, geometry.size / 28.0, cell, WHITE);
        let coordinate = hypotenuse * 0.25 + index as f32 * step;
        let anchor_x = if right {
            extent as f32 - coordinate
        } else {
            coordinate
        };
        let anchor_y = if bottom {
            extent as f32 - coordinate
        } else {
            coordinate
        };
        let anchor_x = if center {
            extent as f32 / 2.0
        } else {
            anchor_x
        };
        let transform = Transform::from_rotate_at(angle, strip_width / 2.0, strip_height / 2.0)
            .post_translate(anchor_x - strip_width / 2.0, anchor_y - strip_height / 2.0);
        canvas.draw_pixmap(
            0,
            0,
            strip.as_ref(),
            &PixmapPaint {
                quality: tiny_skia::FilterQuality::Bilinear,
                ..PixmapPaint::default()
            },
            transform,
            None,
        );
    }
    Some(canvas)
}

pub fn render(
    badges: &[Badge],
    style: Style,
    position: WatermarkPosition,
    font: &str,
    custom_font: &str,
) -> Option<(u32, u32, Vec<u8>)> {
    static LAYOUT_PARSED: OnceLock<Layout> = OnceLock::new();
    if badges.is_empty() {
        return None;
    }
    let layout =
        LAYOUT_PARSED.get_or_init(|| serde_json::from_str(LAYOUT).expect("valid badge layout"));
    let glyph_atlas = Atlas::new(font, custom_font)?;
    let geometry = layout.styles[style.id()];
    let scale = geometry.size / 28.0;
    let palette = match style {
        Style::PillRow | Style::CuteGlass => style.id(),
        _ => "classic",
    };
    let labels = badges
        .iter()
        .take(3)
        .map(|badge| {
            let text = if badge.kind == Kind::Subtitle && matches!(style, Style::PillRow) {
                "字幕"
            } else {
                badge.label
            };
            let glyphs = text
                .chars()
                .map(|character| glyph_atlas.glyph(character))
                .collect::<Option<Vec<_>>>()?;
            let width =
                (glyphs.iter().map(|glyph| glyph.width + 2).sum::<usize>() - 2) as f32 * scale;
            let height = glyphs.iter().map(|glyph| glyph.height).max()? as f32 * scale;
            Some(Label {
                glyphs,
                width,
                height,
                color: layout.colors[palette][badge.kind.id()],
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let canvas = if matches!(style, Style::Ribbon) {
        draw_ribbons(&labels, geometry, position, glyph_atlas.cell)?
    } else {
        draw_badges(&labels, geometry, style, position, glyph_atlas.cell)?
    };
    let (width, height) = (canvas.width(), canvas.height());
    let mut rgba = canvas.take();
    for pixel in rgba.chunks_exact_mut(4) {
        let color = PremultipliedColorU8::from_rgba(pixel[0], pixel[1], pixel[2], pixel[3])
            .expect("premultiplied canvas")
            .demultiply();
        pixel.copy_from_slice(&[color.red(), color.green(), color.blue(), color.alpha()]);
    }
    Some((width, height, rgba))
}

fn draw_badges(
    labels: &[Label<'_>],
    geometry: Geometry,
    style: Style,
    position: WatermarkPosition,
    cell: usize,
) -> Option<Pixmap> {
    let row = matches!(style, Style::PillRow | Style::CuteGlass);
    let right = matches!(
        position,
        WatermarkPosition::TopRight | WatermarkPosition::BottomRight
    );
    let bottom = matches!(
        position,
        WatermarkPosition::BottomLeft | WatermarkPosition::BottomRight
    );
    let gap = geometry.gap * (labels.len() - 1) as f32;
    let widths = labels
        .iter()
        .map(|label| (label.width + 2.0 * geometry.pad_x).ceil());
    let heights = labels
        .iter()
        .map(|label| (label.height + 2.0 * geometry.pad_y).ceil());
    let width = if row {
        widths.clone().sum::<f32>() + gap
    } else {
        widths.clone().fold(0.0, f32::max)
    };
    let height = if row {
        heights.clone().fold(0.0, f32::max)
    } else {
        heights.clone().sum::<f32>() + gap
    };
    let mut canvas = Pixmap::new(width as u32 + 2, height as u32 + 3)?;
    let mut cursor = if bottom && !row { height } else { 0.0 };
    for ((label, width), height) in labels.iter().zip(widths).zip(heights) {
        let left = if row {
            cursor
        } else if right {
            canvas.width() as f32 - width - 2.0
        } else {
            0.0
        };
        let top = if row {
            0.0
        } else if bottom {
            cursor - height
        } else {
            cursor
        };
        let rect = Rect::from_xywh(left, top, width, height)?;
        let shadow = Rect::from_xywh(left + 2.0, top + 3.0, width, height)?;
        rounded_rect(
            &mut canvas,
            shadow,
            geometry.radius,
            [0, 0, 0, geometry.shadow],
        );
        let (fill, border, text) = match style {
            Style::Gold => ([20, 20, 24, 220], [234, 179, 8, 245], [250, 204, 21, 255]),
            Style::Glass => ([15, 23, 42, 185], label.color, WHITE),
            Style::CuteGlass => (label.color, [255, 255, 255, 210], WHITE),
            _ => (label.color, label.color, WHITE),
        };
        rounded_rect(&mut canvas, rect, geometry.radius, fill);
        if geometry.border > 0.0 {
            let radius = geometry.radius.min(width.min(height) / 2.0);
            stroke_rect(&mut canvas, rect, radius, geometry.border, border)?;
        }
        label.draw(&mut canvas, rect, geometry.size / 28.0, cell, text);
        cursor = if row {
            cursor + width + geometry.gap
        } else if bottom {
            top - geometry.gap
        } else {
            top + height + geometry.gap
        };
    }
    Some(canvas)
}
