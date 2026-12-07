# Draws the example pictures of a fresh home: landscapes made of gradients and ridges (own
# drawings, deterministic). Usage: make_seed.py <out dir>
import math, sys, random
from PIL import Image, ImageDraw, ImageFilter

def lerp(a, b, t): return tuple(round(a[i] + (b[i] - a[i]) * t) for i in range(3))
def hexc(h): return tuple(int(h[i:i+2], 16) for i in (1, 3, 5))

def gradient(w, h, top, low):
    col = Image.new("RGB", (1, h))
    col.putdata([lerp(top, low, y / max(1, h - 1)) for y in range(h)])
    return col.resize((w, h), Image.NEAREST)

def ridge(w, base, amp, seed, rough):
    rnd = random.Random(seed)
    ph = [(rnd.uniform(0, 6.283), rnd.uniform(0.6, 1.4)) for _ in range(6)]
    pts = []
    step = max(2, w // 400)
    for x in range(0, w + step, step):
        t = x / w
        y = 0.0
        for k, (p, a) in enumerate(ph):
            y += a * math.sin(p + t * 6.283 * (k + 1) * rough) / (k + 1)
        pts.append((x, base - amp * (0.5 + 0.5 * y / 1.6)))
    return pts

def scene(w, h, pal, horizon, seed, sun=None):
    sky_top, sky_low, far, mid, near, lake_top, lake_low = [hexc(c) for c in pal]
    y0 = round(h * horizon)
    img = Image.new("RGB", (w, h))
    img.paste(gradient(w, y0, sky_top, sky_low), (0, 0))
    d = ImageDraw.Draw(img, "RGBA")
    if sun:
        sx, sy, sr = round(w * sun[0]), round(y0 * sun[1]), round(min(w, h) * sun[2])
        for i in range(24, 0, -1):
            r = sr * (1 + i * 0.22)
            d.ellipse((sx - r, sy - r, sx + r, sy + r), fill=(255, 236, 200, 7))
        d.ellipse((sx - sr, sy - sr, sx + sr, sy + sr), fill=(255, 244, 222, 255))
    layers = [(far, 0.62, 1.0, seed), (mid, 0.42, 1.7, seed + 7), (near, 0.24, 2.6, seed + 19)]
    land = Image.new("RGBA", (w, y0), (0, 0, 0, 0))
    ld = ImageDraw.Draw(land)
    for colour, amp, rough, s in layers:
        pts = ridge(w, y0, y0 * amp, s, rough)
        ld.polygon(pts + [(w, y0), (0, y0)], fill=colour + (255,))
    img.paste(land, (0, 0), land)
    img.paste(gradient(w, h - y0, lake_top, lake_low), (0, y0))
    mirror = land.transpose(Image.FLIP_TOP_BOTTOM).resize((w, max(1, h - y0)))
    mirror.putalpha(mirror.getchannel("A").point(lambda a: a * 70 // 255))
    img.paste(mirror, (0, y0), mirror)
    d = ImageDraw.Draw(img, "RGBA")
    rnd = random.Random(seed + 101)
    for _ in range(90):
        y = rnd.uniform(y0 + (h - y0) * 0.04, h)
        x = rnd.uniform(0, w)
        ln = rnd.uniform(w * 0.02, w * 0.12) * (0.4 + (y - y0) / (h - y0))
        d.line((x, y, x + ln, y), fill=(255, 255, 255, 18), width=max(1, h // 700))
    return img.filter(ImageFilter.GaussianBlur(max(0.6, w / 2400)))

def mark(size):
    # A sign with a transparent ground: three overlapping discs (proof of alpha in the viewer).
    big = size * 4
    img = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    d = ImageDraw.Draw(img, "RGBA")
    r = big * 0.27
    for (cx, cy, col) in [(0.38, 0.40, (45, 212, 191, 215)), (0.62, 0.40, (96, 165, 250, 215)), (0.50, 0.62, (244, 114, 182, 215))]:
        layer = Image.new("RGBA", (big, big), (0, 0, 0, 0))
        ImageDraw.Draw(layer).ellipse((big * cx - r, big * cy - r, big * cx + r, big * cy + r), fill=col)
        img = Image.alpha_composite(img, layer)
    return img.resize((size, size), Image.LANCZOS)

out = sys.argv[1]
day = ["#8fb8de", "#dfe9f2", "#93a3b8", "#5d6f86", "#33404f", "#2a9db0", "#1b5f73"]
dusk = ["#3b3a6b", "#f4a46a", "#8a5a72", "#5a3a52", "#2b2236", "#e8916a", "#3a2a40"]
alp = ["#3f78c0", "#b9d3ee", "#c9d3df", "#7b8797", "#3b5e3a", "#3d7fa8", "#1f3f5c"]
scene(1600, 1067, day, 0.58, 3).save(f"{out}/Bergsee.jpg", quality=82, optimize=True)
scene(1067, 1600, alp, 0.70, 11).save(f"{out}/Gipfel.jpg", quality=82, optimize=True)
scene(6000, 4000, dusk, 0.62, 23, sun=(0.68, 0.74, 0.035)).save(f"{out}/Abendsee.jpg", quality=72, optimize=True)
mark(512).save(f"{out}/Zeichen.png", optimize=True)
