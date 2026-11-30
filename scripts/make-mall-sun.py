# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) The Audiform2 contributors.
"""Draws the Mall Pastel '95 lane art: assets/themes/mall-sun.png (day: a
striped sun, a faint palm) and mall-moon.png (night: the same disc paler,
a dark palm, a few stars). The palm is drawn whole inside the picture,
its trunk fading out at the foot, so nothing is cut off at an edge.

    python scripts/make-mall-sun.py
"""
import math
import os

from PIL import Image, ImageDraw

W, H = 1280, 880
SS = 3  # supersampling
HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "assets", "themes")

CX, CY, R = 440, 400, 320
GAPS = [(384, 400), (464, 484), (544, 568), (624, 652)]


def lerp(a, b, t):
    return a + (b - a) * t


def ramp(stops, t):
    t = min(max(t, 0.0), 1.0) * (len(stops) - 1)
    i = min(int(t), len(stops) - 2)
    f = t - i
    return tuple(round(lerp(stops[i][k], stops[i + 1][k], f)) for k in range(3))


def sun(img, stops, alpha):
    px = img.load()
    for y in range(CY - R, CY + R + 1):
        if any(a <= y < b for a, b in GAPS):
            continue
        dy = y - CY
        half = math.sqrt(max(R * R - dy * dy, 0.0))
        c = ramp(stops, (y - (CY - R)) / (2 * R))
        x0, x1 = CX - half, CX + half
        for x in range(int(x0) - 1, int(x1) + 2):
            # Anti-aliased edge.
            cover = min(max(min(x + 1 - x0, x1 - x), 0.0), 1.0)
            if cover > 0 and 0 <= x < W:
                px[x, y] = c + (round(alpha * cover),)


def bez(p0, p1, p2, t):
    u = 1 - t
    return (u * u * p0[0] + 2 * u * t * p1[0] + t * t * p2[0],
            u * u * p0[1] + 2 * u * t * p1[1] + t * t * p2[1])


def frond(d, base, ctrl, tip, width):
    """A leaf along a curve: widest a third of the way out, its lower edge
    curving more than the upper (a drooping palm frond)."""
    n = 60
    top, bottom = [], []
    for i in range(n + 1):
        t = i / n
        x, y = bez(base, ctrl, tip, t)
        x2, y2 = bez(base, ctrl, tip, min(t + 1e-3, 1.0))
        x1, y1 = bez(base, ctrl, tip, max(t - 1e-3, 0.0))
        dx, dy = x2 - x1, y2 - y1
        L = math.hypot(dx, dy) or 1.0
        nx, ny = -dy / L, dx / L
        w = width * math.sin(math.pi * min(t * 1.35, 1.0) ** 0.9) * (1 - t) ** 0.35
        top.append((x + nx * w * 0.25, y + ny * w * 0.25))
        bottom.append((x - nx * w, y - ny * w))
    pts = top + bottom[::-1]
    d.polygon([(x * SS, y * SS) for x, y in pts], fill=255)


def palm_mask():
    big = Image.new("L", (W * SS, H * SS), 0)
    d = ImageDraw.Draw(big)
    crown = (868, 392)
    # The trunk: a gentle curve, thicker at the foot.
    n = 80
    left, right = [], []
    for i in range(n + 1):
        t = i / n
        y = lerp(crown[1], H + 10, t)
        x = crown[0] - 30 * math.sin(t * math.pi * 0.55) + 6 * t
        w = lerp(8, 15, t)
        left.append((x - w, y))
        right.append((x + w, y))
    d.polygon([(x * SS, y * SS) for x, y in left + right[::-1]], fill=255)
    for ctrl, tip, w in [
        ((842, 236), (726, 196), 30),   # up and left
        ((760, 300), (626, 352), 26),   # out left, drooping
        ((930, 250), (1050, 214), 28),  # up and right
        ((1000, 300), (1150, 330), 30), # out right
        ((990, 380), (1100, 470), 24),  # right, drooping low
        ((800, 380), (720, 470), 20),   # left, drooping low
    ]:
        frond(d, crown, ctrl, tip, w * 1.6)
    d.ellipse([(crown[0] - 16) * SS, (crown[1] - 14) * SS,
               (crown[0] + 16) * SS, (crown[1] + 12) * SS], fill=255)
    return big.resize((W, H), Image.LANCZOS)


def palm(img, colour, alpha):
    mask = palm_mask()
    m = mask.load()
    px = img.load()
    fade_from = H - 260
    for y in range(H):
        # The foot fades out rather than stopping at the edge.
        f = 1.0 if y < fade_from else max(0.0, 1.0 - (y - fade_from) / 250.0) ** 1.5
        for x in range(W):
            a = m[x, y] / 255.0 * alpha * f
            if a <= 0:
                continue
            r, g, b, a0 = px[x, y]
            a0 /= 255.0
            an = a / 255.0
            out = an + a0 * (1 - an)
            if out <= 0:
                continue
            mix = lambda s, dch: round((s * an + dch * a0 * (1 - an)) / out)
            px[x, y] = (mix(colour[0], r), mix(colour[1], g), mix(colour[2], b), round(out * 255))


def stars(img, pts, colour, alpha):
    d = ImageDraw.Draw(img)
    for x, y, r in pts:
        d.ellipse([x - r, y - r, x + r, y + r], fill=colour + (alpha,))


def make(name, stops, sun_alpha, palm_colour, palm_alpha, star_pts):
    img = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    if star_pts:
        stars(img, star_pts, (232, 220, 255), 153)
    sun(img, stops, sun_alpha)
    palm(img, palm_colour, palm_alpha)
    img.save(os.path.join(OUT, name + ".png"), optimize=True)
    print(name, img.size)


make("mall-sun",
     [(255, 193, 109), (255, 164, 160), (255, 146, 191), (184, 155, 251)],
     115, (105, 78, 177), 80, [])
make("mall-moon",
     [(255, 241, 195), (255, 186, 205), (255, 153, 212), (184, 155, 253)],
     107, (10, 6, 23), 180,
     [(80, 120, 6), (920, 80, 5), (800, 240, 4), (1000, 480, 4), (160, 680, 5),
      (1200, 140, 5), (1160, 620, 4)])
