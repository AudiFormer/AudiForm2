# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (c) The Audiform2 contributors.
"""The themes' own app icons: the AudiForm 2 mark (masks/mask-N.png and
masks/fx-N.png, from make_icon.py) on a tile made for each theme, with its
motif, in its colours. Written to pictures/NAME-N.png, one per size, plus
a preview sheet.

    python -I assets/icon/make_theme_icons.py [preview-dir]

Run after make_icon.py: it replaces the Mall Pastel and Undercurrent
pictures that script also draws.

Small sizes (under 40 px) keep only the tile's colour and the mark, so the
mark still reads; the motifs come in from 40 px.
"""

import math
import os
import sys

import numpy as np
from PIL import Image, ImageDraw, ImageFilter

HERE = os.path.dirname(os.path.abspath(__file__))
THEMES_DIR = os.path.join(HERE, "..", "themes")
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
SS = 4  # supersampling for drawn motifs


def load(n):
    m = np.asarray(Image.open(os.path.join(HERE, "masks", "mask-%d.png" % n))).astype(np.float32) / 255
    f = np.asarray(Image.open(os.path.join(HERE, "masks", "fx-%d.png" % n))).astype(np.float32) / 255
    return m, f


def col(v):
    return np.array(v, np.float32)[None, None, :] / 255


def vgrad(n, top, bot, at=(0.0, 1.0)):
    t = np.clip((np.linspace(0, 1, n, dtype=np.float32)[:, None, None] - at[0]) / (at[1] - at[0]), 0, 1)
    return np.broadcast_to(col(top) + (col(bot) - col(top)) * t, (n, n, 3)).copy()


def radial(n, cx, cy, r, stops):
    """stops: [(t, rgb)] along the distance from (cx, cy) over r (all 0..1)."""
    yy, xx = np.mgrid[0:n, 0:n].astype(np.float32) + 0.5
    d = np.hypot(xx / n - cx, yy / n - cy) / r
    out = np.zeros((n, n, 3), np.float32)
    ts = [s[0] for s in stops]
    cs = [np.array(s[1], np.float32) / 255 for s in stops]
    for k in range(3):
        out[..., k] = np.interp(d, ts, [c[k] for c in cs])
    return out


def texture(name, n, crop=(0.5, 0.5, 1.0), k=1.0, tint=None, mono=None):
    """A theme picture, a square from it (centre x, y and size as a share of
    its short side), resized to n and darkened by k; `mono` (dark, light)
    maps its brightness between two colours instead."""
    im = Image.open(os.path.join(THEMES_DIR, name)).convert("RGB")
    w, h = im.size
    s = min(w, h) * crop[2]
    x0 = min(max(crop[0] * w - s / 2, 0), w - s)
    y0 = min(max(crop[1] * h - s / 2, 0), h - s)
    im = im.crop((int(x0), int(y0), int(x0 + s), int(y0 + s))).resize((n, n), Image.LANCZOS)
    a = np.asarray(im).astype(np.float32) / 255 * k
    if mono is not None:
        lum = (a @ np.array([0.3, 0.59, 0.11], np.float32))[..., None]
        lum = np.clip((lum - lum.min()) / max(1e-6, lum.max() - lum.min()), 0, 1) ** 1.3
        return col(mono[0]) + (col(mono[1]) - col(mono[0])) * lum
    if tint is not None:
        a = a * col(tint)
    return a


def canvas(n):
    """A supersampled drawing surface for a coverage mask."""
    im = Image.new("L", (n * SS, n * SS), 0)
    return im, ImageDraw.Draw(im)


def done(im, n, blur=0.0):
    if blur > 0:
        im = im.filter(ImageFilter.GaussianBlur(blur * SS))
    return np.asarray(im.resize((n, n), Image.LANCZOS)).astype(np.float32) / 255


def square_tile(n):
    margin = {16: 0, 20: 0, 24: 0, 32: 0, 40: 1, 48: 1, 64: 2, 128: 5, 256: 10}[n]
    a = np.zeros((n, n), np.float32)
    a[margin:n - margin, margin:n - margin] = 1
    return a, margin


# ------------------------------------------------------------------ motifs
# Each takes n and returns [(colour array or rgb, coverage, mode)], mode
# "over" or "add". Coordinates are shares of the tile.

