#!/usr/bin/env python3
"""Draw the Shellscape app icon and write every size the platforms need.

    python3 scripts/make-icons.py      # needs Pillow

A prompt chevron and cursor over a night landscape: commands drive,
graphics enhance. Writes:
  packaging/icons/shellscape-1024.png  master image
  packaging/icons/shellscape{,-32,-128,-256}.png, .ico, .icns
                                       installers (cargo-packager)
  packaging/macos/Shellscape.icns      bundle-macos.sh
  crates/shellscape-app/assets/icon-64.rgba   window icon (raw RGBA)
"""
import math
import os

from PIL import Image, ImageDraw, ImageFilter

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
S = 4  # supersampling
N = 1024 * S


def lerp(a, b, t):
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def vgradient(size, top, bottom):
    w, h = size
    col = Image.new("RGBA", (1, h))
    for y in range(h):
        col.putpixel((0, y), lerp(top, bottom, y / (h - 1)) + (255,))
    return col.resize((w, h))


def ridge(points_fn, color_top, color_bottom, top_y):
    """A filled landscape layer under the curve y = points_fn(x)."""
    layer = vgradient((N, N), color_top, color_bottom)
    mask = Image.new("L", (N, N), 0)
    pts = [(x, points_fn(x)) for x in range(0, N + 1, 8)]
    ImageDraw.Draw(mask).polygon(pts + [(N, N), (0, N)], fill=255)
    out = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    out.paste(layer, (0, 0), mask)
    return out


def draw():
    # Body: Apple's grid puts an 824 px rounded square on a 1024 canvas.
    m = 100 * S
    body = (m, m, N - m, N - m)
    radius = 185 * S
    body_mask = Image.new("L", (N, N), 0)
    ImageDraw.Draw(body_mask).rounded_rectangle(body, radius, fill=255)

    art = vgradient((N, N), (22, 30, 58), (12, 18, 34))
    # Glow behind the horizon.
    glow = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    ImageDraw.Draw(glow).ellipse(
        (N * 0.18, N * 0.42, N * 0.82, N * 0.92), fill=(70, 160, 170, 120)
    )
    glow = glow.filter(ImageFilter.GaussianBlur(70 * S))
    art = Image.alpha_composite(art, glow)

    def wave(base, amp, freq, phase):
        return lambda x: N * base + amp * S * math.sin(x / N * math.pi * freq + phase)

    art = Image.alpha_composite(
        art, ridge(wave(0.66, 34, 2.2, 0.6), (44, 110, 128), (20, 46, 66), 0)
    )
    art = Image.alpha_composite(
        art, ridge(wave(0.74, 26, 3.1, 2.1), (58, 178, 150), (22, 84, 86), 0)
    )

    d = ImageDraw.Draw(art)
    # Prompt chevron and cursor.
    w = 62 * S
    cx, cy = N * 0.33, N * 0.40
    arm = 118 * S
    chevron = [(cx - arm * 0.55, cy - arm), (cx + arm * 0.55, cy), (cx - arm * 0.55, cy + arm)]
    d.line(chevron, fill=(236, 244, 255, 255), width=w, joint="curve")
    for p in (chevron[0], chevron[2]):
        d.ellipse((p[0] - w / 2, p[1] - w / 2, p[0] + w / 2, p[1] + w / 2), fill=(236, 244, 255, 255))
    bx = cx + arm * 0.95
    d.rounded_rectangle(
        (bx, cy + arm - w * 0.5, bx + 190 * S, cy + arm + w * 0.5),
        w * 0.3,
        fill=(126, 232, 196, 255),
    )

    icon = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    # Soft drop shadow, as macOS icons have.
    shadow = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    ImageDraw.Draw(shadow).rounded_rectangle(
        (body[0], body[1] + 12 * S, body[2], body[3] + 12 * S), radius, fill=(0, 0, 0, 110)
    )
    icon = Image.alpha_composite(icon, shadow.filter(ImageFilter.GaussianBlur(14 * S)))
    icon.paste(art, (0, 0), body_mask)
    # Thin light edge.
    edge = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    ImageDraw.Draw(edge).rounded_rectangle(body, radius, outline=(255, 255, 255, 40), width=3 * S)
    icon = Image.alpha_composite(icon, edge)
    return icon.resize((1024, 1024), Image.LANCZOS)


def out(*parts):
    path = os.path.join(ROOT, *parts)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    return path


def main():
    icon = draw()
    icon.save(out("packaging", "icons", "shellscape-1024.png"))
    for size, name in [(32, "-32"), (128, "-128"), (256, "-256"), (512, "")]:
        icon.resize((size, size), Image.LANCZOS).save(
            out("packaging", "icons", f"shellscape{name}.png")
        )
    icns = [(16, 16), (32, 32), (64, 64), (128, 128), (256, 256), (512, 512), (1024, 1024)]
    icon.save(out("packaging", "icons", "shellscape.icns"), sizes=icns)
    icon.save(out("packaging", "macos", "Shellscape.icns"), sizes=icns)
    icon.save(
        out("packaging", "icons", "shellscape.ico"),
        sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
    )
    small = icon.resize((64, 64), Image.LANCZOS)
    with open(out("crates", "shellscape-app", "assets", "icon-64.rgba"), "wb") as f:
        f.write(small.tobytes())


if __name__ == "__main__":
    main()
