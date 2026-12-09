#!/usr/bin/env python3
"""Vixen Studio app icon generator (Studio-only, STUDIO.md).

Redraws the Vixen Lights mark (white reindeer on a red/green/blue disc) at high resolution
and adds the Studio upgrades: midnight background, luminous segments, a glowing RGB light ring.

    python3 studio/branding/make_icon.py <vanilla AppIcon.icns> <out-dir>

Writes into <out-dir>: StudioAppIcon-1024.png (the master), StudioAppIcon.icns (all ten iconset sizes),
StudioLogo.png (transparent mark, 680 px) and StudioWebLogo.png (the mark at 256 px for the web page).
The shipped copies live in app/Resources (StudioAppIcon.icns, images/StudioLogo.png, images/StudioWebLogo.png);
regenerate into a scratch folder and copy them there (only the master stays in studio/branding).
Needs Pillow and numpy. The shapes are traced from vanilla's icon so the mark stays Vixen's.
"""
import math, os, subprocess, sys, tempfile
import numpy as np
from PIL import Image, ImageFilter

S = 4                      # supersampling
N = 1024 * S
SRC_C, SRC_R = (506, 468), 265   # disc in vanilla's 1024 icon
EYE, EYE_AXES, EYE_DEG = (388.2, 510.5), (13.0, 4.0), -47   # eye in vanilla's icon (centre, half-axes, slant)
C, R = (512, 500), 262           # disc in the Studio icon
RING_R, RING_W = 300, 13

def f(img):  return np.asarray(img, dtype=np.float32) / 255.0
def im(a):   return Image.fromarray((np.clip(a, 0, 1) * 255).astype(np.uint8))
def blur(a, r): return f(im(a).filter(ImageFilter.GaussianBlur(r)))

def source_masks(icns):
    with tempfile.TemporaryDirectory() as d:
        subprocess.run(["iconutil", "-c", "iconset", icns, "-o", d + "/i.iconset"], check=True)
        a = np.asarray(Image.open(d + "/i.iconset/icon_512x512@2x.png").convert("RGB")).astype(int)
    r, g, b = a[..., 0], a[..., 1], a[..., 2]
    mx, mn = a.max(-1), a.min(-1)
    sat = mx - mn > 50
    white = (mn > 165) & ~sat
    reds  = sat & (r >= g) & (r >= b)
    greens = sat & (g > r) & (g >= b)
    blues = sat & (b > r) & (b > g)
    yy, xx = np.mgrid[0:1024, 0:1024]
    inside = (xx - SRC_C[0]) ** 2 + (yy - SRC_C[1]) ** 2 < (SRC_R * 0.97) ** 2
    dark = (mx < 140) & inside
    # The eye is redrawn as an ellipse; fill its pixels so the silhouette has no hole.
    white = (white | (dark & ((xx - EYE[0]) ** 2 + (yy - EYE[1]) ** 2 < 16 ** 2))) & inside
    reds = reds & (yy < SRC_C[1] + SRC_R * 0.55)    # keep red out of the gap under the neck
    # Continue every shape past the disc edge along its radius, so the silhouette and the
    # segments run cleanly to the edge after smoothing instead of rounding off short of it.
    dx, dy = xx - SRC_C[0], yy - SRC_C[1]
    d = np.maximum(np.hypot(dx, dy), 1e-6)
    out_band = d > SRC_R * 0.93
    sx = np.clip(np.round(SRC_C[0] + dx / d * SRC_R * 0.93), 0, 1023).astype(int)
    sy = np.clip(np.round(SRC_C[1] + dy / d * SRC_R * 0.93), 0, 1023).astype(int)
    def extend(m):
        return np.where(out_band, m[sy, sx], m)
    return {k: extend(v).astype(np.float32) for k, v in
            dict(white=white, red=reds, green=greens, blue=blues).items()}

def to_target(mask, smooth):
    """Move a 1024 source mask onto the Studio disc at N px, smoothed and thresholded."""
    k = R / SRC_R
    img = im(mask).filter(ImageFilter.GaussianBlur(smooth))
    size = int(round(1024 * k * S))
    img = img.resize((size, size), Image.BICUBIC)
    out = Image.new("L", (N, N), 0)
    ox = int(round((C[0] - SRC_C[0] * k) * S)); oy = int(round((C[1] - SRC_C[1] * k) * S))
    out.paste(img, (ox, oy))
    return f(out)