def sun_rays(n):
    cx, cy, r = 0.68, 0.3, 0.2
    im, d = canvas(n)
    S = n * SS
    for i in range(20):
        a0 = i / 20 * 2 * math.pi
        w = 0.07 if i % 2 else 0.04
        p = [(cx * S + math.cos(a0 - w) * r * 1.05 * S, cy * S + math.sin(a0 - w) * r * 1.05 * S),
             (cx * S + math.cos(a0) * r * (1.9 if i % 2 else 1.55) * S, cy * S + math.sin(a0) * r * (1.9 if i % 2 else 1.55) * S),
             (cx * S + math.cos(a0 + w) * r * 1.05 * S, cy * S + math.sin(a0 + w) * r * 1.05 * S)]
        d.polygon(p, fill=255)
    rays = done(im, n, blur=n * 0.012)
    im, d = canvas(n)
    d.ellipse(((cx - r) * S, (cy - r) * S, (cx + r) * S, (cy + r) * S), fill=255)
    disc = done(im, n)
    glow = done(im, n, blur=n * 0.05)
    return [((255, 150, 40), rays * 0.45, "add"),
            ((255, 120, 30), glow * 0.6, "add"),
            (vgrad(n, (255, 236, 150), (255, 120, 40), (cy - r, cy + r)), disc * 0.95, "over")]


def abyss(n):
    out = []
    # Light falling from the surface.
    im, d = canvas(n)
    S = n * SS
    for x, w in [(0.18, 0.05), (0.38, 0.08), (0.62, 0.04), (0.8, 0.07)]:
        d.polygon([((x - w / 2) * S, 0), ((x + w / 2) * S, 0), ((x + w * 1.8) * S, S), ((x - w * 0.6) * S, S)], fill=255)
    rays = done(im, n, blur=n * 0.02) * vgrad(n, (255, 255, 255), (0, 0, 0))[..., 0]
    out.append(((56, 200, 255), rays * 0.22, "add"))
    # Bubbles rising.
    im, d = canvas(n)
    for i, (x, y, r) in enumerate([(0.2, 0.8, 0.035), (0.26, 0.66, 0.022), (0.17, 0.55, 0.015),
                                   (0.82, 0.74, 0.03), (0.77, 0.6, 0.018), (0.86, 0.48, 0.012),
                                   (0.3, 0.88, 0.016), (0.7, 0.86, 0.022)]):
        d.ellipse(((x - r) * S, (y - r) * S, (x + r) * S, (y + r) * S), outline=255, width=max(1, int(n * SS * 0.006)))
    out.append(((140, 250, 255), done(im, n) * 0.75, "add"))
    return out


def synth_sun(n):
    horizon = 0.66
    cx, cy, r = 0.5, 0.5, 0.3
    S = n * SS
    im, d = canvas(n)
    d.ellipse(((cx - r) * S, (cy - r) * S, (cx + r) * S, (cy + r) * S), fill=255)
    # Stripes cut out of the lower half, widening downwards.
    y = cy + r * 0.12
    k = 0
    while y < horizon:
        h = r * (0.04 + 0.025 * k)
        d.rectangle((0, y * S, S, (y + h) * S), fill=0)
        y += h + r * 0.12
        k += 1
    d.rectangle((0, horizon * S, S, S), fill=0)
    sun = done(im, n)
    # The floor's grid, in perspective.
    im, d = canvas(n)
    lw = max(1, int(S * 0.006))
    for i in range(-6, 7):
        d.line(((0.5 + i * 0.02) * S, horizon * S, (0.5 + i * 0.28) * S, S), fill=255, width=lw)
    yy = horizon
    step = 0.03
    while yy < 1.0:
        d.line((0, yy * S, S, yy * S), fill=255, width=lw)
        yy += step
        step *= 1.45
    grid = done(im, n)
    im, d = canvas(n)
    d.rectangle((0, horizon * S, S, S), fill=255)
    floor = done(im, n)
    return [((20, 4, 32), floor, "over"),
            ((255, 60, 170), grid * 0.8, "over"),
            ((255, 80, 160), done(Image.fromarray((sun * 255).astype(np.uint8)).resize((n * SS, n * SS)), n, blur=n * 0.04) * 0.5, "add"),
            (vgrad(n, (255, 230, 110), (255, 50, 140), (cy - r, horizon)), sun, "over")]


