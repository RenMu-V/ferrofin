#!/usr/bin/env python3
"""Ferrofin core library-cover renderer CLI (ported from wio-ki/MoviePilot-Plugins).

Reads a JSON job specification on stdin, renders a static or animated cover
using the vendored `covergen.style` engine (16 styles, CJK/Latin typography,
pure-NumPy face/anime-face framing, OKLCH palettes, ffmpeg GIF/WebP encoding),
writes raw bytes to `output_path`, and prints a single JSON result line on stdout.
"""

from __future__ import annotations

import base64
import json
import logging
import os
import sys
from pathlib import Path
from typing import Optional

# Ensure parent of `covergen/` is importable regardless of cwd.
_ROOT = Path(__file__).resolve().parent.parent
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

from covergen.style.catalog import apply_overrides, style_info
from covergen.style.covers import create_cover, render_single_frame
from covergen.style.typography import is_cjk_text

logging.basicConfig(
    level=logging.WARNING,
    format="%(levelname)s %(name)s: %(message)s",
    stream=sys.stderr,
)

FONT_FILES = {
    "glowbold": "glowbold.otf",
    "glowheavy": "glowheavy.otf",
    "serifblack": "serifblack.otf",
    "smiley": "smiley.ttf",
    "notoblack": "notoblack.otf",
    "interbold": "interbold.ttf",
    "interblack": "interblack.ttf",
    "intersemi": "intersemi.ttf",
    "dmserif": "dmserif.ttf",
}

FONT_FALLBACKS = {
    "glowbold": ("smiley", "notoblack", "serifblack", "glowheavy"),
    "glowheavy": ("glowbold", "smiley", "notoblack", "serifblack"),
    "serifblack": ("glowbold", "smiley", "notoblack"),
    "notoblack": ("glowbold", "smiley", "serifblack"),
    "smiley": ("glowbold", "serifblack", "notoblack"),
    "interbold": ("intersemi", "interblack", "dmserif", "glowbold"),
    "interblack": ("interbold", "intersemi", "dmserif", "glowheavy"),
    "intersemi": ("interbold", "dmserif", "glowbold"),
    "dmserif": ("interbold", "serifblack", "intersemi"),
}

SYSTEM_CJK_FALLBACKS = (
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/noto/NotoSansCJK-Bold.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
)

SYSTEM_LATIN_FALLBACKS = (
    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
    *SYSTEM_CJK_FALLBACKS,
)


def _find_font_file(key: str, dirs: list[Path], prefer_cjk: bool) -> Path:
    candidates: list[str] = []
    if key and key != "auto":
        candidates.append(key)
        candidates.extend(FONT_FALLBACKS.get(key, ()))
    if prefer_cjk:
        candidates.extend(("glowbold", "smiley", "serifblack", "glowheavy", "notoblack"))
    else:
        candidates.extend(("interbold", "intersemi", "interblack", "dmserif", "glowbold"))

    seen: set[str] = set()
    for cand in candidates:
        if cand in seen:
            continue
        seen.add(cand)
        filename = FONT_FILES.get(cand)
        if not filename:
            continue
        for directory in dirs:
            path = directory / filename
            if path.is_file() and path.stat().st_size > 1024:
                return path

    for directory in dirs:
        if directory.is_dir():
            for ext in ("*.otf", "*.ttf", "*.ttc"):
                found = sorted(directory.glob(ext))
                if found:
                    return found[0]

    for sys_path in (SYSTEM_CJK_FALLBACKS if prefer_cjk else SYSTEM_LATIN_FALLBACKS):
        p = Path(sys_path)
        if p.is_file():
            return p

    raise FileNotFoundError(f"no usable font found for key={key!r} in {[str(d) for d in dirs]}")


def _sniff_mime(raw: bytes) -> str:
    if raw.startswith(b"GIF87a") or raw.startswith(b"GIF89a"):
        return "image/gif"
    if len(raw) >= 12 and raw[:4] == b"RIFF" and raw[8:12] == b"WEBP":
        return "image/webp"
    if raw.startswith(b"\x89PNG\r\n\x1a\n"):
        return "image/png"
    return "image/jpeg"


