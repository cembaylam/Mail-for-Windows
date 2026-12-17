"""Draws the app icon from scratch (needs Pillow). Run from the repository root."""
from PIL import Image, ImageDraw, ImageFilter, ImageChops
import math

S = 2048  # work large, scale down once


def squircle(size, margin, n=5.0):
    m = Image.new("L", (size, size), 0)
    c, r = size / 2, size / 2 - margin
    pts = []
    for i in range(1440):
        t = math.tau * i / 1440
        x, y = math.cos(t), math.sin(t)
        pts.append((c + r * math.copysign(abs(x) ** (2 / n), x), c + r * math.copysign(abs(y) ** (2 / n), y)))
    ImageDraw.Draw(m).polygon(pts, fill=255)
    return m


def gradient(top, bottom):
    g = Image.new("RGB", (1, S))
    for y in range(S):
        t = y / (S - 1)
        g.putpixel((0, y), tuple(round(a + (b - a) * t) for a, b in zip(top, bottom)))
    return g.resize((S, S)).convert("RGBA")


def line(draw, pts, width, fill):
    draw.line(pts, fill=fill, width=width, joint="curve")
    for x, y in pts:
        r = width / 2
        draw.ellipse((x - r, y - r, x + r, y + r), fill=fill)


def quad(p0, p1, p2, n=60):
    return [tuple((1 - t) ** 2 * a + 2 * (1 - t) * t * b + t * t * c for a, b, c in zip(p0, p1, p2)) for t in (i / n for i in range(n + 1))]


margin = 70
shape = squircle(S, margin)
img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
shadow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
shadow.putalpha(ImageChops.offset(shape, 0, 18).filter(ImageFilter.GaussianBlur(22)).point(lambda v: v * 80 // 255))
img.alpha_composite(shadow)
back = gradient((24, 92, 242), (44, 212, 254))
back.putalpha(shape)
img.alpha_composite(back)

# envelope
L, T, R, B = 350, 590, S - 350, S - 590 + 20
rad = 130
env = Image.new("L", (S, S), 0)
ImageDraw.Draw(env).rounded_rectangle((L, T, R, B), rad, fill=255)
sh = Image.new("RGBA", (S, S), (0, 40, 120, 0))
sh.putalpha(ImageChops.offset(env, 0, 26).filter(ImageFilter.GaussianBlur(34)).point(lambda v: v * 70 // 255))
img.alpha_composite(Image.composite(sh, Image.new("RGBA", (S, S), (0, 0, 0, 0)), shape))
paper = gradient((255, 255, 255), (240, 248, 255))
paper.putalpha(env)
img.alpha_composite(paper)

# seams, clipped to the envelope
ink = Image.new("RGBA", (S, S), (0, 0, 0, 0))
d = ImageDraw.Draw(ink)
cx, w = S / 2, 30
blue = (62, 158, 250, 255)
inset = 44
tip = T + 470
left, right = (L + inset, T + inset + 8), (R - inset, T + inset + 8)
k = 95  # rounding of the flap's tip
slope = (tip - left[1]) / (cx - left[0])
a, b = (cx - k, tip - k * slope), (cx + k, tip - k * slope)
line(d, [left, a] + quad(a, (cx, tip + 4), b) + [b, right], w, blue)
my = T + 415
line(d, [(L + inset, B - inset - 8), (cx - 205, my)], w, blue)
line(d, [(R - inset, B - inset - 8), (cx + 205, my)], w, blue)
ink.putalpha(ImageChops.multiply(ink.getchannel("A"), env))
img.alpha_composite(ink)

out = "app/icons/"
img.resize((1024, 1024), Image.LANCZOS).save(out + "icon.png")
for n, f in ((32, "32x32.png"), (128, "128x128.png"), (256, "128x128@2x.png")):
    img.resize((n, n), Image.LANCZOS).save(out + f)
sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
img.resize((256, 256), Image.LANCZOS).save(out + "icon.ico", sizes=[(n, n) for n in sizes], append_images=[img.resize((n, n), Image.LANCZOS) for n in sizes])
