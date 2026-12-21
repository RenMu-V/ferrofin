# Badge glyphs

`badge-fonts.json` contains rasterized glyphs for the five included badge font
presets. Run `python3 assets/generate_badge_fonts.py` from the plugin directory
with Pillow installed to regenerate the atlas.

- Rounded uses the repository's ZCOOL KuaiLe font. Its source and copyright
  notice are in `crates/ferrofin-wasm/assets/watermark/FONT_NOTICE.md`.
- Heavy and Sans use Noto Sans SC. Gothic uses Noto Sans JP.
  Copyright 2014–2021 Adobe, with Reserved Font Name 'Source'.
- Serif uses Noto Serif SC. Copyright 2012 Google Inc. All Rights Reserved.

The raster glyph sources are distributed under the SIL Open Font License 1.1.
The full license text is in `crates/ferrofin-wasm/assets/watermark/OFL.txt`.
