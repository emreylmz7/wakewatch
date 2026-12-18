"""Draw the tray icons (a pulse line on a violet tile, optional amber dot) as PNG files.

Run from the repository root:  python tools/make_icons.py
Needs Pillow. The PNGs are committed, so building Wakewatch does not need Python.
The tile has its own colour, so one set works on light and dark taskbars.
"""

from pathlib import Path
from PIL import Image, ImageDraw

SIZES = [16, 20, 24, 32, 40, 48]
SCALE = 8  # draw large, then shrink: smooth edges
OUT = Path(__file__).resolve().parent.parent / "assets" / "icons"
TOP_LEFT = (124, 92, 255)  # violet: night
BOTTOM_RIGHT = (64, 40, 190)
LINE = (255, 255, 255, 255)
AMBER = (255, 184, 0, 255)


def tile(big: int) -> Image.Image:
    grad = Image.new("RGBA", (big, big))
    px = grad.load()
    for y in range(big):
        for x in range(big):
            t = (x + y) / (2 * (big - 1))
            px[x, y] = tuple(int(a + (b - a) * t) for a, b in zip(TOP_LEFT, BOTTOM_RIGHT)) + (255,)
    mask = Image.new("L", (big, big), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, big - 1, big - 1], radius=big * 0.26, fill=255)
    img = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    img.paste(grad, (0, 0), mask)
    return img


def icon(size: int, dot: bool) -> Image.Image:
    big = size * SCALE
    img = tile(big)
    d = ImageDraw.Draw(img)
    # A recorder's trace: flat, a beat, flat again.
    w = big * 0.12
    pts = [(0.14, 0.54), (0.33, 0.54), (0.43, 0.26), (0.57, 0.77), (0.67, 0.50), (0.86, 0.50)]
    pts = [(x * big, y * big) for x, y in pts]
    d.line(pts, fill=LINE, width=int(w), joint="curve")
    for x, y in (pts[0], pts[-1]):
        d.ellipse([x - w / 2, y - w / 2, x + w / 2, y + w / 2], fill=LINE)
    if dot:
        r = big * 0.17
        x = y = big - r - big * 0.01
        gap = big * 0.07
        # Clear a ring around the dot so it stands apart from the tile.
        d.ellipse([x - r - gap, y - r - gap, x + r + gap, y + r + gap], fill=(0, 0, 0, 0))
        d.ellipse([x - r, y - r, x + r, y + r], fill=AMBER)
    return img.resize((size, size), Image.LANCZOS)


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for old in OUT.glob("*.png"):
        old.unlink()
    for dot in (False, True):
        for size in SIZES:
            name = "icon-dot" if dot else "icon"
            icon(size, dot).save(OUT / f"{name}-{size}.png", optimize=True)
    print(f"wrote {len(list(OUT.glob('*.png')))} icons to {OUT}")


if __name__ == "__main__":
    main()
