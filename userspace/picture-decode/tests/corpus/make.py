#!/usr/bin/env python3
# Copyright 2026 Open Nexus OS Contributors
# SPDX-License-Identifier: Apache-2.0
"""Writes the conformance corpus of picture-decode and its manifest.

Every PNG is encoded here from pixels this script knows (so the expected decode is ground
truth, cross-checked against an independent decoder where that one reads the variant); every
JPEG is encoded by the host's reference encoder and its expected decode is the host's reference
decoder's (integer transform, triangle chroma upsampling).

The manifest names, per file: width and height as shown, and the CRC-32 of the expected
premultiplied BGRA rows. `scaled.txt` names the reference decoder's output at a half, a quarter
and an eighth for the JPEG files (its reduced transforms give the mean of the full one's
samples). Run it from this directory when a variant is added:

    python3 -I make.py
    python3 -I make.py --bench <dir>     # the pictures `--example bench` reads

The cross-check prints a note where the independent decoder disagrees. Two are expected and
are that decoder's reading of `tRNS`, not the standard's: a transparent gray below 8 bits (it
compares the scaled sample with the unscaled key) and a 16-bit transparent colour (it compares
after the samples lost their low byte).

It is a developer's tool: the tests read the corpus, never this script.
"""
import io
import random
import struct
import subprocess
import sys
import zlib

from PIL import Image, ImageOps

OUT = "."
manifest = []
scaled = []


def premul(v, a):
    return (v * a + 127) // 255


def expect_bgra(rgba_rows):
    """rgba_rows: rows of (r, g, b, a) 8-bit tuples -> premultiplied BGRA bytes."""
    out = bytearray()
    for row in rgba_rows:
        for (r, g, b, a) in row:
            out += bytes((premul(b, a), premul(g, a), premul(r, a), a))
    return bytes(out)


def record(name, w, h, bgra):
    assert len(bgra) == w * h * 4, name
    manifest.append(f"{name} {w} {h} {zlib.crc32(bgra):08x}")


# ---------------------------------------------------------------- PNG

def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def paeth(a, b, c):
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    return b if pb <= pc else c


def filter_row(kind, cur, prev, unit):
    out = bytearray(len(cur))
    for i, v in enumerate(cur):
        left = cur[i - unit] if i >= unit else 0
        up = prev[i]
        ul = prev[i - unit] if i >= unit else 0
        pred = (0, left, up, (left + up) // 2, paeth(left, up, ul))[kind]
        out[i] = (v - pred) & 0xFF
    return bytes([kind]) + bytes(out)


def pack_row(samples, depth):
    """samples: flat list of sample values of `depth` bits -> bytes."""
    if depth == 8:
        return bytes(samples)
    if depth == 16:
        return b"".join(struct.pack(">H", s) for s in samples)
    out = bytearray((len(samples) * depth + 7) // 8)
    for i, s in enumerate(samples):
        bit = i * depth
        out[bit >> 3] |= s << (8 - depth - (bit & 7))
    return bytes(out)


ADAM7 = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)]


def png(name, w, h, color, depth, rows, plte=None, trns=None, interlace=False, level=6,
        strategy=zlib.Z_DEFAULT_STRATEGY, idat=None, filters=None):
    """rows: per row a flat list of samples (channels interleaved)."""
    channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[color]
    unit = max(1, channels * depth // 8)
    raw = bytearray()

    def emit(pass_rows):
        prev = None
        for y, samples in enumerate(pass_rows):
            cur = pack_row(samples, depth)
            if prev is None:
                prev = bytes(len(cur))
            kind = (y % 5) if filters is None else filters
            raw.extend(filter_row(kind, cur, prev, unit))
            prev = cur

    if interlace:
        for (x0, y0, dx, dy) in ADAM7:
            pass_rows = []
            for y in range(y0, h, dy):
                row = []
                for x in range(x0, w, dx):
                    row += rows[y][x * channels:(x + 1) * channels]
                if row:
                    pass_rows.append(row)
            emit(pass_rows)
    else:
        emit(rows)
    co = zlib.compressobj(level, zlib.DEFLATED, 15, 8, strategy)
    z = co.compress(bytes(raw)) + co.flush()
    body = chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, depth, color, 0, 0, 1 if interlace else 0))
    body += chunk(b"gAMA", struct.pack(">I", 45455))
    if plte is not None:
        body += chunk(b"PLTE", bytes(v for rgb in plte for v in rgb))
    if trns is not None:
        body += chunk(b"tRNS", trns)
    step = idat or len(z) or 1
    for at in range(0, len(z), step):
        body += chunk(b"IDAT", z[at:at + step])
    body += chunk(b"tEXt", b"Comment\x00corpus") + chunk(b"IEND", b"")
    data = b"\x89PNG\r\n\x1a\n" + body
    open(f"{OUT}/{name}", "wb").write(data)
    return data


