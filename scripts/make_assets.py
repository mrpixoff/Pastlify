#!/usr/bin/env python3
"""Compose Pastlify's repository artwork from real macOS screenshots.

The source captures live in ``Resources/screenshots`` and are used verbatim:
the script only crops, rounds, shadows and arranges them.  No interface is
redrawn with primitives.  Text is rendered with the system SF Pro variable
font, and the palette stays Pastlify graphite + blue (no lime accent).

Outputs (written to the project root):
  icon.png            512x512   downscaled approved app icon
  banner.png          1600x720  English README hero
  banner-ru.png       1600x720  Russian README hero
  social-preview.png  1280x640  GitHub OpenGraph card
  screenshot-en.png   1600x1600 English feature board
  screenshot-ru.png   1600x1600 Russian feature board
"""

from __future__ import annotations

import pathlib
from functools import lru_cache

from PIL import Image, ImageDraw, ImageFilter, ImageFont

ROOT = pathlib.Path(__file__).resolve().parent.parent
SHOTS = ROOT / "Resources" / "screenshots"
ICON_SOURCE = ROOT / "Resources" / "AppIcon_1024.png"
FONT_PATH = "/System/Library/Fonts/SFNS.ttf"

# Pastlify palette ---------------------------------------------------------
GRAPHITE = (0x1E, 0x1E, 0x20)
GRAPHITE_TOP = (0x25, 0x25, 0x29)
GRAPHITE_BOTTOM = (0x16, 0x16, 0x18)
CARD = (0x28, 0x28, 0x2C)
CARD_RAISED = (0x30, 0x30, 0x36)
EDGE = (0x3B, 0x3B, 0x42)
BLUE = (0x0A, 0x84, 0xFF)
BLUE_SOFT = (0x4D, 0xA9, 0xFF)
PRIMARY = (0xF5, 0xF5, 0xF7)
SECONDARY = (0x9A, 0x9A, 0xA1)
TERTIARY = (0x6E, 0x6E, 0x76)

# Crops of the actual native captures.  Boxes are (left, top, right, bottom)
# in source pixels and were measured on the screenshot edges.
MENUS = {
    "table_actions": {
        "main": (3, 10, 614, 465),
        "sub": (611, 154, 937, 369),
    },
    "file_actions": {
        "main": (3, 4, 608, 460),
        "sub": (605, 52, 919, 267),
    },
    "image_actions": {
        "main": (1, 6, 609, 461),
        "sub": (609, 246, 901, 365),
    },
}


@lru_cache(maxsize=None)
def font(size: int, weight: str = "Regular") -> ImageFont.FreeTypeFont:
    face = ImageFont.truetype(FONT_PATH, size)
    face.set_variation_by_name(weight.encode("ascii"))
    return face


def text(draw: ImageDraw.ImageDraw, xy, value: str, size: int, weight: str = "Regular",
         fill=PRIMARY, anchor: str = "la", align: str = "left", spacing: int | None = None) -> None:
    face = font(size, weight)
    if "\n" in value:
        draw.multiline_text(xy, value, font=face, fill=fill, anchor=anchor, align=align,
                            spacing=int(size * 0.30) if spacing is None else spacing)
    else:
        draw.text(xy, value, font=face, fill=fill, anchor=anchor, align=align)


def measure(draw: ImageDraw.ImageDraw, value: str, size: int, weight: str = "Regular") -> int:
    left, _, right, _ = draw.textbbox((0, 0), value, font=font(size, weight), anchor="la")
    return right - left


def lerp(a: int, b: int, t: float) -> int:
    return round(a + (b - a) * t)


def radial_alpha(size: int, strength: int) -> Image.Image:
    """Soft radial falloff that reaches zero exactly at the square edge."""
    mask = Image.new("L", (size, size), 0)
    draw = ImageDraw.Draw(mask)
    center = size / 2
    steps = 260
    for index in range(steps, 0, -1):
        radius = (size / 2) * index / steps
        t = 1.0 - index / steps
        alpha = int(strength * (t ** 1.8))
        draw.ellipse((center - radius, center - radius, center + radius, center + radius),
                     outline=alpha, width=3)
    return mask.filter(ImageFilter.GaussianBlur(size / 30))


