#!/usr/bin/env python3
"""Beam 图标：SVG 主稿生成器。

## Concept

源特征：**用户真的会敲下 `->` 这两个字符**。ASCII 里它由「一个短横」+「一个尖括号」
两部分组成，中间**有间隙**。上一版把两者连成一条连续路径画，结果读作一个通用箭头，
丢掉了「这是输入框里敲出来的那个符号」这层识别特征。

所以现在：**横杆和 chevron 是两个独立笔画，中间留 gap**。gap 就是本图标的 landmark。

## 两个 Master

- `mark`  —— 圆角方块 + `->`，用于窗口类图标 / 任务栏 / Alt-Tab（品牌标记）
- `tray`  —— 只有 `->`，透明底，用于托盘 16px（系统托盘惯例是纯字形，
             放实心方块等于浪费整个 16px 槽位）

每个 master 各出 24 与 256 两档：16/24px 用 24 档（线更粗、gap 按比例放大），
32px+ 用 256 档。直接缩放会让 16px 的 gap 和箭尖一起糊掉。

## 配色（用户偏好：蓝黑为主）

NAVY #17233C 蓝黑主色；对深色任务栏(#1f1f1f)和大面积白底都能拉开层次
（上一版 #0E1626 比深色任务栏还暗，方块整个糊进背景 —— 这是被 Gallery 抓出来的）。

用法：python tools/gen_icon_svg.py
"""
import os

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
SRC = os.path.join(ROOT, "assets", "icon-src")

NAVY = "#17233C"        # 蓝黑，主色
NAVY_DEEP = "#0F1729"   # 更深一档，用于内层而不用于贴背景
BLUE = "#4C8DFF"        # 亮蓝，与窗口 accent 同族
RIM = "#3A5C9E"         # 方块边缘定义（叠在深色任务栏上时把轮廓拉出来）

# ── 几何参数：全部按「**上色后的边界**」定义，不再手写端点 ──────────────
#
# ⚠️ 两个已踩的坑：
# 1. `stroke-linecap="round"` 让每笔画向两端各鼓出 t/2，手写端点留 gap 会变成重叠；
# 2. 鼓出量同样会**超出 viewBox**，16px 帧的箭尖会被裁掉（实测画到 24.8 / 24）。
#
# 所以参数一律写成 painted_* （上色边界），生成时再反推几何端点。
#
# painted_left  横杆上色左边界
# painted_right 箭尖上色右边界（= 总宽）
# shaft_w       横杆上色宽度
# gap           两笔画之间的**可见缝隙**
# half          尖括号半高（上色）
MASTER = {
    # 16/24px 用：线更粗、总宽更满、gap 占得更明确
    "24": dict(grid=24, t=2.8, painted_left=1.6, painted_right=22.4,
               shaft_w=9.6, gap=2.2, half=4.6, tile=0.0, rad=0.0,
               rim_w=0.0),
    # 32px+ 用：比例更克制
    "256": dict(grid=256, t=24, painted_left=17, painted_right=239,
                shaft_w=102, gap=23, half=49, tile=10, rad=56, rim_w=2.6),
}


def geom(g):
    """从 painted_* 反推几何端点。返回 dict(x0, x1, chev_x, tip, t, ...)。

    上色边界 = 几何端点 ± t/2（圆帽）。三段横向关系：
        painted_left |--shaft_w--| gap |--chev_span--| painted_right
    """
    t = g["t"]
    r = t / 2
    x0 = g["painted_left"] + r                  # 横杆几何起点
    x1 = g["painted_left"] + g["shaft_w"] - r   # 横杆几何终点
    chev_painted_left = g["painted_left"] + g["shaft_w"] + g["gap"]
    chev_x = chev_painted_left + r              # 尖括号上色左边界 → 几何左端
    tip = g["painted_right"] - r                # 箭尖几何点
    return dict(x0=x0, x1=x1, chev_x=chev_x, tip=tip, t=t)


def tile(g, fill, rim=None):
    """圆角方块（mark 用）。rim 描一圈，把方块边界从深色任务栏里分离出来。"""
    i, r = g["tile"], g["rad"]
    if i <= 0 or r <= 0:
        return ""
    side = g["grid"] - 2 * i
    stroke = ""
    if rim and g.get("rim_w"):
        stroke = f' stroke="{rim}" stroke-width="{g["rim_w"]:.2f}"'
    return (
        f'<rect x="{i:.1f}" y="{i:.1f}" width="{side:.1f}" height="{side:.1f}" '
        f'rx="{r:.1f}" ry="{r:.1f}" fill="{fill}"{stroke}/>'
    )


def arrow(g, color):
    """`->`：横杆 + 尖括号，**两段独立路径，中间 gap 可见**。

    几何全部来自 `geom(g)` 的反推结果，所以上色后的尺寸与 `MASTER` 里声明的
    painted_* 严格一致 —— 不会出现「手写端点叠在一起」或「箭尖超出 viewBox」。
    """
    cy = g["grid"] / 2
    q = geom(g)
    half = g["half"]

    shaft = f'M{q["x0"]:.2f} {cy:.2f} H{q["x1"]:.2f}'
    chev = (
        f'M{q["chev_x"]:.2f} {cy - half:.2f} '
        f'L{q["tip"]:.2f} {cy:.2f} '
        f'L{q["chev_x"]:.2f} {cy + half:.2f}'
    )
    style = (
        f'fill="none" stroke="{color}" stroke-width="{q["t"]:.2f}" '
        f'stroke-linecap="round" stroke-linejoin="round"'
    )
    return f'<path d="{shaft}" {style}/><path d="{chev}" {style}/>'


def svg(g, body):
    """独立 Export：不带 style 等宿主属性（gallery/audit 会报 unsupported attribute）。"""
    n = g["grid"]
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{n}" height="{n}" '
        f'viewBox="0 0 {n} {n}">\n  {body}\n</svg>\n'
    )


# ── 品牌标记：圆角方块 + -> ──────────────────────────────────────────
def mark(g):
    return tile(g, NAVY, RIM) + arrow(g, BLUE)


# ── 托盘：纯字形，两种底色都要清楚 ──────────────────────────────────
def tray(g):
    return arrow(g, BLUE)


DESIGNS = {
    "mark": mark,
    "tray": tray,
}

MASTERS = {
    "256": MASTER["256"],
    "24": MASTER["24"],
}


def write_all():
    os.makedirs(SRC, exist_ok=True)
    for dname, fn in DESIGNS.items():
        for mname, g in MASTERS.items():
            p = os.path.join(SRC, f"beam-{dname}-{mname}.svg")
            with open(p, "w", encoding="utf-8", newline="\n") as f:
                f.write(svg(g, fn(g)))
            print("wrote", p)


if __name__ == "__main__":
    write_all()