def vu(n):
    cx, cy, r = 0.5, 0.92, 0.62
    S = n * SS
    im, d = canvas(n)
    lw = max(1, int(S * 0.008))
    box = ((cx - r) * S, (cy - r) * S, (cx + r) * S, (cy + r) * S)
    d.arc(box, 228, 312, fill=255, width=lw)
    for i in range(11):
        a = math.radians(228 + i * 8.4)
        inner = r * (0.9 if i % 5 else 0.85)
        d.line((cx * S + math.cos(a) * inner * S, cy * S + math.sin(a) * inner * S,
                cx * S + math.cos(a) * r * S, cy * S + math.sin(a) * r * S), fill=255, width=lw)
    scale = done(im, n)
    im, d = canvas(n)
    d.arc(box, 296, 312, fill=255, width=lw * 3)
    red = done(im, n)
    im, d = canvas(n)
    a = math.radians(285)
    d.line((cx * S, cy * S, cx * S + math.cos(a) * r * 1.02 * S, cy * S + math.sin(a) * r * 1.02 * S),
           fill=255, width=max(1, int(S * 0.006)))
    needle = done(im, n)
    return [((236, 228, 210), scale * 0.55, "over"),
            ((230, 70, 40), red * 0.7, "over"),
            ((255, 200, 120), needle * 0.7, "over")]


def sheen(n):
    """A glass highlight over the top of the tile."""
    S = n * SS
    im, d = canvas(n)
    d.ellipse((-0.25 * S, -0.62 * S, 1.25 * S, 0.46 * S), fill=255)
    cov = done(im, n, blur=n * 0.01) * vgrad(n, (255, 255, 255), (60, 60, 60), (0.0, 0.46))[..., 0]
    return [((255, 255, 255), cov * 0.32, "over")]


def moon(n):
    S = n * SS
    cx, cy, r = 0.27, 0.27, 0.11
    im, d = canvas(n)
    d.ellipse(((cx - r) * S, (cy - r) * S, (cx + r) * S, (cy + r) * S), fill=255)
    d.ellipse(((cx - r + 0.05) * S, (cy - r - 0.03) * S, (cx + r + 0.05) * S, (cy + r - 0.03) * S), fill=0)
    m = done(im, n)
    return [((255, 250, 225), done(Image.fromarray((m * 255).astype(np.uint8)).resize((n * SS, n * SS)), n, blur=n * 0.03) * 0.5, "add"),
            ((250, 246, 230), m, "over")]


def rings(n):
    S = n * SS
    cx, cy = 0.3, 0.27
    im, d = canvas(n)
    for i, rr in enumerate([0.08, 0.18, 0.3, 0.44, 0.6]):
        w = max(1, int(S * 0.012 * (1 - i * 0.12)))
        d.ellipse(((cx - rr) * S, (cy - rr) * S, (cx + rr) * S, (cy + rr) * S), outline=int(255 * (0.95 - i * 0.15)), width=w)
    return [((140, 235, 242), done(im, n, blur=n * 0.003) * 0.55, "add")]


def win95_bar(n, margin):
    S = n * SS
    m = margin / n
    im, d = canvas(n)
    d.rectangle(((m + 0.035) * S, (m + 0.035) * S, (1 - m - 0.035) * S, (m + 0.035 + 0.13) * S), fill=255)
    bar = done(im, n)
    im, d = canvas(n)
    bw = 0.075
    for k in range(3):
        x1 = 1 - m - 0.05 - k * (bw + 0.012)
        d.rectangle(((x1 - bw) * S, (m + 0.055) * S, x1 * S, (m + 0.055 + 0.09) * S), fill=255)
    btn = done(im, n)
    return [(np.broadcast_to(np.concatenate([np.linspace(0, 16 / 255, n)[None, :, None],
                                             np.linspace(0, 132 / 255, n)[None, :, None],
                                             np.linspace(128 / 255, 208 / 255, n)[None, :, None]], -1), (n, n, 3)).copy(),
             bar, "over"),
            ((192, 192, 192), btn, "over")]