def background(width: int, height: int, glow_at=(0.78, 0.30), glow_strength: int = 64) -> Image.Image:
    """Graphite gradient with a restrained blue bloom and a fine dot grid."""
    image = Image.new("RGBA", (width, height))
    draw = ImageDraw.Draw(image)
    for y in range(height):
        t = y / max(1, height - 1)
        color = tuple(lerp(GRAPHITE_TOP[i], GRAPHITE_BOTTOM[i], t) for i in range(3))
        draw.line([(0, y), (width, y)], fill=color + (255,))

    radius = int(max(width, height) * 0.54)
    mask = radial_alpha(radius * 2, glow_strength)
    bloom = Image.new("RGBA", (radius * 2, radius * 2), BLUE + (255,))
    bloom.putalpha(mask)
    image.alpha_composite(bloom, (int(width * glow_at[0]) - radius, int(height * glow_at[1]) - radius))

    dots = Image.new("RGBA", (width, height), (0, 0, 0, 0))
    dot_draw = ImageDraw.Draw(dots)
    for x in range(28, width - 20, 32):
        for y in range(28, height - 20, 32):
            dot_draw.ellipse((x, y, x + 1, y + 1), fill=BLUE + (16,))
    image.alpha_composite(dots)

    # A single quiet orbit line keeps the right side from feeling empty.
    orbit = Image.new("RGBA", (width, height), (0, 0, 0, 0))
    orbit_draw = ImageDraw.Draw(orbit)
    orbit_draw.arc((-width * 0.18, -height * 0.58, width * 1.06, height * 0.98),
                   start=112, end=328, fill=BLUE + (18,), width=1)
    image.alpha_composite(orbit)
    return image


def pill(draw: ImageDraw.ImageDraw, x: int, y: int, label: str, *, size: int = 15,
         weight: str = "Medium", text_fill=PRIMARY, fill=CARD, outline=EDGE,
         dot: bool = True) -> int:
    face = font(size, weight)
    left, top, right, bottom = draw.textbbox((0, 0), label, font=face, anchor="lm")
    text_width = right - left
    height = int(size * 2.15)
    pad_x = 17
    dot_space = 15 if dot else 0
    width = pad_x * 2 + dot_space + text_width
    draw.rounded_rectangle((x, y, x + width, y + height), radius=height // 2,
                           fill=fill, outline=outline, width=1)
    middle = y + height / 2
    if dot:
        draw.ellipse((x + pad_x, middle - 3, x + pad_x + 6, middle + 3), fill=BLUE)
    draw.text((x + pad_x + dot_space, middle), label, font=face, fill=text_fill, anchor="lm")
    return width


def tag(draw: ImageDraw.ImageDraw, x: int, y: int, label: str, *, size: int = 13) -> int:
    face = font(size, "Semibold")
    left, _, right, _ = draw.textbbox((0, 0), label, font=face, anchor="lm")
    width = right - left + 30
    height = int(size * 2.5)
    draw.rounded_rectangle((x, y, x + width, y + height), radius=height // 2,
                           fill=BLUE + (255,), outline=None)
    draw.text((x + width / 2, y + height / 2), label, font=face, fill=PRIMARY, anchor="mm")
    return width


def rounded(image: Image.Image, radius: int) -> Image.Image:
    image = image.convert("RGBA")
    scale = 4
    mask = Image.new("L", (image.width * scale, image.height * scale), 0)
    ImageDraw.Draw(mask).rounded_rectangle(
        (0, 0, image.width * scale - 1, image.height * scale - 1),
        radius=radius * scale, fill=255,
    )
    image.putalpha(mask.resize(image.size, Image.Resampling.LANCZOS))
    return image


def crop_card(name: str, radius: int = 12) -> Image.Image:
    return rounded(Image.open(SHOTS / name).convert("RGBA"), radius)


