"""Draw the tray icons (a crescent moon, optional amber dot) as PNG files.

Run from the repository root:  python tools/make_icons.py
Needs Pillow. The PNGs are committed, so building Wakewatch does not need Python.
"""

from pathlib import Path
from PIL import Image, ImageDraw

SIZES = [16, 20, 24, 32, 40, 48]
SCALE = 8  # draw large, then shrink: smooth edges
OUT = Path(__file__).resolve().parent.parent / "assets" / "icons"
INKS = {"light": (255, 255, 255, 255), "dark": (27, 27, 27, 255)}  # for a dark / light taskbar
AMBER = (232, 160, 32, 255)


def moon(size: int, ink, dot: bool) -> Image.Image:
    big = size * SCALE
    # A filled crescent: a disc with an offset disc cut out. Solid shapes stay
    # crisp at 16 px, where outlines turn to mush.
    mask = Image.new("L", (big, big), 0)
    d = ImageDraw.Draw(mask)
    pad = big * 0.10
    d.ellipse([pad, pad, big - pad, big - pad], fill=255)
    r = (big - 2 * pad) * 0.40
    cx, cy = big * 0.68, big * 0.32
    d.ellipse([cx - r, cy - r, cx + r, cy + r], fill=0)
    img = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    img.paste(Image.new("RGBA", (big, big), ink), (0, 0), mask)
    if dot:
        r = big * 0.17
        x = y = big - r - big * 0.01
        gap = big * 0.07
        dd = ImageDraw.Draw(img)
        # Clear a ring around the dot so it reads on any taskbar colour.
        dd.ellipse([x - r - gap, y - r - gap, x + r + gap, y + r + gap], fill=(0, 0, 0, 0))
        dd.ellipse([x - r, y - r, x + r, y + r], fill=AMBER)
    return img.resize((size, size), Image.LANCZOS)


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for name, ink in INKS.items():
        for dot in (False, True):
            for size in SIZES:
                suffix = "-dot" if dot else ""
                moon(size, ink, dot).save(OUT / f"moon-{name}{suffix}-{size}.png", optimize=True)
    print(f"wrote {len(list(OUT.glob('*.png')))} icons to {OUT}")


if __name__ == "__main__":
    main()
