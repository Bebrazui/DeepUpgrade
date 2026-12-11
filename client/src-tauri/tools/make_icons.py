#!/usr/bin/env python3
"""Генерация иконок приложения DeepUpgrade из векторного логотипа.

Логотип задан кривой Безье со скруглёнными концами (обводка 3.966 при
viewBox 19.83 x 23.23). Здесь он растрируется в PNG-набор и .ico для
Windows, чтобы иконка была и в проводнике, и на панели задач.

Запуск:  python client/src-tauri/tools/make_icons.py
"""

import math
import os

from PIL import Image, ImageDraw

HERE = os.path.dirname(os.path.abspath(__file__))
ICON_DIR = os.path.abspath(os.path.join(HERE, "..", "icons"))

VIEW_W = 19.83
VIEW_H = 23.23
STROKE = 3.966
STROKE_COLOR = (255, 255, 255, 255)
# Тёмная подложка в стиле приложения: белый знак иначе не виден на светлом фоне.
PLATE_COLOR = (20, 20, 20, 255)
PLATE_RADIUS = 0.22
LOGO_SCALE = 0.62

# Кривая логотипа (без сдвига группы translate(1.983, 1.983) — он учтён ниже).
SEGMENTS = [
    ("L", (0.0, 0.0), (0.0, 11.332)),
    ("C", (0.0, 11.332), (0.0, 15.713), (3.551, 19.264), (7.932, 19.264)),
    ("C", (7.932, 19.264), (12.313, 19.264), (15.864, 15.713), (15.864, 11.332)),
    ("L", (15.864, 11.332), (15.864, 4.533)),
    ("C", (15.864, 4.533), (15.864, 2.029), (13.835, 0.0), (11.332, 0.0)),
    ("C", (11.332, 0.0), (8.828, 0.0), (6.799, 2.029), (6.799, 4.533)),
    ("L", (6.799, 4.533), (6.799, 10.199)),
]


def bezier_points(p0, p1, p2, p3, steps=96):
    points = []
    for i in range(steps + 1):
        t = i / steps
        mt = 1 - t
        x = (
            mt ** 3 * p0[0]
            + 3 * mt ** 2 * t * p1[0]
            + 3 * mt * t ** 2 * p2[0]
            + t ** 3 * p3[0]
        )
        y = (
            mt ** 3 * p0[1]
            + 3 * mt ** 2 * t * p1[1]
            + 3 * mt * t ** 2 * p2[1]
            + t ** 3 * p3[1]
        )
        points.append((x, y))
    return points


def build_polyline():
    # Начинаем с первой точки пути: иначе первый отрезок (верхняя часть
    # левой линии) теряется и знак получается недописанным.
    points = [SEGMENTS[0][1]]
    current = SEGMENTS[0][1]
    for seg in SEGMENTS:
        if seg[0] == "L":
            points.append(seg[2])
            current = seg[2]
        else:
            curve = bezier_points(current, seg[2], seg[3], seg[4])
            points.extend(curve[1:])
            current = seg[4]
    return points


def render_logo(size, supersample=4):
    """Рисует сам знак (обводка) в квадрате size x size."""
    big = size * supersample
    image = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)

    # Знак вписан в квадрат с полями так, чтобы он занималLOGO_SCALE от края.
    scale = (big * LOGO_SCALE) / VIEW_H
    offset_x = (big - VIEW_W * scale) / 2
    offset_y = (big - VIEW_H * scale) / 2
    half = STROKE / 2

    def to_px(point):
        return (
            offset_x + (point[0] + half) * scale,
            offset_y + (point[1] + half) * scale,
        )

    polyline = [to_px(p) for p in build_polyline()]
    width = max(1, int(round(STROKE * scale)))
    radius = width / 2

    # Обводка рисуется «кистью» из кругов: так скругления получаются ровными,
    # без артефактов на стыках сегментов.
    for index in range(len(polyline) - 1):
        x0, y0 = polyline[index]
        x1, y1 = polyline[index + 1]
        length = math.hypot(x1 - x0, y1 - y0)
        steps = max(1, int(length / max(1.0, radius * 0.35)))
        for step in range(steps + 1):
            t = step / steps
            x = x0 + (x1 - x0) * t
            y = y0 + (y1 - y0) * t
            draw.ellipse(
                [x - radius, y - radius, x + radius, y + radius],
                fill=STROKE_COLOR,
            )

    return image.resize((size, size), Image.LANCZOS)


def render(size, supersample=4):
    """Иконка приложения: тёмная подложка со скруглением + белый знак."""
    big = size * supersample
    image = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)

    radius = int(round(big * PLATE_RADIUS))
    draw.rounded_rectangle(
        [0, 0, big - 1, big - 1],
        radius=radius,
        fill=PLATE_COLOR,
    )

    logo = render_logo(big, supersample=1)
    image.alpha_composite(logo)
    return image.resize((size, size), Image.LANCZOS)


def main():
    os.makedirs(ICON_DIR, exist_ok=True)

    render(512).save(os.path.join(ICON_DIR, "icon.png"))
    render(256).save(os.path.join(ICON_DIR, "128x128@2x.png"))
    render(128).save(os.path.join(ICON_DIR, "128x128.png"))
    render(32).save(os.path.join(ICON_DIR, "32x32.png"))

    base = render(256)
    base.save(
        os.path.join(ICON_DIR, "icon.ico"),
        format="ICO",
        sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
    )

    for name in sorted(os.listdir(ICON_DIR)):
        path = os.path.join(ICON_DIR, name)
        print(f"{name}: {os.path.getsize(path)} байт")


if __name__ == "__main__":
    main()
