import base64
import io
import json
from pathlib import Path
from urllib.request import urlopen

from PIL import Image, ImageDraw, ImageFont


ROOT = Path(__file__).resolve().parent
GOOGLE_FONTS = "https://raw.githubusercontent.com/google/fonts/ba5b6e57f9ba58c967fbe54dafb5eaa12fcc77c9/ofl"
GLYPHS = "中字幕流出无码破解AILTXECOGPDNJK48"
CELL = 32


def font(name, path, weight=None):
    if weight is None:
        face = ImageFont.truetype(ROOT / path, 28)
    else:
        with urlopen(f"{GOOGLE_FONTS}/{path}") as response:
            face = ImageFont.truetype(io.BytesIO(response.read()), 28)
        face.set_variation_by_axes([weight])
    atlas = bytearray()
    for character in GLYPHS:
        left, top, right, bottom = face.getbbox(character)
        mask = Image.new("L", (right - left, bottom - top))
        ImageDraw.Draw(mask).text((-left, -top), character, font=face, fill=255)
        mask = mask.crop(mask.getbbox())
        mask.thumbnail((CELL, CELL), Image.Resampling.LANCZOS)
        tile = Image.new("L", (CELL, CELL))
        tile.paste(mask)
        atlas.extend((mask.width, mask.height))
        atlas.extend(tile.tobytes())
    return name, base64.b64encode(atlas).decode("ascii")


def main():
    presets = dict([
        font("rounded", "../../../crates/ferrofin-wasm/assets/watermark/ZCOOLKuaiLe-Regular.ttf"),
        font("heavy", "notosanssc/NotoSansSC%5Bwght%5D.ttf", 900),
        font("serif", "notoserifsc/NotoSerifSC%5Bwght%5D.ttf", 700),
        font("sans", "notosanssc/NotoSansSC%5Bwght%5D.ttf", 500),
        font("gothic", "notosansjp/NotoSansJP%5Bwght%5D.ttf", 700),
    ])
    (ROOT / "badge-fonts.json").write_text(
        json.dumps({"glyphs": GLYPHS, "cell": CELL, "presets": presets}, separators=(",", ":")) + "\n",
        encoding="utf-8",
    )


if __name__ == "__main__":
    main()
