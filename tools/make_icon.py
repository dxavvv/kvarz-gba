#!/usr/bin/env python3
"""Draws the logo (the crystal from site/assets/logo.svg) and writes the application icons.

    python tools/make_icon.py

Output: crates/kvarz-desktop/assets/kvarz.ico (the .exe icon) and icon-64.rgba
(raw pixels of the window icon). Standard library only; run after changing the logo.
"""
import struct
import zlib
from pathlib import Path

OUT = Path(__file__).resolve().parent.parent / "crates" / "kvarz-desktop" / "assets"

HALF = 0.866
# (vertices, top colour, bottom colour), as in logo.svg
FACETS = [
    ([(0, -1), (HALF, -0.5), (0, 0), (-HALF, -0.5)], (0xA6, 0xF4, 0xEC), (0x5F, 0xDC, 0xD0)),
    ([(-HALF, -0.5), (0, 0), (0, 1), (-HALF, 0.5)], (0x4F, 0x86, 0xE6), (0x2D, 0x5F, 0xBF)),
    ([(HALF, -0.5), (HALF, 0.5), (0, 1), (0, 0)], (0x3F, 0xD0, 0xC4), (0x23, 0x99, 0x9F)),
]
EDGE = ((0xCF, 0xEF, 0xF0), 0.55, 0.035)  # colour, opacity, width
GLINT = ((-0.25, -0.62), (0.28, -0.36), (255, 255, 255), 0.75, 0.05)


def inside(poly, x, y):
    hit = False
    for (ax, ay), (bx, by) in zip(poly, poly[1:] + poly[:1]):
        if (ay > y) != (by > y) and x < ax + (y - ay) / (by - ay) * (bx - ax):
            hit = not hit
    return hit


def distance(x, y, a, b):
    (ax, ay), (bx, by) = a, b
    dx, dy = bx - ax, by - ay
    t = max(0.0, min(1.0, ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)))
    return ((x - ax - t * dx) ** 2 + (y - ay - t * dy) ** 2) ** 0.5


def over(base, color, alpha):
    """Puts a colour with the given opacity on (r, g, b, a) with premultiplication."""
    r, g, b, a = base
    k = 1 - alpha
    return (color[0] * alpha + r * k, color[1] * alpha + g * k, color[2] * alpha + b * k, alpha + a * k)


def sample(x, y):
    px = (0.0, 0.0, 0.0, 0.0)
    for poly, top, bottom in FACETS:
        if inside(poly, x, y):
            ys = [p[1] for p in poly]
            t = (y - min(ys)) / (max(ys) - min(ys))
            px = over(px, tuple(top[i] + (bottom[i] - top[i]) * t for i in range(3)), 1.0)
        color, alpha, width = EDGE
        if any(distance(x, y, a, b) <= width / 2 for a, b in zip(poly, poly[1:] + poly[:1])):
            px = over(px, color, alpha)
    start, end, color, alpha, width = GLINT
    if distance(x, y, start, end) <= width / 2:
        px = over(px, color, alpha)
    return px


def render(size, samples=4):
    """Returns raw RGBA (not premultiplied)."""
    out = bytearray()
    span = 2.1  # view -1.05..1.05, so that the crystal almost fills the icon
    n = size * samples
    for row in range(size):
        for col in range(size):
            acc = [0.0, 0.0, 0.0, 0.0]
            for sy in range(samples):
                for sx in range(samples):
                    x = (col * samples + sx + 0.5) / n * span - span / 2
                    y = (row * samples + sy + 0.5) / n * span - span / 2
                    for i, v in enumerate(sample(x, y)):
                        acc[i] += v
            a = acc[3] / (samples * samples)
            if a > 0:
                out += bytes(min(255, round(acc[i] / (samples * samples) / a)) for i in range(3))
            else:
                out += b"\0\0\0"
            out.append(round(a * 255))
    return bytes(out)


def png(size, rgba):
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))

    rows = b"".join(b"\0" + rgba[y * size * 4 : (y + 1) * size * 4] for y in range(size))
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(rows, 9))
        + chunk(b"IEND", b"")
    )


def ico(images):
    """ICO container with PNG images (supported since Windows Vista)."""
    header = struct.pack("<HHH", 0, 1, len(images))
    offset = len(header) + 16 * len(images)
    entries, data = b"", b""
    for size, blob in images:
        entries += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(blob), offset)
        offset += len(blob)
        data += blob
    return header + entries + data


def main():
    sizes = [16, 24, 32, 48, 64, 128, 256]
    images = [(s, png(s, render(s, samples=4 if s < 128 else 3))) for s in sizes]
    (OUT / "kvarz.ico").write_bytes(ico(images))
    (OUT / "icon-64.rgba").write_bytes(render(64))
    print("written", OUT / "kvarz.ico", "and", OUT / "icon-64.rgba")


if __name__ == "__main__":
    main()