def menu_card(name: str, radius: int = 12) -> Image.Image:
    source = Image.open(SHOTS / f"{name}.png").convert("RGBA")
    boxes = MENUS[name]
    main = rounded(source.crop(boxes["main"]), radius)
    sub = rounded(source.crop(boxes["sub"]), radius)
    rel_x = boxes["sub"][0] - boxes["main"][0]
    rel_y = boxes["sub"][1] - boxes["main"][1]
    canvas = Image.new("RGBA", (max(main.width, rel_x + sub.width),
                                max(main.height, rel_y + sub.height)), (0, 0, 0, 0))
    canvas.alpha_composite(main, (0, 0))
    canvas.alpha_composite(sub, (rel_x, rel_y))
    return canvas


def fit_width(image: Image.Image, width: int) -> Image.Image:
    height = round(image.height * width / image.width)
    return image.resize((width, height), Image.Resampling.LANCZOS)


def rotate(image: Image.Image, angle: float) -> Image.Image:
    return image.rotate(angle, resample=Image.Resampling.BICUBIC, expand=True)


def place(canvas: Image.Image, image: Image.Image, xy, *, blur: int = 30,
          opacity: int = 150, offset=(0, 18)) -> None:
    pad = blur * 3
    shadow = Image.new("RGBA", (image.width + pad * 2, image.height + pad * 2), (0, 0, 0, 0))
    shadow.paste(Image.new("RGBA", image.size, (0, 0, 0, opacity)), (pad, pad), image.getchannel("A"))
    shadow = shadow.filter(ImageFilter.GaussianBlur(blur))
    canvas.alpha_composite(shadow, (xy[0] - pad + offset[0], xy[1] - pad + offset[1]))
    canvas.alpha_composite(image, xy)


def place_icon(canvas: Image.Image, x: int, y: int, size: int) -> None:
    icon = Image.open(ICON_SOURCE).convert("RGBA").resize((size, size), Image.Resampling.LANCZOS)
    place(canvas, icon, (x, y), blur=18, opacity=130, offset=(0, 9))


def section(draw: ImageDraw.ImageDraw, x: int, y: int, number: str, label: str) -> None:
    text(draw, (x, y), number, 12, "Bold", BLUE)
    text(draw, (x + 34, y), label, 12, "Semibold", SECONDARY)


def caption(draw: ImageDraw.ImageDraw, x: int, y: int, label: str) -> None:
    text(draw, (x, y), label, 14, "Regular", TERTIARY)


def banner(ru: bool) -> Image.Image:
    width, height = 1600, 720
    image = background(width, height, glow_at=(0.82, 0.28), glow_strength=58)
    draw = ImageDraw.Draw(image)

    place_icon(image, 88, 74, 86)
    title_font = font(92, "Bold")
    title_box = draw.textbbox((190, 60), "Pastlify", font=title_font, anchor="la")
    text(draw, (190, 60), "Pastlify", 92, "Bold", PRIMARY)
    badge_height = int(14 * 2.5)
    badge_x = title_box[2] + 24
    badge_y = round((title_box[1] + title_box[3]) / 2 - badge_height / 2)
    tag(draw, badge_x, badge_y, "v0.2.0", size=14)

    subtitle = ("Нативный rich-media менеджер буфера обмена для macOS."
                if ru else "The native rich-media clipboard manager for macOS.")
    text(draw, (88, 238), subtitle, 27, "Light", (0xD8, 0xD8, 0xDD))
    detail = ("Текст, изображения, файлы Finder, OCR и таблицы — одним движением."
              if ru else "Text, images, Finder files, OCR and tables — one gesture away.")
    text(draw, (88, 286), detail, 17, "Regular", SECONDARY)

    features = (["Изображения и файлы", "Vision OCR", "TSV / CSV / JSON", "~15 МБ ОЗУ"]
                if ru else ["Images & Files", "Vision OCR", "TSV / CSV / JSON", "~15 MB RAM"])
    cursor = 88
    for feature in features:
        cursor += pill(draw, cursor, 364, feature, size=15) + 10

    text(draw, (88, 648),
         "Native Rust  ·  macOS 13+  ·  EN / RU  ·  MIT",
         13, "Regular", TERTIARY)

    # Live screenshots, cascaded and tilted into the lower edge.
    settings = fit_width(crop_card("ru_settings.png" if ru else "eng_settings.png"), 420)
    settings = rotate(settings, 1.4)
    place(image, settings, (1160, 50), blur=38, opacity=160, offset=(0, 24))

    table = fit_width(menu_card("table_actions"), 700)
    table = rotate(table, -3.0)
    place(image, table, (760, 410), blur=34, opacity=170, offset=(0, 22))
    return image.convert("RGB")