def main() -> int:
    payload = json.loads(sys.stdin.read())
    mode = str(payload.get("mode") or "generate").lower()
    style_index = max(1, min(16, int(payload.get("style_index") or 1)))
    animated = bool(payload.get("animated", False)) and mode != "preview"
    animation_format = str(payload.get("animation_format") or "webp").lower()
    if animation_format not in ("webp", "gif"):
        animation_format = "webp"
    animation_duration = max(4, min(24, int(payload.get("animation_duration") or 10)))
    animation_fps = max(6, min(24, int(payload.get("animation_fps") or 12)))
    blur_size = max(0, min(120, int(payload.get("blur_size") if payload.get("blur_size") is not None else 50)))
    color_ratio = max(0.0, min(1.0, float(payload.get("color_ratio") if payload.get("color_ratio") is not None else 0.8)))

    library_dir = str(payload["library_dir"])
    output_path = Path(payload["output_path"])
    title_zh = str(payload.get("title_zh") or "").strip() or "媒体库"
    title_en = str(payload.get("title_en") or "").strip()
    title = (title_zh, title_en)

    font_dirs: list[Path] = []
    for key in ("fonts_dir", "cache_fonts_dir"):
        val = payload.get(key)
        if val:
            font_dirs.append(Path(val))
    bundled = Path(__file__).resolve().parent / "fonts"
    if bundled not in font_dirs:
        font_dirs.append(bundled)

    info = style_info(style_index)
    spec = apply_overrides(info.type)

    main_is_cjk = is_cjk_text(title_zh)
    req_main_font = str(payload.get("main_font") or "auto").strip() or "auto"
    req_sub_font = str(payload.get("sub_font") or "auto").strip() or "auto"

    main_key = (
        (spec.main_font if main_is_cjk else spec.main_font_latin)
        if req_main_font == "auto"
        else req_main_font
    )
    sub_key = spec.sub_font if req_sub_font == "auto" else req_sub_font
    sub_is_cjk = is_cjk_text(title_en)

    main_font_path = _find_font_file(main_key, font_dirs, prefer_cjk=main_is_cjk)
    sub_font_path = _find_font_file(sub_key, font_dirs, prefer_cjk=sub_is_cjk)
    display_font_path: Optional[Path] = None
    if info.display:
        display_font_path = _find_font_file(info.display, font_dirs, prefer_cjk=False)

    accent_color = str(payload.get("accent_color") or "").strip()
    bg_color_config: dict = {"mode": "auto"}
    if accent_color:
        bg_color_config = {"mode": "custom", "custom_color": accent_color, "config_color": accent_color}

    fonts = (str(main_font_path), str(sub_font_path))

    if mode == "preview":
        size = (960, 540)
        b64 = render_single_frame(
            style_index,
            library_dir,
            title,
            fonts,
            spec,
            size,
            blur_size=blur_size,
            color_ratio=color_ratio,
            bg_color_config=bg_color_config,
            display_font=str(display_font_path) if display_font_path else None,
        )
    else:
        size = (480, 270) if animated else (1920, 1080)
        b64 = create_cover(
            style_index,
            animated,
            library_dir,
            title,
            fonts,
            spec,
            size,
            image_count=max(info.slots, 6) if animated else info.slots,
            blur_size=blur_size,
            color_ratio=color_ratio,
            bg_color_config=bg_color_config,
            animation_duration=animation_duration,
            animation_fps=animation_fps,
            animation_reduce_colors="medium",
            animation_format=animation_format,
            display_font=str(display_font_path) if display_font_path else None,
        )

    if not b64 or not isinstance(b64, str):
        print(json.dumps({"ok": False, "error": "render returned no image"}, ensure_ascii=False))
        return 1

    raw = base64.b64decode(b64)
    output_path.parent.mkdir(parents=True, exist_ok=True)
    output_path.write_bytes(raw)
    mime_type = _sniff_mime(raw)
    print(
        json.dumps(
            {
                "ok": True,
                "mime_type": mime_type,
                "size_bytes": len(raw),
                "style_index": style_index,
                "style_name": info.name,
                "animated": animated,
            },
            ensure_ascii=False,
        )
    )
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except Exception as exc:
        print(json.dumps({"ok": False, "error": str(exc)}, ensure_ascii=False))
        raise SystemExit(1)
