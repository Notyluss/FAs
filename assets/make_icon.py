"""Regenerates zooompile.ico (needs Pillow): python assets/make_icon.py"""
from pathlib import Path
from PIL import Image, ImageDraw, ImageFilter

N = 1024


def squircle(inset):
    mask = Image.new("L", (N, N), 0)
    ImageDraw.Draw(mask).rounded_rectangle([inset, inset, N - inset, N - inset], radius=(N - 2 * inset) * 0.235, fill=255)
    return mask


# Blue-to-violet body.
body = Image.new("RGBA", (N, N))
top, mid, bottom = (92, 196, 255), (56, 112, 246), (118, 66, 220)
draw = ImageDraw.Draw(body)
for y in range(N):
    t = y / (N - 1)
    a, b, u = (top, mid, t * 2) if t < 0.5 else (mid, bottom, t * 2 - 1)
    draw.line([(0, y), (N, y)], fill=tuple(int(a[i] + (b[i] - a[i]) * u) for i in range(3)) + (255,))

# A soft highlight across the top, like light on glass.
shine = Image.new("RGBA", (N, N), (0, 0, 0, 0))
ImageDraw.Draw(shine).ellipse([-200, -520, N + 200, 440], fill=(255, 255, 255, 70))
body.alpha_composite(shine.filter(ImageFilter.GaussianBlur(24)))

# Frosted pane.
pane = Image.new("RGBA", (N, N), (0, 0, 0, 0))
d = ImageDraw.Draw(pane)
d.rounded_rectangle([232, 232, 792, 792], radius=150, fill=(255, 255, 255, 52), outline=(255, 255, 255, 150), width=10)
body.alpha_composite(pane)

# Viewfinder corners and text lines.
marks = Image.new("RGBA", (N, N), (0, 0, 0, 0))
d = ImageDraw.Draw(marks)
white = (255, 255, 255, 255)
for x, y, dx, dy in [(168, 168, 1, 1), (856, 168, -1, 1), (168, 856, 1, -1), (856, 856, -1, -1)]:
    points = [(x, y + dy * 170), (x, y), (x + dx * 170, y)]
    d.line(points, fill=white, width=58, joint="curve")
    for px, py in points:
        d.ellipse([px - 29, py - 29, px + 29, py + 29], fill=white)
for y, right in [(398, 690), (512, 690), (626, 560)]:
    d.rounded_rectangle([334, y - 28, right, y + 28], radius=28, fill=white)
shadow = Image.new("RGBA", (N, N), (20, 20, 80, 0))
shadow.putalpha(marks.getchannel("A").point(lambda a: a * 90 // 255))
offset = Image.new("RGBA", (N, N), (0, 0, 0, 0))
offset.paste(shadow.filter(ImageFilter.GaussianBlur(16)), (0, 16))
body.alpha_composite(offset)
body.alpha_composite(marks)

# Rim light.
rim = Image.new("RGBA", (N, N), (255, 255, 255, 0))
edge = squircle(44)
inner = squircle(54)
rim.putalpha(Image.composite(Image.new("L", (N, N), 0), edge, inner).point(lambda a: a * 120 // 255))
body.alpha_composite(rim)

icon = Image.new("RGBA", (N, N), (0, 0, 0, 0))
icon.paste(body, (0, 0), squircle(44))
sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
folder = Path(__file__).parent
icon.resize((256, 256), Image.LANCZOS).save(folder / "zooompile.ico", sizes=[(s, s) for s in sizes])