def cross_check(name, data, rgba_rows):
    """The independent decoder must agree where it reads the variant at 8 bits."""
    try:
        im = Image.open(io.BytesIO(data))
        if im.mode in ("I;16", "I", "I;16B"):
            return
        flat = im.convert("RGBA").tobytes()
    except Exception as err:  # noqa: BLE001 - a variant the reference does not read
        print(f"  note: reference does not read {name}: {err}")
        return
    got = expect_bgra([[tuple(flat[i:i + 4]) for i in range(0, len(flat), 4)]])
    want = expect_bgra(rgba_rows)
    if got != want:
        bad = sum(1 for i in range(0, len(want), 4) if got[i:i + 4] != want[i:i + 4])
        print(f"  note: reference differs on {name}: {bad} of {len(want) // 4} pixels")


def scene(w, h, seed):
    """A deterministic test picture: gradients, edges and a little noise, as 16-bit RGBA."""
    rnd = random.Random(seed)
    rows = []
    for y in range(h):
        row = []
        for x in range(w):
            r = (x * 65535 // max(1, w - 1)) ^ (rnd.getrandbits(6) << 2)
            g = (y * 65535 // max(1, h - 1)) ^ (rnd.getrandbits(5) << 9)
            b = ((x * 7 + y * 13) * 977) & 0xFFFF
            a = 0xFFFF if (x // 5 + y // 3) % 4 else ((x * y * 331) & 0xFFFF)
            if (x - w // 2) ** 2 + (y - h // 2) ** 2 < (min(w, h) // 3) ** 2:
                r, g, b = b, r, g
            row.append((r, g, b, a))
        rows.append(row)
    return rows


def png_variants():
    w, h = 37, 23
    src = scene(w, h, 1)
    for interlace in (False, True):
        tag = "i" if interlace else "n"
        # Gray at every depth.
        for depth in (1, 2, 4, 8, 16):
            mx = (1 << depth) - 1
            rows = [[(px[0] * mx + 32767) // 65535 for px in row] for row in src]
            if depth == 16:
                rgba = [[(s >> 8, s >> 8, s >> 8, 255) for s in row] for row in rows]
            else:
                rgba = [[(s * 255 // mx,) * 3 + (255,) for s in row] for row in rows]
            name = f"gray{depth}{tag}.png"
            data = png(name, w, h, 0, depth, rows, interlace=interlace)
            cross_check(name, data, rgba)
            record(name, w, h, expect_bgra(rgba))
        # Gray with one transparent value.
        rows = [[px[0] >> 12 for px in row] for row in src]
        key = rows[3][3]
        rgba = [[(0, 0, 0, 0) if s == key else (s * 17,) * 3 + (255,) for s in row] for row in rows]
        name = f"gray4trns{tag}.png"
        data = png(name, w, h, 0, 4, rows, trns=struct.pack(">H", key), interlace=interlace)
        cross_check(name, data, rgba)
        record(name, w, h, expect_bgra(rgba))
        # RGB 8 and 16, with and without a transparent colour.
        for depth in (8, 16):
            sh = 16 - depth
            rows = [[v >> sh for px in row for v in px[:3]] for row in src]
            rgba = [[(px[0] >> 8, px[1] >> 8, px[2] >> 8, 255) for px in row] for row in src]
            name = f"rgb{depth}{tag}.png"
            data = png(name, w, h, 2, depth, rows, interlace=interlace)
            cross_check(name, data, rgba)
            record(name, w, h, expect_bgra(rgba))
            kr, kg, kb = (v >> sh for v in src[5][7][:3])
            fmt = ">HHH"
            rgba_t = []
            for row in src:
                out = []
                for px in row:
                    same = (px[0] >> sh, px[1] >> sh, px[2] >> sh) == (kr, kg, kb)
                    out.append((0, 0, 0, 0) if same else (px[0] >> 8, px[1] >> 8, px[2] >> 8, 255))
                rgba_t.append(out)
            name = f"rgb{depth}trns{tag}.png"
            data = png(name, w, h, 2, depth, rows, trns=struct.pack(fmt, kr, kg, kb), interlace=interlace)
            cross_check(name, data, rgba_t)
            record(name, w, h, expect_bgra(rgba_t))
        # Palette at every depth, the larger ones with alpha entries.
        for depth in (1, 2, 4, 8):
            n = 1 << depth
            rnd = random.Random(depth)
            plte = [(rnd.randrange(256), rnd.randrange(256), rnd.randrange(256)) for _ in range(n)]
            alphas = [rnd.randrange(256) for _ in range(n // 2)] if depth >= 2 else None
            rows = [[((px[0] >> 8) * 3 + (px[1] >> 8)) % n for px in row] for row in src]
            rgba = [[plte[i] + ((alphas[i] if alphas and i < len(alphas) else 255),) for i in row] for row in rows]
            name = f"pal{depth}{tag}.png"
            data = png(name, w, h, 3, depth, rows, plte=plte,
                       trns=bytes(alphas) if alphas else None, interlace=interlace)
            cross_check(name, data, rgba)
            record(name, w, h, expect_bgra(rgba))
        # Gray + alpha and RGBA, 8 and 16.
        for depth in (8, 16):
            sh = 16 - depth
            rows = [[v for px in row for v in (px[0] >> sh, px[3] >> sh)] for row in src]
            rgba = [[(px[0] >> 8,) * 3 + (px[3] >> 8,) for px in row] for row in src]
            name = f"ga{depth}{tag}.png"
            data = png(name, w, h, 4, depth, rows, interlace=interlace)
            cross_check(name, data, rgba)
            record(name, w, h, expect_bgra(rgba))
            rows = [[v >> sh for px in row for v in px] for row in src]
            rgba = [[tuple(v >> 8 for v in px) for px in row] for row in src]
            name = f"rgba{depth}{tag}.png"
            data = png(name, w, h, 6, depth, rows, interlace=interlace)
            cross_check(name, data, rgba)
            record(name, w, h, expect_bgra(rgba))
    # The inflater's paths: stored blocks, fixed codes, IDAT cut into crumbs, each filter alone,
    # and a picture whose matches reach across the window (rows repeat 80 lines apart).
    w, h = 120, 100
    base = scene(w, 80, 7)
    src = [base[y % 80] for y in range(h)]
    rows = [[(v >> 8) & 0xF0 for px in row for v in px[:3]] for row in src]
    rgba = [[tuple(rows[y][x * 3:x * 3 + 3]) + (255,) for x in range(w)] for y in range(h)]
    bgra = expect_bgra(rgba)
    for name, kw in (
        ("z_stored.png", dict(level=0)),
        ("z_fixed.png", dict(strategy=zlib.Z_FIXED)),
        ("z_fast.png", dict(level=1)),
        ("z_best.png", dict(level=9, filters=0)),
        ("z_crumbs.png", dict(level=9, idat=61)),
        ("z_huffman.png", dict(strategy=zlib.Z_HUFFMAN_ONLY, filters=4)),
        ("z_rle.png", dict(strategy=zlib.Z_RLE, filters=1)),
    ):
        data = png(name, w, h, 2, 8, rows, **kw)
        cross_check(name, data, rgba)
        record(name, w, h, bgra)
    # One pixel, and a picture narrower than an interlace step.
    for (pw, ph) in ((1, 1), (3, 9), (9, 2)):
        src = scene(pw, ph, pw * 10 + ph)
        rows = [[v >> 8 for px in row for v in px] for row in src]
        rgba = [[tuple(v >> 8 for v in px) for px in row] for row in src]
        for interlace in (False, True):
            name = f"tiny{pw}x{ph}{'i' if interlace else 'n'}.png"
            data = png(name, pw, ph, 6, 8, rows, interlace=interlace)
            cross_check(name, data, rgba)
            record(name, pw, ph, expect_bgra(rgba))


# ---------------------------------------------------------------- JPEG

def photo(w, h, seed):
    """A photo-like RGB picture: smooth gradients, hard edges, texture."""
    rnd = random.Random(seed)
    im = Image.new("RGB", (w, h))
    px = im.load()
    for y in range(h):
        for x in range(w):
            r = (x * 255 // max(1, w - 1) + rnd.randrange(-6, 7)) & 0xFF if w > 1 else 90
            g = 255 - (y * 255 // max(1, h - 1)) if h > 1 else 160
            b = (x * 3 + y * 5) & 0xFF
            if (x // 11 + y // 7) % 3 == 0:
                r, g, b = 255 - r, (g + 80) & 0xFF, b // 2
            if abs(x - w // 2) < 2 or abs(y - h // 3) < 1:
                r, g, b = 250, 20, 30
            px[x, y] = (max(0, min(255, r)), g, b)
    return im


def reference_rgb(data):
    im = Image.open(io.BytesIO(data))
    im.load()
    return im


def to_bgra(rgb_or_gray, channels):
    n = len(rgb_or_gray) // channels
    bgra = bytearray(n * 4)
    if channels == 1:
        bgra[0::4] = bgra[1::4] = bgra[2::4] = rgb_or_gray
    else:
        bgra[0::4] = rgb_or_gray[2::3]
        bgra[1::4] = rgb_or_gray[1::3]
        bgra[2::4] = rgb_or_gray[0::3]
    bgra[3::4] = b"\xff" * n
    return bytes(bgra)


def djpeg(data, denom):
    """The reference decoder's output at 1/denom: (width, height, BGRA)."""
    pnm = subprocess.run(["djpeg", "-scale", f"1/{denom}", "-pnm"], input=data,
                         capture_output=True, check=True).stdout
    kind, rest = pnm.split(b"\n", 1)
    size, rest = rest.split(b"\n", 1)
    _maxval, pixels = rest.split(b"\n", 1)
    w, h = (int(v) for v in size.split())
    return w, h, to_bgra(pixels, 1 if kind == b"P5" else 3)


def record_jpeg(name, data, shown=None):
    open(f"{OUT}/{name}", "wb").write(data)
    if shown is None:
        for denom in (2, 4, 8):
            w, h, bgra = djpeg(data, denom)
            scaled.append(f"{name} {denom} {w} {h} {zlib.crc32(bgra):08x}")
        w, h, bgra = djpeg(data, 1)
        assert bgra == to_bgra(reference_rgb(data).convert("RGB").tobytes(), 3), name
    im = shown if shown is not None else reference_rgb(data)
    rgb = im.convert("RGB")
    w, h = rgb.size
    flat = rgb.tobytes()
    bgra = bytearray(w * h * 4)
    bgra[0::4] = flat[2::3]
    bgra[1::4] = flat[1::3]
    bgra[2::4] = flat[0::3]
    bgra[3::4] = b"\xff" * (w * h)
    record(name, w, h, bytes(bgra))


def pil_jpeg(im, **kw):
    buf = io.BytesIO()
    im.save(buf, "JPEG", **kw)
    return buf.getvalue()


def cjpeg(im, *args):
    ppm = io.BytesIO()
    im.save(ppm, "PPM")
    return subprocess.run(["cjpeg", *args], input=ppm.getvalue(), capture_output=True, check=True).stdout


def exif_orientation(data, value):
    """Inserts an APP1 Exif segment that states the orientation, after SOI."""
    tiff = b"II*\x00\x08\x00\x00\x00" + struct.pack("<H", 1)
    tiff += struct.pack("<HHIHH", 0x0112, 3, 1, value, 0) + struct.pack("<I", 0)
    body = b"Exif\x00\x00" + tiff
    return data[:2] + b"\xff\xe1" + struct.pack(">H", len(body) + 2) + body + data[2:]


def jpeg_variants():
    sizes = [(1, 1), (7, 5), (8, 8), (16, 16), (17, 33), (37, 23), (64, 48), (131, 77)]
    for (w, h) in sizes:
        im = photo(w, h, w * 100 + h)
        for sub, tag in (("4:4:4", "444"), ("4:2:2", "422"), ("4:2:0", "420")):
            record_jpeg(f"b{tag}_{w}x{h}.jpg", pil_jpeg(im, quality=85, subsampling=sub))
        record_jpeg(f"b440_{w}x{h}.jpg", cjpeg(im, "-quality", "85", "-sample", "1x2"))
        record_jpeg(f"gray_{w}x{h}.jpg", pil_jpeg(im.convert("L"), quality=85))
    im = photo(131, 77, 3)
    for q in (5, 30, 75, 95, 100):
        record_jpeg(f"q{q}.jpg", pil_jpeg(im, quality=q, subsampling="4:2:0"))
    record_jpeg("optimized.jpg", pil_jpeg(im, quality=80, subsampling="4:2:0", optimize=True))
    for sub, tag in (("4:4:4", "444"), ("4:2:2", "422"), ("4:2:0", "420")):
        record_jpeg(f"p{tag}.jpg", pil_jpeg(im, quality=85, subsampling=sub, progressive=True))
        record_jpeg(f"p{tag}_small.jpg", pil_jpeg(photo(17, 33, 9), quality=85, subsampling=sub, progressive=True))
    record_jpeg("pgray.jpg", pil_jpeg(im.convert("L"), quality=85, progressive=True))
    record_jpeg("p440.jpg", cjpeg(im, "-quality", "85", "-sample", "1x2", "-progressive"))
    # Restart intervals: per row of blocks and per few blocks, baseline and progressive.
    record_jpeg("rst_rows.jpg", cjpeg(im, "-quality", "85", "-restart", "1"))
    record_jpeg("rst_blocks.jpg", cjpeg(im, "-quality", "85", "-restart", "3B"))
    record_jpeg("rst_prog.jpg", cjpeg(im, "-quality", "85", "-restart", "2B", "-progressive"))
    record_jpeg("rst_444.jpg", cjpeg(im, "-quality", "85", "-restart", "5B", "-sample", "1x1"))
    # A sequential file whose components come in separate scans.
    scans = "0: 0-63, 0, 0;\n1: 0-63, 0, 0;\n2: 0-63, 0, 0;\n"
    open("/tmp/picture-corpus-scans.txt", "w").write(scans)
    record_jpeg("b_scans.jpg", cjpeg(im, "-quality", "85", "-scans", "/tmp/picture-corpus-scans.txt"))
    # Narrow pictures: the triangle filter needs more than two samples a row.
    for (w, h) in ((2, 2), (3, 5), (4, 4), (5, 3), (6, 9), (9, 1), (1, 9)):
        tiny = photo(w, h, w * 31 + h)
        for sub, tag in (("4:2:2", "422"), ("4:2:0", "420")):
            record_jpeg(f"n{tag}_{w}x{h}.jpg", pil_jpeg(tiny, quality=90, subsampling=sub))
        record_jpeg(f"n440_{w}x{h}.jpg", cjpeg(tiny, "-quality", "90", "-sample", "1x2"))
    # Pictures of several batches of rows, and wider than a band.
    big = photo(300, 620, 77)
    record_jpeg("big420.jpg", pil_jpeg(big, quality=80, subsampling="4:2:0"))
    record_jpeg("big422p.jpg", pil_jpeg(big, quality=80, subsampling="4:2:2", progressive=True))
    record_jpeg("big444r.jpg", cjpeg(big, "-quality", "80", "-sample", "1x1", "-restart", "7"))
    record_jpeg("big440.jpg", cjpeg(big, "-quality", "80", "-sample", "1x2"))
    record_jpeg("biggray.jpg", pil_jpeg(big.convert("L"), quality=80))
    wide = photo(700, 90, 78)
    record_jpeg("wide420.jpg", pil_jpeg(wide, quality=80, subsampling="4:2:0"))
    record_jpeg("wide420p.jpg", pil_jpeg(wide, quality=80, subsampling="4:2:0", progressive=True))
    # Red, green and blue as the components; tables of 16 bits; a luma sampled below the chroma.
    record_jpeg("rgb.jpg", cjpeg(im, "-quality", "90", "-rgb"))
    record_jpeg("q2.jpg", cjpeg(im, "-quality", "2"))
    record_jpeg("luma_low.jpg", cjpeg(im, "-quality", "85", "-sample", "1x1,2x2,2x2"))
    record_jpeg("chroma_high.jpg", cjpeg(im, "-quality", "85", "-sample", "2x2,2x1,2x1"))
    record_jpeg("arith_free_opt.jpg", cjpeg(im, "-quality", "85", "-optimize", "-progressive"))
    # The orientations a camera writes.
    base = pil_jpeg(photo(40, 24, 5), quality=90, subsampling="4:2:0")
    for value in range(1, 9):
        data = exif_orientation(base, value)
        shown = ImageOps.exif_transpose(reference_rgb(data))
        record_jpeg(f"exif{value}.jpg", data, shown=shown)


def refused():
    """Files a decoder must refuse, where no edit of a corpus file makes one."""
    import os
    os.makedirs(f"{OUT}/refused", exist_ok=True)
    # Variants the decoder names and refuses.
    im = photo(24, 16, 5)
    open(f"{OUT}/refused/arithmetic.jpg", "wb").write(cjpeg(im, "-arithmetic"))
    cmyk = io.BytesIO()
    im.convert("CMYK").save(cmyk, "JPEG")
    open(f"{OUT}/refused/four_components.jpg", "wb").write(cmyk.getvalue())
    open(f"{OUT}/refused/sampling_3x1.jpg", "wb").write(cjpeg(im, "-sample", "3x1"))


def bench(out):
    """Photo-like pictures of the reference sizes for `--example bench` (not kept in the tree)."""
    import os
    from PIL import ImageChops, ImageFilter
    os.makedirs(out, exist_ok=True)

    def clouds(w, h, seed):
        random.seed(seed)
        layers = []
        for channel in range(3):
            acc = Image.new("L", (w, h), 128)
            for octave, amount in ((64, 0.5), (16, 0.3), (4, 0.2), (1, 0.08)):
                small = Image.effect_noise((max(2, w // octave), max(2, h // octave)), 64)
                small = small.point(lambda v, s=seed + channel: (v * 7 + s * 13) % 256 if False else v)
                layer = small.resize((w, h), Image.BICUBIC)
                acc = ImageChops.add(acc, layer.point(lambda v, a=amount: int((v - 128) * a) + 128), 1, -128)
            layers.append(acc.filter(ImageFilter.GaussianBlur(0.6)))
        return Image.merge("RGB", layers)

    for name, (w, h) in (("2mp", (1920, 1080)), ("6mp", (3000, 2000)), ("12mp", (4000, 3000)),
                         ("24mp", (6000, 4000))):
        im = clouds(w, h, w)
        base = pil_jpeg(im, quality=88, subsampling="4:2:0")
        open(f"{out}/{name}.jpg", "wb").write(base)
        open(f"{out}/{name}-progressive.jpg", "wb").write(
            pil_jpeg(im, quality=88, subsampling="4:2:0", progressive=True))
        if w <= 4000:
            im.save(f"{out}/{name}.png", "PNG", compress_level=6)
        print(f"{name}: {w}x{h} jpeg {len(base) // 1024} KiB")


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--bench":
        bench(sys.argv[2])
        sys.exit(0)
    png_variants()
    jpeg_variants()
    refused()
    open(f"{OUT}/manifest.txt", "w").write("\n".join(manifest) + "\n")
    open(f"{OUT}/scaled.txt", "w").write("\n".join(scaled) + "\n")
    print(f"{len(manifest)} files, {len(scaled)} reduced decodes")