def social() -> Image.Image:
    width, height = 1280, 640
    image = background(width, height, glow_at=(0.84, 0.32), glow_strength=58)
    draw = ImageDraw.Draw(image)

    place_icon(image, 72, 54, 78)
    text(draw, (166, 44), "Pastlify", 62, "Bold", PRIMARY)
    tag(draw, 72, 154, "v0.2.0", size=13)
    text(draw, (72, 204), "The native rich-media\nclipboard for macOS.", 28, "Light",
         (0xD8, 0xD8, 0xDD), spacing=4)
    text(draw, (72, 310), "Text, images, Finder files, OCR and tables — one gesture away.",
         15, "Regular", SECONDARY)

    cursor = 72
    for feature in ["Images & Files", "Vision OCR"]:
        cursor += pill(draw, cursor, 368, feature, size=13) + 8
    cursor = 72
    for feature in ["TSV / CSV / JSON", "~15 MB RAM"]:
        cursor += pill(draw, cursor, 414, feature, size=13) + 8
    text(draw, (72, 512), "Native Rust  ·  macOS 13+  ·  EN / RU  ·  MIT",
         12, "Regular", TERTIARY)

    settings = fit_width(crop_card("eng_settings.png"), 300)
    settings = rotate(settings, 1.2)
    place(image, settings, (928, 46), blur=30, opacity=150, offset=(0, 18))

    table = fit_width(menu_card("table_actions"), 520)
    table = rotate(table, -2.5)
    place(image, table, (606, 336), blur=28, opacity=165, offset=(0, 18))
    return image.convert("RGB")


def stats_card(draw: ImageDraw.ImageDraw, box, ru: bool) -> None:
    x0, y0, x1, y1 = box
    draw.rounded_rectangle(box, radius=20, fill=CARD + (255,), outline=EDGE, width=1)
    title = "Нативно по дизайну" if ru else "Native by design"
    text(draw, (x0 + 26, y0 + 24), title, 21, "Semibold", PRIMARY)
    text(draw, (x0 + 26, y0 + 56),
         "Быстро, офлайн и без Electron." if ru else
         "Fast, offline and no Electron.",
         14, "Regular", SECONDARY)

    stats = (["~15 МБ", "ОЗУ в покое"], ["500 МБ", "LRU-кэш изображений"],
             ["Vision", "Офлайн OCR"], ["EN / RU", "Живая локализация"]) if ru else \
            [["~15 MB", "RAM at rest"], ["500 MB", "LRU image cache"],
             ["Vision", "Offline OCR"], ["EN / RU", "Live localization"]]
    cell_w = (x1 - x0 - 52) // 2
    cell_h = 92
    for index, (value, label) in enumerate(stats):
        column, row = index % 2, index // 2
        x = x0 + 26 + column * (cell_w + 10)
        y = y0 + 112 + row * (cell_h + 14)
        draw.rounded_rectangle((x, y, x + cell_w, y + cell_h), radius=13,
                               fill=CARD_RAISED + (255,), outline=EDGE, width=1)
        text(draw, (x + 18, y + 18), value, 28, "Semibold", BLUE_SOFT)
        text(draw, (x + 18, y + 57), label, 13, "Regular", SECONDARY)