def palm(n, x0=0.83, base=1.0, h=0.52):
    """A palm's silhouette: a leaning trunk and drooping fronds."""
    S = n * SS
    im, d = canvas(n)
    top = (x0 - 0.06, base - h)
    pts_l, pts_r = [], []
    for i in range(21):
        t = i / 20
        x = x0 + (top[0] - x0) * t + math.sin(t * math.pi) * 0.025
        y = base + (top[1] - base) * t
        w = 0.022 * (1 - t) + 0.01
        pts_l.append(((x - w) * S, y * S))
        pts_r.append(((x + w) * S, y * S))
    d.polygon(pts_l + pts_r[::-1], fill=255)
    cx, cy = top
    for ang, ln in [(-170, 0.2), (-140, 0.22), (-100, 0.16), (-60, 0.2), (-25, 0.22), (10, 0.18), (190, 0.16)]:
        a = math.radians(ang)
        poly = []
        for i in range(13):
            t = i / 12
            x = cx + math.cos(a) * ln * t
            y = cy + math.sin(a) * ln * t + 0.12 * ln * t * t * 2.2
            poly.append((x, y, 0.03 * math.sin(math.pi * min(1, t * 1.15))))
        left = [((x + math.sin(a) * w) * S, (y - math.cos(a) * w) * S) for x, y, w in poly]
        right = [((x - math.sin(a) * w) * S, (y + math.cos(a) * w) * S) for x, y, w in poly]
        d.polygon(left + right[::-1], fill=255)
    return done(im, n)


def striped_disc(n, cx, cy, r):
    S = n * SS
    im, d = canvas(n)
    d.ellipse(((cx - r) * S, (cy - r) * S, (cx + r) * S, (cy + r) * S), fill=255)
    y = cy + r * 0.05
    k = 0
    while y < cy + r:
        h = r * (0.06 + 0.03 * k)
        d.rectangle((0, y * S, S, (y + h) * S), fill=0)
        y += h + r * 0.12
        k += 1
    return done(im, n)


def mall_day(n):
    sun = striped_disc(n, 0.64, 0.38, 0.26)
    return [(vgrad(n, (255, 240, 150), (255, 96, 170), (0.12, 0.64)), sun * 0.95, "over"),
            ((120, 60, 150), palm(n) * 0.55, "over")]


def mall_night(n):
    S = n * SS
    cx, cy, r = 0.64, 0.36, 0.22
    im, d = canvas(n)
    d.ellipse(((cx - r) * S, (cy - r) * S, (cx + r) * S, (cy + r) * S), fill=255)
    m = done(im, n)
    stars = canvas(n)
    im2, d2 = stars
    for x, y, rr in [(0.18, 0.2, 0.008), (0.3, 0.12, 0.005), (0.12, 0.42, 0.006), (0.4, 0.3, 0.004), (0.9, 0.14, 0.006)]:
        d2.ellipse(((x - rr) * S, (y - rr) * S, (x + rr) * S, (y + rr) * S), fill=255)
    return [((255, 200, 230), done(im, n, blur=n * 0.05) * 0.45, "add"),
            (vgrad(n, (255, 236, 250), (196, 170, 255), (cy - r, cy + r)), m * 0.9, "over"),
            ((255, 255, 255), done(im2, n) * 0.9, "add"),
            ((10, 6, 24), palm(n) * 0.85, "over")]


# ------------------------------------------------------------------ themes

