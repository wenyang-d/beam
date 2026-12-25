#!/usr/bin/env python3
"""把 SVG Master 栅格化成 ICO（供 icon.rs 内嵌）。

## 为什么用 Chrome 而不是 PIL 的渲染

图标要「按 Use size 渲染后再判断」，而 PIL 没有 SVG 能力。
本机没有 rsvg / inkscape / magick，但 Chrome 一定在 —— 用 headless Chrome 按**精确像素
尺寸**截透明图，就是浏览器真实渲染结果，也就是用户在托盘里看到的那一版。

## 每档尺寸用哪个 master

- 16 / 24 / 32 / 48  -> `beam-tray-24.svg`（纯字形，托盘惯例，占满整个槽位）
- 64 / 128 / 256     -> `beam-tray-256.svg`（比例更克制）
`mark` 系列（圆角方块）只给窗口类图标，也在这里一并导出。

## 产出

`assets/beam-tray.ico`、`assets/beam-mark.ico`，各自 7 帧。
帧编码：<=64px 用 DIB、>=128px 用 PNG（原因见 icon.rs 的注释与 ico_writer.py）。
"""
import os
import subprocess
import sys
import tempfile

CHROME_CANDIDATES = [
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    os.path.expandvars(r"%LOCALAPPDATA%\Google\Chrome\Application\chrome.exe"),
]

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
SRC = os.path.join(ROOT, "assets", "icon-src")
ASSETS = os.path.join(ROOT, "assets")

SIZES = [16, 24, 32, 48, 64, 128, 256]
SMALL_MASTER = 24          # <= 该尺寸用 24 档 master

sys.path.insert(0, HERE)
from ico_writer import write_ico  # noqa: E402  （DIB/PNG 帧写入）


def chrome():
    for p in CHROME_CANDIDATES:
        if os.path.exists(p):
            return p
    raise SystemExit("找不到 Chrome，无法栅格化 SVG")


def render(svg_path, px, out_png):
    """按 px 渲染透明背景 PNG。"""
    svg = open(svg_path, encoding="utf-8").read()
    n = int(svg.split('width="', 1)[1].split('"', 1)[0])
    svg = svg.replace(f'width="{n}" height="{n}"', f'width="{px}" height="{px}"', 1)
    with tempfile.TemporaryDirectory() as tmp:
        html = os.path.join(tmp, "a.html")
        with open(html, "w", encoding="utf-8") as f:
            f.write('<html><body style="margin:0;padding:0;background:transparent">')
            f.write(svg)
            f.write("</body></html>")
        subprocess.run(
            [
                chrome(),
                "--headless",
                "--disable-gpu",
                "--hide-scrollbars",
                "--default-background-color=00000000",
                "--force-device-scale-factor=1",
                f"--window-size={px},{px}",
                "--virtual-time-budget=1500",
                f"--screenshot={out_png}",
                "file:///" + html.replace("\\", "/"),
            ],
            capture_output=True,
            check=True,
        )


def build(name):
    from PIL import Image

    pairs = []
    with tempfile.TemporaryDirectory() as tmp:
        for px in SIZES:
            master = SMALL_MASTER if px <= SMALL_MASTER else 256
            svg_path = os.path.join(SRC, f"beam-{name}-{master}.svg")
            png = os.path.join(tmp, f"{name}-{px}.png")
            render(svg_path, px, png)
            im = Image.open(png).convert("RGBA")
            if im.size != (px, px):
                im = im.crop((0, 0, px, px))
            pairs.append((px, im))
            print(f"  {name}@{px} <- beam-{name}-{master}.svg")

    out = os.path.join(ASSETS, f"beam-{name}.ico")
    write_ico(out, pairs)
    print("wrote", out)
    return pairs


if __name__ == "__main__":
    os.makedirs(ASSETS, exist_ok=True)
    for n in ("tray", "mark"):
        build(n)
