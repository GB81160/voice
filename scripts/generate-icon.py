"""Génère l'icône de Voice à partir de Poppins 600 embarquée (aucun réseau).

Le logo du PRD : un « V » Poppins 600 couleur ink (#282624) dans un carré
arrondi accent (#df9654), rayon 7 px pour 26 × 28 px. L'icône d'application
est carrée : on garde le rayon relatif (7/26) et on centre la lettre.

Sorties :
  - travail/icone/voice-icon-1024.png : source pour `bun run tauri icon` ;
  - travail/icone/tray/*.png : icônes de la zone de notification (64 px),
    sous les noms de fichiers de src-tauri/resources ;
  - public/voice.svg : favicon, avec le vrai tracé du « V » de Poppins.

Usage : python scripts/generate-icon.py
Prérequis : Pillow et fontTools (pip install pillow fonttools).
"""

from pathlib import Path

from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
WOFF = ROOT / "node_modules/@fontsource/poppins/files/poppins-latin-600-normal.woff"
OUT = ROOT / "travail/icone"

ACCENT = "#df9654"
INK = "#282624"
SURFACE_DARK = "#302c29"
ACCENT_ON_DARK = "#e9b683"
DANGER = "#b5422e"
PAPER = "#fffdf9"
RADIUS_RATIO = 7 / 26


def load_font() -> Path:
    """Poppins 600 en TTF (Pillow ne lit pas le WOFF)."""
    OUT.mkdir(parents=True, exist_ok=True)
    ttf = OUT / "poppins-600.ttf"
    font = TTFont(str(WOFF))
    font.flavor = None
    font.save(str(ttf))
    return ttf


def square_icon(ttf: Path, size: int, bg: str, fg: str, letter_ratio: float = 0.62) -> Image.Image:
    """Le « V » centré optiquement dans un carré arrondi, rendu à 4× puis réduit."""
    scale = 4
    big = size * scale
    img = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)
    draw.rounded_rectangle((0, 0, big - 1, big - 1), radius=round(big * RADIUS_RATIO), fill=bg)
    font = ImageFont.truetype(str(ttf), round(big * letter_ratio))
    left, top, right, bottom = draw.textbbox((0, 0), "V", font=font)
    x = (big - (right - left)) / 2 - left
    y = (big - (bottom - top)) / 2 - top
    draw.text((x, y), "V", font=font, fill=fg)
    return img.resize((size, size), Image.LANCZOS)


def dotted(icon: Image.Image, color: str) -> Image.Image:
    """Ajoute une pastille d'état en bas à droite (enregistrement, alerte)."""
    size = icon.width
    img = icon.copy()
    draw = ImageDraw.Draw(img)
    r = round(size * 0.2)
    cx, cy = size - r - 1, size - r - 1
    draw.ellipse((cx - r - 2, cy - r - 2, cx + r + 2, cy + r + 2), fill=PAPER)
    draw.ellipse((cx - r, cy - r, cx + r, cy + r), fill=color)
    return img


def favicon_svg(ttf: Path) -> str:
    """SVG 26 × 28 avec le tracé exact du « V » de Poppins 600."""
    font = TTFont(str(ttf))
    glyph_set = font.getGlyphSet()
    name = font.getBestCmap()[ord("V")]
    upm = font["head"].unitsPerEm
    font_size = 20  # Poppins 600 20 px, comme le logo de la charte
    scale = font_size / upm
    glyph = glyph_set[name]
    # Boîte du glyphe pour le centrer.
    from fontTools.pens.boundsPen import BoundsPen

    bounds = BoundsPen(glyph_set)
    glyph.draw(bounds)
    x_min, y_min, x_max, y_max = bounds.bounds
    width = (x_max - x_min) * scale
    height = (y_max - y_min) * scale
    dx = (26 - width) / 2 - x_min * scale
    dy = (28 - height) / 2 + y_max * scale
    pen = SVGPathPen(glyph_set)
    glyph.draw(TransformPen(pen, (scale, 0, 0, -scale, dx, dy)))
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 26 28" width="26" height="28">'
        f'<rect width="26" height="28" rx="7" fill="{ACCENT}"/>'
        f'<path d="{pen.getCommands()}" fill="{INK}"/></svg>\n'
    )


def main() -> None:
    ttf = load_font()
    square_icon(ttf, 1024, ACCENT, INK).save(OUT / "voice-icon-1024.png")

    # Zone de notification : mêmes noms que src-tauri/resources (64 × 64).
    # Le carré accent reste lisible sur barre claire comme sombre, d'où une
    # seule image par état ; la pastille dit l'état.
    tray_dir = OUT / "tray"
    tray_dir.mkdir(exist_ok=True)
    idle = square_icon(ttf, 64, ACCENT, INK, letter_ratio=0.66)
    states = {
        "idle": idle,
        "recording": dotted(idle, SURFACE_DARK),
        "transcribing": dotted(idle, ACCENT_ON_DARK),
        "warning": dotted(idle, DANGER),
    }
    names = {
        "tray_idle.png": "idle",
        "tray_idle_dark.png": "idle",
        "tray_recording.png": "recording",
        "tray_recording_dark.png": "recording",
        "tray_transcribing.png": "transcribing",
        "tray_transcribing_dark.png": "transcribing",
        "tray_idle_warning.png": "warning",
        "tray_idle_warning_dark.png": "warning",
    }
    for file_name, state in names.items():
        states[state].save(tray_dir / file_name)

    (ROOT / "public/voice.svg").write_text(favicon_svg(ttf), encoding="utf-8")
    print("Icônes générées dans", OUT)


if __name__ == "__main__":
    main()