THEMES = {
    "pastel": dict(
        tile=lambda n: texture("marble-day.jpg", n, (0.5, 0.5, 0.6), mono=((236, 120, 190), (250, 214, 240)))
        * 0.55 + vgrad(n, (255, 150, 200), (140, 110, 230)) * 0.45,
        motifs=[mall_day],
        p=dict(ink=(255, 255, 255), main=(95, 245, 216), second=(72, 28, 160), rim=(255, 236, 248),
               halo=(255, 122, 184), dark=True)),
    "pastel-night": dict(
        tile=lambda n: texture("marble-night.jpg", n, (0.5, 0.5, 0.6), mono=((20, 10, 44), (70, 48, 130)))
        * 0.6 + vgrad(n, (60, 34, 110), (14, 8, 34)) * 0.4,
        motifs=[mall_night],
        p=dict(ink=(255, 255, 255), main=(120, 255, 226), second=(255, 92, 184), rim=(196, 170, 255),
               halo=(179, 156, 255), dark=True)),
    "solar": dict(
        tile=lambda n: radial(n, 0.68, 0.3, 1.0, [(0, (190, 70, 10)), (0.45, (80, 20, 4)), (1.0, (14, 4, 2))]),
        motifs=[sun_rays],
        p=dict(ink=(255, 246, 228), main=(255, 196, 70), second=(255, 66, 40), rim=(255, 170, 90),
               halo=(255, 120, 30), dark=True)),
    "abyss": dict(
        tile=lambda n: vgrad(n, (18, 30, 78), (2, 3, 10)),
        motifs=[abyss],
        p=dict(ink=(226, 240, 255), main=(56, 240, 255), second=(255, 56, 172), rim=(90, 200, 255),
               halo=(56, 240, 255), dark=True)),
    "sunset": dict(
        tile=lambda n: vgrad(n, (34, 6, 62), (190, 40, 120), (0.0, 0.66)),
        motifs=[synth_sun],
        p=dict(ink=(255, 255, 255), main=(70, 236, 255), second=(255, 40, 150), rim=(255, 140, 210),
               halo=(255, 60, 160), dark=True)),
    "studio": dict(
        tile=lambda n: vgrad(n, (52, 52, 55), (30, 30, 32)),
        motifs=[],
        p=dict(ink=(236, 236, 236), main=(46, 204, 142), second=(232, 196, 64), rim=(96, 96, 100),
               halo=(0, 0, 0), dark=True, glow=0.18, halo_k=0.0)),
    "analog": dict(
        tile=lambda n: texture("walnut.jpg", n, (0.5, 0.5, 0.7), 0.62),
        motifs=[vu],
        p=dict(ink=(240, 232, 214), main=(255, 181, 71), second=(255, 96, 54), rim=(214, 170, 96),
               halo=(120, 70, 30), dark=True, glow=0.35)),
    "aero": dict(
        tile=lambda n: texture("moonlight.jpg", n, (0.5, 0.45, 1.0), 0.85),
        motifs=[moon, sheen],
        p=dict(ink=(255, 255, 255), main=(79, 210, 255), second=(255, 150, 40), rim=(200, 236, 255),
               halo=(79, 210, 255), dark=True)),
    "prism": dict(
        tile=lambda n: texture("prism.jpg", n, (0.5, 0.5, 1.0), 0.6),
        motifs=[sheen],
        p=dict(ink=(255, 255, 255), main=(255, 70, 110), second=(60, 150, 255), rim="rainbow",
               halo=(160, 120, 255), dark=True)),
    "desktop95": dict(
        shape="square",
        tile=lambda n: vgrad(n, (192, 192, 192), (192, 192, 192)),
        motifs=["win95_bar"],
        p=dict(ink=(0, 0, 0), main=(0, 0, 128), second=(0, 128, 128), rim=None,
               halo=(0, 0, 0), dark=False, glow=0.0, halo_k=0.0)),
    "phosphor": dict(
        tile=lambda n: radial(n, 0.5, 0.5, 0.75, [(0, (16, 44, 20)), (1.0, (2, 7, 3))]),
        motifs=[],
        scanlines=True,
        p=dict(ink=(200, 255, 214), main=(141, 255, 170), second=(60, 190, 100), rim=(60, 140, 80),
               halo=(80, 255, 120), dark=True, glow=0.8)),
    "undercurrent": dict(
        tile=lambda n: texture("water.jpg", n, (0.5, 0.5, 0.8), mono=((4, 14, 46), (40, 130, 180))),
        motifs=[rings],
        p=dict(ink=(232, 244, 245), main=(76, 210, 226), second=(216, 232, 74), rim=(150, 230, 238),
               halo=(76, 210, 226), dark=True)),
}


def rainbow_rim(n):
    yy, xx = np.mgrid[0:n, 0:n].astype(np.float32)
    h = (np.arctan2(yy - n / 2, xx - n / 2) / (2 * math.pi)) % 1.0
    rgb = np.stack([np.clip(np.abs(h * 6 - 3) - 1, 0, 1),
                    np.clip(2 - np.abs(h * 6 - 2), 0, 1),
                    np.clip(2 - np.abs(h * 6 - 4), 0, 1)], -1)
    return 0.35 + 0.65 * rgb