def sharp(a, edge=0.5, soft=0.04):
    return np.clip((a - edge) / soft + 0.5, 0, 1)

def main(icns, outdir):
    src = source_masks(icns)
    yy, xx = np.mgrid[0:N, 0:N].astype(np.float32) / S
    dx, dy = xx - C[0], yy - C[1]
    dist = np.hypot(dx, dy)
    disc = np.clip((R - dist) * S, 0, 1)

    # Segment regions: heavy blur extends each colour under the deer, argmax picks one.
    reg = np.stack([to_target(src[c], 14) for c in ("red", "green", "blue")])
    lab = reg.argmax(0)
    # Where no colour reaches (under the neck), split between blue and green, never red.
    far_g, far_b = to_target(src["green"], 60), to_target(src["blue"], 60)
    lab = np.where(reg.sum(0) < 0.05, np.where(far_g > far_b, 1, 2), lab)
    cols = {0: ((1.00, 0.27, 0.27), (0.62, 0.04, 0.09)),
            1: ((0.30, 0.86, 0.42), (0.04, 0.45, 0.20)),
            2: ((0.28, 0.62, 1.00), (0.03, 0.22, 0.58))}
    # Lit from the upper left and from within: bright core falling to a deep rim.
    lx, ly = C[0] - R * 0.35, C[1] - R * 0.45
    t = np.clip(np.hypot(xx - lx, yy - ly) / (R * 1.55), 0, 1) ** 1.1
    rgb = np.zeros((N, N, 3), np.float32)
    for i, (hi, lo) in cols.items():
        m = (lab == i)[..., None]
        g = np.array(hi) * (1 - t[..., None]) + np.array(lo) * t[..., None]
        rgb = np.where(m, g, rgb)
    # Soften the seams between segments slightly.
    rgb = np.stack([blur(rgb[..., k], 1.5 * S) for k in range(3)], -1)

    # Deer silhouette, crisp edges, faint cool gradient, soft shadow on the disc.
    deer = sharp(to_target(src["white"], 4.5), 0.5, 0.06) * disc
    k = R / SRC_R
    ex, ey = C[0] + (EYE[0] - SRC_C[0]) * k, C[1] + (EYE[1] - SRC_C[1]) * k
    th = math.radians(EYE_DEG)
    u = ((xx - ex) * math.cos(th) + (yy - ey) * math.sin(th)) / (EYE_AXES[0] * k)
    w = (-(xx - ex) * math.sin(th) + (yy - ey) * math.cos(th)) / (EYE_AXES[1] * k)
    eye = np.clip((1 - np.hypot(u, w)) * EYE_AXES[1] * k * S, 0, 1) * deer
    shadow = blur(np.roll(np.roll(deer, 5 * S, 0), 2 * S, 1), 7 * S) * disc
    rgb *= (1 - 0.38 * shadow)[..., None]
    dg = np.clip((yy - (C[1] - R)) / (2 * R), 0, 1)[..., None]
    deer_col = np.array((1.0, 1.0, 1.0)) * (1 - dg) + np.array((0.86, 0.90, 0.96)) * dg
    rgb = rgb * (1 - deer[..., None]) + deer_col * deer[..., None]
    rgb = rgb * (1 - eye[..., None]) + np.array((0.10, 0.12, 0.20)) * eye[..., None]
    # Subtle glassy rim shading on the disc edge.
    rim = np.clip((dist - (R - 22)) / 22, 0, 1) ** 2
    rgb *= (1 - 0.25 * rim)[..., None]

    # RGB light ring (conic red -> green -> blue) with glow.
    ang = (np.arctan2(dy, dx) + math.pi / 2) % (2 * math.pi) / (2 * math.pi)
    stops = [(0.0, (1.0, 0.25, 0.28)), (1 / 3, (0.25, 0.95, 0.45)),
             (2 / 3, (0.30, 0.60, 1.00)), (1.0, (1.0, 0.25, 0.28))]
    ring_col = np.zeros((N, N, 3), np.float32)
    for (a0, c0), (a1, c1) in zip(stops, stops[1:]):
        m = ((ang >= a0) & (ang < a1))[..., None]
        u = ((ang - a0) / (a1 - a0))[..., None]
        ring_col = np.where(m, np.array(c0) * (1 - u) + np.array(c1) * u, ring_col)
    ring = np.clip((RING_W / 2 - np.abs(dist - RING_R)) * S, 0, 1)
    core = np.clip((RING_W / 5 - np.abs(dist - RING_R)) * S / 2, 0, 1)
    glow = blur(ring, 16 * S)
    glow_in = blur(disc, 18 * S) * (1 - disc)   # disc light spilling outward

    # Background squircle: midnight gradient.
    size, off, rad = 824, 100, 185
    bg = Image.new("L", (N, N), 0)
    from PIL import ImageDraw
    ImageDraw.Draw(bg).rounded_rectangle([off * S, off * S, (off + size) * S - 1, (off + size) * S - 1],
                                         radius=rad * S, fill=255)
    bgm = f(bg)
    v = np.clip((yy - off) / size, 0, 1)[..., None]
    bgc = np.array((0.11, 0.15, 0.29)) * (1 - v) + np.array((0.03, 0.04, 0.10)) * v
    vign = np.clip(np.hypot(xx - 512, yy - 470) / 560, 0, 1)[..., None]
    bgc = bgc * (1 - 0.35 * vign ** 2)

    out = bgc.copy()
    out = out + ring_col * (glow[..., None] * 0.9) + np.array((0.6, 0.65, 1.0)) * (glow_in[..., None] * 0.10)
    out = out * (1 - ring[..., None]) + ring_col * ring[..., None]
    out = out + (1 - out) * (core[..., None] * 0.65)           # hot white core of the ring
    out = out * (1 - disc[..., None]) + rgb * disc[..., None]
    # Top edge highlight on the squircle.
    out = np.clip(out, 0, 1)

    shadow_bg = blur(np.roll(bgm, 12 * S, 0), 14 * S) * 0.45
    alpha = np.clip(bgm + shadow_bg * (1 - bgm), 0, 1)
    rgb_out = out * bgm[..., None]          # premultiplied; shadow is black
    a8 = alpha
    color = np.where(a8[..., None] > 0, rgb_out / np.maximum(a8[..., None], 1e-6), 0)
    icon = Image.fromarray(np.dstack([(np.clip(color, 0, 1) * 255), a8 * 255]).astype(np.uint8), "RGBA")
    os.makedirs(outdir, exist_ok=True)
    icon.resize((1024, 1024), Image.LANCZOS).save(os.path.join(outdir, "StudioAppIcon-1024.png"))

    # Transparent mark (disc + ring) for the About/admin screens and the web page.
    ma = np.maximum(disc, ring)   # no glow: it reads as haze on light backgrounds
    lit = rgb * disc[..., None] + ring_col * (ring * (1 - disc))[..., None]
    lit = lit + (1 - lit) * (core * (1 - disc))[..., None] * 0.35
    mc = np.where(ma[..., None] > 0, lit / np.maximum(ma[..., None], 1e-6), 0)
    mark = Image.fromarray(np.dstack([np.clip(mc, 0, 1) * 255, ma * 255]).astype(np.uint8), "RGBA")
    box = [(C[0] - 340) * S, (C[1] - 340) * S, (C[0] + 340) * S, (C[1] + 340) * S]
    mark = mark.crop(box)
    mark.resize((680, 680), Image.LANCZOS).save(os.path.join(outdir, "StudioLogo.png"))
    mark.resize((256, 256), Image.LANCZOS).save(os.path.join(outdir, "StudioWebLogo.png"), optimize=True)
    write_icns(icon, os.path.join(outdir, "StudioAppIcon.icns"))

def write_icns(icon, path):
    """Every size macOS asks an app icon for, each downsampled from the supersampled master."""
    with tempfile.TemporaryDirectory() as d:
        iconset = os.path.join(d, "StudioAppIcon.iconset")
        os.makedirs(iconset)
        for pt in (16, 32, 128, 256, 512):
            for scale in (1, 2):
                px = pt * scale
                name = f"icon_{pt}x{pt}{'@2x' if scale == 2 else ''}.png"
                icon.resize((px, px), Image.LANCZOS).save(os.path.join(iconset, name))
        subprocess.run(["iconutil", "-c", "icns", iconset, "-o", path], check=True)

if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
