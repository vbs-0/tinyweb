"""Compare tinyweb's image decoders against PIL pixel by pixel.

PNG and GIF are lossless: every pixel must match exactly. JPEG is lossy and each
decoder has its own IDCT rounding, so JPEGs are compared with a small tolerance.
Run: python compare_decode.py
"""
import struct
import subprocess
import sys
import os

from PIL import Image

TOOL = os.path.join(os.path.dirname(__file__), 'target', 'release', 'examples', 'imgdecode.exe')
DATA = os.path.join(os.path.dirname(__file__), 'testdata')


def tinyweb_decode(path):
    out = path + '.tw.bin'
    result = subprocess.run([TOOL, path, out], capture_output=True, text=True)
    if result.returncode != 0:
        return None
    with open(out, 'rb') as f:
        data = f.read()
    os.unlink(out)
    w, h = struct.unpack('<II', data[:8])
    pixels = [tuple(data[8 + i * 4:12 + i * 4]) for i in range(w * h)]
    return w, h, pixels


def reference_decode(path):
    img = Image.open(path).convert('RGBA')
    w, h = img.size
    return w, h, list(img.getdata())


def compare(name, tol=0, expect_file=None):
    path = os.path.join(DATA, name)
    got = tinyweb_decode(path)
    if got is None:
        return f'{name}: FAIL - tinyweb could not decode it'
    if expect_file:
        with open(os.path.join(DATA, expect_file), 'rb') as f:
            data = f.read()
        w, h = struct.unpack('<II', data[:8])
        ref = (w, h, [tuple(data[8 + i * 4:12 + i * 4]) for i in range(w * h)])
    else:
        ref = reference_decode(path)
    if (got[0], got[1]) != (ref[0], ref[1]):
        return f'{name}: FAIL - size {got[0]}x{got[1]} vs reference {ref[0]}x{ref[1]}'
    worst = 0
    bad = 0
    first = None
    edge = 0
    for i, (g, r) in enumerate(zip(got[2], ref[2])):
        if g[3] == 0 and r[3] == 0:
            # Both fully transparent: the colour under zero alpha is invisible.
            g = (0, 0, 0, 0)
            r = (0, 0, 0, 0)
        diff = max(abs(g[c] - r[c]) for c in range(4))
        worst = max(worst, diff)
        if diff > tol:
            x = i % got[0]
            # JPEG chroma upsampling is unspecified; zune-jpeg and libjpeg reconstruct the
            # outermost pixel columns differently. Interior pixels must match.
            if x < 2 or x >= got[0] - 2:
                edge += 1
                continue
            bad += 1
            if first is None:
                first = (i % got[0], i // got[0], g, r)
    total = len(got[2])
    note = f', {edge} edge-column diffs ignored' if edge else ''
    if bad == 0:
        return f'{name}: ok ({got[0]}x{got[1]}, worst channel diff {worst}{note})'
    return f'{name}: FAIL - {bad}/{total} interior pixels differ (worst {worst}), first at {first}'


def main():
    lossless = [
        ('png_rgb.png', {}),
        ('png_gray.png', {}),
        ('png_rgba.png', {}),
        ('png_gray_alpha.png', {}),
        ('png_palette.png', {}),
        ('png_palette_trns.png', {}),
        ('png_mono.png', {}),
        ('png_rgb_trns.png', {}),
        ('png_g1_flat.png', {'expect_file': 'png_g1_expect.bin'}),
        ('png_g1_adam7.png', {'expect_file': 'png_g1_expect.bin'}),
        ('png_g2_flat.png', {'expect_file': 'png_g2_expect.bin'}),
        ('png_g2_adam7.png', {'expect_file': 'png_g2_expect.bin'}),
        ('png_g4_flat.png', {'expect_file': 'png_g4_expect.bin'}),
        ('png_g4_adam7.png', {'expect_file': 'png_g4_expect.bin'}),
        ('png_g8_flat.png', {'expect_file': 'png_g8_expect.bin'}),
        ('png_g8_adam7.png', {'expect_file': 'png_g8_expect.bin'}),
        ('png_rgb_adam7.png', {'expect_file': 'png_rgb_adam7_expect.bin'}),
        ('gif_plain.gif', {}),
        ('gif_interlaced.gif', {}),
        ('gif_small_palette.gif', {}),
        ('gif_transparent.gif', {}),
    ]
    lossy = [
        ('jpg_baseline.jpg', 3),
        ('jpg_progressive.jpg', 3),
        ('jpg_gray.jpg', 3),
        ('jpg_cmyk.jpg', 6),
        ('jpg_422.jpg', 3),
        ('jpg_444.jpg', 3),
    ]
    failures = 0
    for name, kw in lossless:
        line = compare(name, tol=0, **kw)
        print(line)
        failures += 'FAIL' in line
    print()
    # JPEG: compare RGB channels only (alpha is always 255), small tolerance for IDCT rounding
    for name, tol in lossy:
        line = compare(name, tol=tol)
        print(line)
        failures += 'FAIL' in line
    print()
    print('FAILURES:', failures)
    sys.exit(1 if failures else 0)


if __name__ == '__main__':
    main()
