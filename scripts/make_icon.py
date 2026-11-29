#!/usr/bin/env python3
"""Generate Pastlify's 1024x1024 app icon with the Python standard library only.

NOTE(AI): macOS ships no PyObjC in the system Python, so Quartz is not
available.  Drawing the icon analytically (superellipse squircle + rounded
rectangle SDFs) and writing the PNG by hand with `zlib` keeps the build fully
self-contained: no pip packages, no Xcode project, no external tools.

The source PNG is also embedded into the binary with `include_bytes!` so the
settings window gets the same icon even when the binary is run unbundled.
"""

import math
import struct
import sys
import zlib

SIZE = 1024
CENTER = SIZE / 2.0
SQUIRCLE_RADIUS = 466.0
SQUIRCLE_POWER = 4.0


def clamp01(value):
    if value < 0.0:
        return 0.0
    if value > 1.0:
        return 1.0
    return value


def squircle_coverage(x, y):
    """Anti-aliased coverage of a superellipse (Apple's 'squircle')."""
    u = abs((x - CENTER) / SQUIRCLE_RADIUS)
    v = abs((y - CENTER) / SQUIRCLE_RADIUS)
    u2 = u * u
    v2 = v * v
    field = u2 * u2 + v2 * v2
    # Gradient magnitude near the boundary is ~= POWER, giving a ~1px ramp.
    distance = (1.0 - field) * SQUIRCLE_RADIUS / SQUIRCLE_POWER
    return clamp01(distance + 0.5)


def round_rect_coverage(x, y, x0, y0, x1, y1, radius):
    """Signed-distance rounded rectangle with a one-pixel AA ramp."""
    cx = (x0 + x1) * 0.5
    cy = (y0 + y1) * 0.5
    hx = (x1 - x0) * 0.5
    hy = (y1 - y0) * 0.5
    qx = abs(x - cx) - (hx - radius)
    qy = abs(y - cy) - (hy - radius)
    outside_x = qx if qx > 0.0 else 0.0
    outside_y = qy if qy > 0.0 else 0.0
    inside = qx if qx > qy else qy
    distance = math.hypot(outside_x, outside_y) + min(inside, 0.0) - radius
    return clamp01(0.5 - distance)


def blend(pixel, color, alpha):
    """Composite an opaque color over the current RGB pixel."""
    if alpha <= 0.0:
        return
    r, g, b = pixel
    cr, cg, cb = color
    pixel[0] = r + (cr - r) * alpha
    pixel[1] = g + (cg - g) * alpha
    pixel[2] = b + (cb - b) * alpha


def layer(pixel, x, y, bounds, color, opacity):
    x0, y0, x1, y1, radius = bounds
    if x < x0 - 2 or x > x1 + 2 or y < y0 - 2 or y > y1 + 2:
        return
    alpha = round_rect_coverage(x, y, x0, y0, x1, y1, radius) * opacity
    blend(pixel, color, alpha)


def render():
    pixels = bytearray(SIZE * SIZE * 4)

    # Codex-style graphite gradient with a soft top-left light bloom.
    inv = 1.0 / (SIZE - 1)
    for y in range(SIZE):
        t = y * inv
        base_r = 60.0 - 33.0 * t
        base_g = 60.0 - 33.0 * t
        base_b = 67.0 - 35.0 * t
        row = y * SIZE * 4
        for x in range(SIZE):
            cov = squircle_coverage(x + 0.5, y + 0.5)
            if cov <= 0.0:
                continue
            dx = (x - 300.0) / 900.0
            dy = (y - 170.0) / 900.0
            glow = max(0.0, 1.0 - math.hypot(dx, dy))
            bloom = glow * glow * 16.0
            r = base_r + bloom
            g = base_g + bloom
            b = base_b + bloom * 1.1

            pixel = [r, g, b]
            # Soft drop shadow, back sheet, then the main clipboard board.
            layer(pixel, x, y, (312, 352, 716, 792, 48), (8, 8, 12), 0.24)
            layer(pixel, x, y, (360, 296, 676, 710, 30), (218, 222, 232), 0.62)
            layer(pixel, x, y, (324, 332, 700, 766, 38), (250, 250, 253), 0.98)
            # Clip and its slot.
            layer(pixel, x, y, (452, 296, 572, 382, 20), (255, 255, 255), 0.96)
            layer(pixel, x, y, (478, 328, 546, 350, 11), (48, 48, 56), 0.62)
            # Three restrained "list" lines.
            layer(pixel, x, y, (384, 470, 640, 496, 13), (64, 64, 72), 0.82)
            layer(pixel, x, y, (384, 550, 614, 576, 13), (64, 64, 72), 0.82)
            layer(pixel, x, y, (384, 630, 582, 656, 13), (64, 64, 72), 0.82)

            idx = row + x * 4
            pixels[idx] = int(clamp01(pixel[0] / 255.0) * 255)
            pixels[idx + 1] = int(clamp01(pixel[1] / 255.0) * 255)
            pixels[idx + 2] = int(clamp01(pixel[2] / 255.0) * 255)
            pixels[idx + 3] = int(cov * 255)
    return bytes(pixels)


def png_chunk(tag, data):
    return (
        struct.pack(">I", len(data))
        + tag
        + data
        + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
    )


def write_png(path, rgba):
    raw = bytearray()
    stride = SIZE * 4
    for y in range(SIZE):
        raw.append(0)  # PNG filter: none
        raw.extend(rgba[y * stride : (y + 1) * stride])
    ihdr = struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0)
    png = (
        b"\x89PNG\r\n\x1a\n"
        + png_chunk(b"IHDR", ihdr)
        + png_chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + png_chunk(b"IEND", b"")
    )
    with open(path, "wb") as output:
        output.write(png)


def main():
    destination = sys.argv[1] if len(sys.argv) > 1 else "Resources/AppIcon_1024.png"
    write_png(destination, render())
    print("generated", destination)


if __name__ == "__main__":
    main()
