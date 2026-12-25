#!/usr/bin/env python3
"""ICO 帧写入：RGBA 帧列表 → .ico 文件。

从早期 `gen_icon.py` 里抽出来的唯一还在用的部分（那个文件已删，
它画的 PIL 箭头方案已被 SVG 主稿取代）。
矢量主稿在 `tools/gen_icon_svg.py`，栅格化在 `tools/rasterize_icon.py`。

⚠️ 帧编码有讲究（踩过）：
  * <=64px 用 **BMP/DIB 帧** —— `CreateIconFromResourceEx` 在运行时（托盘/窗口图标）
    只可靠支持 DIB，PNG 帧在部分系统上返回 NULL。
  * >=128px 用 **PNG 帧** —— 只有 Explorer 读文件图标时才支持 PNG，体积小很多。
`src/win/icon.rs` 里有一条单测（`small_frames_are_dib_not_png`）守着这个前提。
"""
import io
import struct


def write_ico(path, pairs):
    """写 ICO。`pairs` 是 [(边长, PIL.Image), ...]，按尺寸升序。"""
    blobs = []
    for n, im in pairs:
        if n <= 64:
            blobs.append((n, dib_frame(im)))
        else:
            buf = io.BytesIO()
            im.save(buf, format="PNG", optimize=True)
            blobs.append((n, buf.getvalue()))

    header = struct.pack("<HHH", 0, 1, len(blobs))
    offset = 6 + 16 * len(blobs)
    entries, payload = b"", b""
    for n, data in blobs:
        dim = 0 if n >= 256 else n          # ICO 里 256 记作 0
        entries += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset)
        payload += data
        offset += len(data)
    with open(path, "wb") as f:
        f.write(header + entries + payload)


def dib_frame(im):
    """RGBA → ICO 的 DIB 帧：BITMAPINFOHEADER(biHeight=2h) + BGRA + 1bpp AND 掩码。"""
    w, h = im.size
    src = im.convert("RGBA").load()

    # XOR 位图：32bpp BGRA，bottom-up（ICO 的 DIB 不预乘 alpha）
    xor = bytearray()
    for y in range(h - 1, -1, -1):
        for x in range(w):
            r, g, b, a = src[x, y]
            xor += bytes((b, g, r, a))

    # AND 掩码：1bpp，bottom-up，每行 4 字节对齐。透明像素置 1（留给旧系统）。
    stride = ((w + 31) // 32) * 4
    mask = bytearray()
    for y in range(h - 1, -1, -1):
        row = bytearray(stride)
        for x in range(w):
            if src[x, y][3] < 128:
                row[x // 8] |= 0x80 >> (x % 8)
        mask += row

    bih = struct.pack(
        "<IiiHHIIiiII",
        40,          # biSize
        w,           # biWidth
        h * 2,       # biHeight（XOR + AND 双高位图）
        1,           # biPlanes
        32,          # biBitCount
        0,           # biCompression = BI_RGB
        len(xor) + len(mask),
        0, 0, 0, 0,
    )
    return bih + bytes(xor) + bytes(mask)
