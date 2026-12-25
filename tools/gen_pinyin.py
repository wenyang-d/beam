# -*- coding: utf-8 -*-
"""生成拼音首字母静态表：CJK 基本块内的稠密字节表（O(1) 查表）。
输出 src/pinyin_table.rs
"""
from pypinyin import pinyin, Style
import sys

BASE = 0x4E00
TOP = 0x9FA6  # CJK Unified Ideographs 基本块上界（不含）

chars = []
for hi in range(0xB0, 0xF8):
    for lo in range(0xA1, 0xFF):
        try:
            ch = bytes([hi, lo]).decode('gb2312')
        except UnicodeDecodeError:
            continue
        if len(ch) == 1 and BASE <= ord(ch) < TOP:
            chars.append(ch)
chars = sorted(set(chars), key=ord)
print(f"chars: {len(chars)}", file=sys.stderr)

table = bytearray(TOP - BASE)  # 0 = 未知
for ch in chars:
    try:
        py = pinyin(ch, style=Style.FIRST_LETTER, errors='ignore')
        ini = py[0][0].lower() if py and py[0] and py[0][0] else ''
    except Exception:
        ini = ''
    if ini and ini.isalpha() and len(ini) == 1:
        table[ord(ch) - BASE] = ord(ini)

filled = sum(1 for b in table if b)
print(f"filled: {filled} / {len(table)}", file=sys.stderr)

# 以 16 字节一行输出，便于阅读
lines = [
    "// 由 tools/gen_pinyin.py 自动生成，请勿手工修改。",
    "// CJK 基本块（U+4E00 起）每个码点一个字节的拼音首字母表，0 表示未知。",
    "",
    f"pub const PINYIN_BASE: u32 = 0x{BASE:04X};",
    "",
    "pub static PINYIN_TABLE: &[u8] = &[",
]
for i in range(0, len(table), 16):
    chunk = table[i:i + 16]
    row = ", ".join(f"0x{b:02X}" if b else "0" for b in chunk)
    lines.append(f"    {row},")
lines.append("];")
lines.append("")

with open('src/pinyin_table.rs', 'w', encoding='utf-8', newline='\n') as f:
    f.write('\n'.join(lines))
print("written", file=sys.stderr)
