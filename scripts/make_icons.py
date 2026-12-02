"""Draws the VoiceCapture icon set: app icon, idle and recording tray icons.

The artwork mirrors Resources/AppIcon.svg from voice-capture-mac (dark rounded
badge, white microphone, teal level bars) so both platforms look like one product.
Run from the repository root:  python scripts/make_icons.py
"""

import io
import os

from PIL import Image, ImageDraw

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ASSETS = os.path.join(ROOT, "assets")

BASE = 512
SS = 8  # supersampling factor for the big master, keeps every edge smooth

TEAL = (94, 224, 192)
RED = (255, 118, 118)
WHITE = (255, 255, 255)
BADGE_TOP = (26, 30, 38)
BADGE_BOTTOM = (16, 19, 26)


def vertical_gradient(size, top, bottom):
    grad = Image.new("RGB", (1, size), top)
    px = grad.load()
    for y in range(size):
        t = y / max(1, size - 1)
        px[0, y] = tuple(round(top[i] + (bottom[i] - top[i]) * t) for i in range(3))
    return grad.resize((size, size), Image.BILINEAR)


def draw_glyph(draw, scale, accent, zoom=1.0, pivot=(310.0, 232.0), bars=True):
    """Microphone plus level bars in the 512-unit design space.

    ``zoom`` scales the artwork around ``pivot`` so the tray variant can drop the
    badge padding and still look solid at 16 pixels.
    """
    s = scale

    def box(x0, y0, x1, y1):
        px, py = pivot

        def mx(v):
            return (px + (v - px) * zoom) * s

        def my(v):
            return (py + (v - py) * zoom) * s

        return [mx(x0), my(y0), mx(x1), my(y1)]

    # Capsule.
    draw.rounded_rectangle(box(222, 112, 290, 288), radius=34 * s, fill=WHITE)
    # Shoulder bar, stem and foot.
    draw.rounded_rectangle(box(202, 252, 310, 270), radius=9 * s, fill=WHITE)
    draw.rounded_rectangle(box(247, 270, 265, 344), radius=9 * s, fill=WHITE)
    # Cradle: bottom half of a circle, radius 76, stroke 16.
    draw.arc(box(180, 156, 332, 308), start=0, end=180, fill=WHITE, width=round(16 * s))
    # Level bars (dropped at tray sizes below 20 px, where they turn to mush).
    if bars:
        draw.rounded_rectangle(box(360, 192, 376, 320), radius=8 * s, fill=accent)
        draw.rounded_rectangle(box(392, 220, 408, 292), radius=8 * s, fill=accent)
        draw.rounded_rectangle(box(424, 244, 440, 268), radius=8 * s, fill=accent)


def render_badge(size, accent, badge=True, record_dot=False, zoom=1.0):
    # The dark tile stays at every size: a white microphone alone disappears on a light
    # taskbar, while a tile reads on both light and dark shells. At 16-32 px the inset
    # shrinks so the tile fills the slot instead of looking like a postage stamp.
    work = size * SS
    s = work / BASE
    img = Image.new("RGBA", (work, work), (0, 0, 0, 0))

    if badge:
        inset = (16 if size >= 48 else 3) * s
        radius = (104 if size >= 48 else 66) * s
        grad = vertical_gradient(work, BADGE_TOP, BADGE_BOTTOM).convert("RGBA")
        mask = Image.new("L", (work, work), 0)
        ImageDraw.Draw(mask).rounded_rectangle(
            [inset, inset, work - inset, work - inset], radius=radius, fill=255
        )
        img.paste(grad, (0, 0), mask)

    draw = ImageDraw.Draw(img)
    # Below 20 px the level bars cost more legibility than they add.
    tiny = size <= 20
    fill_zoom = zoom * (1.35 if not badge else 1.0) * (1.06 if size <= 24 else 1.0)
    draw_glyph(draw, s, accent, zoom=fill_zoom, bars=not tiny)

    if record_dot:
        cx, cy, r = 470 * s, 60 * s, (58 if tiny else 44) * s
        draw.ellipse([cx - r, cy - r, cx + r, cy + r], fill=RED)
        draw.ellipse(
            [cx - r * 0.42, cy - r * 0.42, cx + r * 0.42, cy + r * 0.42], fill=(255, 255, 255)
        )

    return img.resize((size, size), Image.LANCZOS)


ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]


def save_ico(path, accent, badge=True, record_dot=False, zoom=1.0):
    images = [render_badge(size, accent, badge, record_dot, zoom) for size in ICO_SIZES]
    biggest = images[-1]
    biggest.save(path, format="ICO", sizes=[(s, s) for s in ICO_SIZES], append_images=images[:-1])
    print("wrote", path)


def main():
    os.makedirs(ASSETS, exist_ok=True)
    save_ico(os.path.join(ASSETS, "icon.ico"), TEAL)
    save_ico(os.path.join(ASSETS, "tray-idle.ico"), TEAL, zoom=1.15)
    save_ico(
        os.path.join(ASSETS, "tray-recording.ico"),
        RED,
        badge=True,
        record_dot=True,
        zoom=1.28,
    )
    render_badge(256, TEAL).save(os.path.join(ASSETS, "icon-256.png"))
    print("wrote", os.path.join(ASSETS, "icon-256.png"))


if __name__ == "__main__":
    main()