def board(ru: bool) -> Image.Image:
    width, height = 1600, 1660
    image = background(width, height, glow_at=(0.80, 0.16), glow_strength=46)
    draw = ImageDraw.Draw(image)

    tag(draw, 80, 54, "v0.2.0", size=14)
    title = "Картинки, файлы и OCR — прямо у курсора." if ru else "Rich media, at your caret."
    text(draw, (80, 100), title, 50, "Bold", PRIMARY)
    subtitle = ("Живые нативные меню, OCR, конвертеры и настройки — на одном экране."
                if ru else
                "Real native menus, offline OCR, converters and settings — on one screen.")
    text(draw, (80, 166), subtitle, 18, "Regular", SECONDARY)
    draw.line((80, 212, 1520, 212), fill=EDGE + (150,), width=1)

    if ru:
        settings = fit_width(crop_card("ru_settings.png"), 548)
        place(image, settings, (80, 278), blur=34, opacity=150, offset=(0, 20))
        section(draw, 80, 244, "01", "НАСТРОЙКИ И КЭШ")

        table = fit_width(menu_card("table_actions"), 767)
        place(image, table, (700, 278), blur=30, opacity=160, offset=(0, 20))
        section(draw, 700, 244, "02", "КОНВЕРТЕРЫ ТАБЛИЦ")
        caption(draw, 700, 664, "CSV · TSV · Markdown · JSON")

        files = fit_width(menu_card("file_actions"), 751)
        place(image, files, (700, 738), blur=30, opacity=160, offset=(0, 20))
        section(draw, 700, 704, "03", "ФАЙЛЫ FINDER И BASE64")
        caption(draw, 700, 1124, "Ссылка на файл · путь · имя · Base64")

        actions = fit_width(menu_card("image_actions"), 702)
        place(image, actions, (732, 1190), blur=30, opacity=160, offset=(0, 20))
        section(draw, 732, 1156, "04", "ИЗОБРАЖЕНИЯ И OCR")

        stats_card(draw, (80, 1064, 628, 1484), ru=True)
    else:
        settings = fit_width(crop_card("eng_settings.png"), 548)
        place(image, settings, (80, 278), blur=34, opacity=150, offset=(0, 20))
        section(draw, 80, 244, "01", "SETTINGS & IMAGE CACHE")

        table = fit_width(menu_card("table_actions"), 767)
        place(image, table, (700, 278), blur=30, opacity=160, offset=(0, 20))
        section(draw, 700, 244, "02", "TABLE CONVERTERS")
        caption(draw, 700, 664, "CSV · TSV · Markdown · JSON")

        files = fit_width(menu_card("file_actions"), 751)
        place(image, files, (700, 738), blur=30, opacity=160, offset=(0, 20))
        section(draw, 700, 704, "03", "FINDER FILES & BASE64")
        caption(draw, 700, 1124, "File reference · relative path · filename · Base64")

        actions = fit_width(menu_card("image_actions"), 702)
        place(image, actions, (732, 1190), blur=30, opacity=160, offset=(0, 20))
        section(draw, 732, 1156, "04", "IMAGE ACTIONS & OCR")

        stats_card(draw, (80, 1064, 628, 1484), ru=False)

    text(draw, (80, 1610), "Native Rust  ·  macOS 13+  ·  EN / RU  ·  MIT",
         13, "Regular", TERTIARY)
    return image.convert("RGB")


def save(image: Image.Image, name: str) -> None:
    path = ROOT / name
    image.save(path, "PNG", optimize=True)
    print(f"generated {name}  {image.width}x{image.height}")


def main() -> int:
    icon = Image.open(ICON_SOURCE).convert("RGBA").resize((512, 512), Image.Resampling.LANCZOS)
    icon.save(ROOT / "icon.png", "PNG", optimize=True)
    print("generated icon.png  512x512")

    save(banner(ru=False), "banner.png")
    save(banner(ru=True), "banner-ru.png")
    save(social(), "social-preview.png")
    save(board(ru=False), "screenshot-en.png")
    save(board(ru=True), "screenshot-ru.png")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