def bevel(n, margin):
    """The Win95 raised edge: white and light grey above and left, dark grey
    and black below and right, two pixels each at 256 (one below 64)."""
    t = max(1, round(n / 128))
    a0, a1 = margin, n - margin
    out = np.zeros((n, n, 4), np.float32)

    def edge(x0, y0, x1, y1, c):
        out[y0:y1, x0:x1, :3] = np.array(c, np.float32) / 255
        out[y0:y1, x0:x1, 3] = 1

    # outer: light top/left, black bottom/right; inner: white / dark grey
    edge(a0, a0, a1, a0 + t, (223, 223, 223))
    edge(a0, a0, a0 + t, a1, (223, 223, 223))
    edge(a0, a1 - t, a1, a1, (0, 0, 0))
    edge(a1 - t, a0, a1, a1, (0, 0, 0))
    edge(a0 + t, a0 + t, a1 - t, a0 + 2 * t, (255, 255, 255))
    edge(a0 + t, a0 + t, a0 + 2 * t, a1 - t, (255, 255, 255))
    edge(a0 + t, a1 - 2 * t, a1 - t, a1 - t, (128, 128, 128))
    edge(a1 - 2 * t, a0 + t, a1 - t, a1 - t, (128, 128, 128))
    return out


def icon(name, n):
    spec = THEMES[name]
    m, f = load(n)
    p = spec["p"]
    small = n < 40
    if spec.get("shape") == "square":
        tile_a, margin = square_tile(n)
    else:
        tile_a, margin = m[..., 3], 0
    tile = spec["tile"](n)
    if small:
        # The tile's average colour along a gentle gradient: no texture.
        mean = tile.reshape(-1, 3).mean(0)
        tile = np.broadcast_to(mean[None, None, :] * np.linspace(1.12, 0.85, n)[:, None, None], (n, n, 3)).copy()
    glow_k = p.get("glow", 0.55 if p["dark"] else 0.25)
    tile = tile + (col(p["main"]) - tile) * (f[..., 0:1] * glow_k)
    tile = tile + (col(p["second"]) - tile) * (f[..., 1:2] * glow_k)
    if not small:
        for motif in spec["motifs"]:
            layers = win95_bar(n, margin) if motif == "win95_bar" else motif(n)
            for c, cov, mode in layers:
                c = col(c) if isinstance(c, tuple) else c
                if mode == "add":
                    tile = tile + c * cov[..., None]
                else:
                    tile = tile + (c - tile) * cov[..., None]
    if spec.get("scanlines") and n >= 32:
        period = max(2, round(n / 64))
        lines = (np.arange(n) % period == period - 1).astype(np.float32)[:, None, None]
        tile = tile * (1 - 0.35 * lines)
        yy, xx = np.mgrid[0:n, 0:n].astype(np.float32) / n - 0.5
        tile = tile * (1 - 0.6 * (xx ** 2 + yy ** 2))[..., None]
    if p["rim"] == "rainbow":
        tile = tile + (rainbow_rim(n) - tile) * (f[..., 2:3] * 0.8)
    elif p["rim"] is not None:
        tile = tile + (col(p["rim"]) - tile) * (f[..., 2:3] * 0.6)
    tile = np.clip(tile, 0, 1)

    rgb = np.zeros((n, n, 3), np.float32)
    a = np.zeros((n, n, 1), np.float32)

    def over(c, cov):
        nonlocal rgb, a
        cov = cov[..., None] if cov.ndim == 2 else cov
        c = col(c) if isinstance(c, tuple) else c
        rgb = c * cov + rgb * (1 - cov)
        a = cov + a * (1 - cov)

    halo_k = p.get("halo_k", 0.6 if p["dark"] else 0.35)
    if halo_k > 0:
        over(p["halo"], f[..., 3] * halo_k)
    over(tile, tile_a)
    if spec.get("shape") == "square":
        b = bevel(n, margin)
        over(b[..., :3], b[..., 3])
    over(p["second"], m[..., 1])
    over(p["main"], m[..., 0])
    over(p["ink"], m[..., 2])
    out = np.where(a > 0, rgb / np.maximum(a, 1e-6), 0)
    img = np.concatenate([out, a], -1)
    return Image.fromarray(np.clip(np.round(img * 255), 0, 255).astype(np.uint8), "RGBA")


def main():
    preview = sys.argv[1] if len(sys.argv) > 1 else os.path.join(HERE, "preview")
    os.makedirs(preview, exist_ok=True)
    rows = []
    for name in THEMES:
        icons = {}
        for n in SIZES:
            icons[n] = icon(name, n)
            icons[n].save(os.path.join(HERE, "pictures", "%s-%d.png" % (name, n)), optimize=True)
        rows.append((name, icons))
    sys.path.insert(0, HERE)
    import make_icon
    make_icon.sheet(rows, os.path.join(preview, "icon-theme-pictures.png"))
    print("ok", preview)


if __name__ == "__main__":
    main()
