"""Regenerates the decoder test images in testdata/.

The noise is seeded, so the files come out identical every time. Needs Pillow and pypng.
The *_expect.bin files are the known-correct pixels for images PIL cannot read back in the same
form (unusual bit depths): width, height (u32 LE), then RGBA bytes.
"""
import random
import struct
from PIL import Image
import png as pypng

random.seed(42)
W, H = 37, 23


def photo(w=W, h=H):
    img = Image.new('RGB', (w, h))
    px = img.load()
    for y in range(h):
        for x in range(w):
            px[x, y] = ((x * 7 + y * 3) % 256, random.randrange(256), (x * y) % 256)
    return img


img = photo()
img.save('testdata/png_rgb.png')
img.convert('L').save('testdata/png_gray.png')
img.convert('RGBA').save('testdata/png_rgba.png')
gray = img.convert('L')
alpha = gray.point(lambda v: 128 + v // 2)
Image.merge('LA', (gray, alpha)).save('testdata/png_gray_alpha.png')
img.convert('P', palette=Image.ADAPTIVE, colors=200).save('testdata/png_palette.png')
pal = img.convert('P', palette=Image.ADAPTIVE, colors=16)
pal.info['transparency'] = bytes([255] * 8 + [40] * 8)
pal.save('testdata/png_palette_trns.png')
img.convert('1').save('testdata/png_mono.png')
img.convert('I;16').save('testdata/png_gray16.png')
t = photo()
t.info['transparency'] = (255, 0, 255)
t.save('testdata/png_rgb_trns.png')

random.seed(7)
w, h = 41, 29
for depth in (1, 2, 4, 8):
    rows = [[random.randrange(2 ** depth) for _ in range(w)] for _ in range(h)]
    for interlace, tag in ((True, 'adam7'), (False, 'flat')):
        with open(f'testdata/png_g{depth}_{tag}.png', 'wb') as f:
            pypng.Writer(w, h, greyscale=True, bitdepth=depth, interlace=interlace).write(f, rows)
    with open(f'testdata/png_g{depth}_expect.bin', 'wb') as f:
        f.write(struct.pack('<II', w, h))
        for row in rows:
            for v in row:
                scaled = v * 255 // (2 ** depth - 1)
                f.write(struct.pack('BBBB', scaled, scaled, scaled, 255))

rows_rgb = [[(random.randrange(256), random.randrange(256), random.randrange(256)) for _ in range(w)] for _ in range(h)]
flat = [[v for pixel in row for v in pixel] for row in rows_rgb]
with open('testdata/png_rgb_adam7.png', 'wb') as f:
    pypng.Writer(w, h, greyscale=False, bitdepth=8, interlace=True).write(f, flat)
with open('testdata/png_rgb_adam7_expect.bin', 'wb') as f:
    f.write(struct.pack('<II', w, h))
    for row in rows_rgb:
        for r, g, b in row:
            f.write(struct.pack('BBBB', r, g, b, 255))

gif_img = photo(60, 41).convert('P', palette=Image.ADAPTIVE, colors=128)
gif_img.save('testdata/gif_plain.gif', save_all=False)
gif_img.save('testdata/gif_interlaced.gif', interlace=True)
photo(50, 35).convert('P', palette=Image.ADAPTIVE, colors=4).save('testdata/gif_small_palette.gif')
rgba = photo(50, 35).convert('RGBA')
for y in range(15):
    for x in range(20):
        rgba.putpixel((x, y), (0, 0, 0, 0))
pimg = rgba.convert('P', palette=Image.ADAPTIVE, colors=100)
pimg.save('testdata/gif_transparent.gif', transparency=0)

photo(80, 55).save('testdata/jpg_baseline.jpg', quality=90)
photo(80, 55).save('testdata/jpg_progressive.jpg', quality=75, progressive=True)
photo(64, 40).convert('L').save('testdata/jpg_gray.jpg', quality=85)
photo(64, 40).convert('CMYK').save('testdata/jpg_cmyk.jpg', quality=85)
photo(48, 33).save('testdata/jpg_422.jpg', quality=95, subsampling=2)
photo(48, 33).save('testdata/jpg_444.jpg', quality=95, subsampling=0)
print('testdata regenerated')
