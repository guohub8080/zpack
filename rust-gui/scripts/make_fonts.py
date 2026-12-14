#!/usr/bin/env python3
"""生成 rust-gui 内嵌的字体文件（assets/fonts/）。

MiSans：NSH 把字重量化成九档（mac 上 450–549 一律按 Medium 画），没有任意字重
可填。zpack 的正文字重是 450（ui/gui/DESIGN.md），所以不用可变字体裸注册，而是在
一个家族里放四张静态实例（450 / 520 / 630 / 700）：Regular / Medium / Semibold /
Bold 四档请求于是都落在 zpack 自己定下的字重上。

JetBrains Mono：官方可变字体原样转 woff2，只换家族名。

家族名都带一个 Z：用户机器上常装着原版 MiSans（开发机上就有全套，JetBrains Mono
也有），同名家族会让 CoreText 在「内嵌的脸」和「装在系统里的脸」之间挑错——正文
变回偏细的原版。私有家族名保证落到的永远是这里生成的脸。

输入是 rust-gui/assets/fonts-src/ 里的源文件（已入库）。
需要 fontTools 与 brotli：

    python3 scripts/make_fonts.py
"""

import gzip
import io
from pathlib import Path

from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

# 仓库根 / 输入 / 输出
SOURCE_DIR = Path(__file__).resolve().parent.parent / "assets" / "fonts-src"
OUTPUT_DIR = Path(__file__).resolve().parent.parent / "assets" / "fonts"

# MiSans：家族名、文件名与 PostScript 名用的写法、四张脸（子族名、wght 轴取值、是否粗体）
FAMILY = "MiSans Z"
FILE_FAMILY = "MiSansZ"
FACES = [
    ("Regular", 450, False),
    ("Medium", 520, False),
    ("Semibold", 630, False),
    ("Bold", 700, True),
]

# JetBrains Mono：名称记录里要换掉的两段家族名写法（家族名与 PostScript 名）
MONO_RENAMES = [("JetBrains Mono", "JetBrains Mono Z"), ("JetBrainsMono", "JetBrainsMonoZ")]

# 静态脸里不留的表：设计轴的说明（实例坐标已钉死）、可变字体的签名
DROPPED_TABLES = ("STAT", "DSIG")

# 改名要覆盖的 name 记录：平台、编码、语言、名称编号
PLATFORM_MAC, PLATFORM_WINDOWS = 1, 3
ENCODING_MAC_ROMAN, ENCODING_WINDOWS_UNICODE = 0, 1
LANGUAGE_MAC_ENGLISH, LANGUAGE_WINDOWS_EN_US = 0, 0x409
NAME_FAMILY, NAME_SUBFAMILY, NAME_FULL, NAME_POSTSCRIPT = 1, 2, 4, 6
NAME_TYPOGRAPHIC_FAMILY, NAME_TYPOGRAPHIC_SUBFAMILY = 16, 17
NAME_WWS_FAMILY, NAME_WWS_SUBFAMILY, NAME_VARIATIONS_PREFIX = 21, 22, 25
NAME_IDS_TO_DROP = (NAME_WWS_FAMILY, NAME_WWS_SUBFAMILY, NAME_VARIATIONS_PREFIX)

# OS/2 fsSelection 与 head.macStyle 的位（掩码）
FS_SELECTION_ITALIC, FS_SELECTION_BOLD, FS_SELECTION_REGULAR = 1 << 0, 1 << 5, 1 << 6
MAC_STYLE_BOLD = 1 << 0


def set_name(font, name_id, value):
    """把某个名称编号的记录换成同一个值（两种记录形态各写一条）。"""
    font["name"].names = [record for record in font["name"].names if record.nameID != name_id]
    for platform, encoding, language in (
        (PLATFORM_MAC, ENCODING_MAC_ROMAN, LANGUAGE_MAC_ENGLISH),
        (PLATFORM_WINDOWS, ENCODING_WINDOWS_UNICODE, LANGUAGE_WINDOWS_EN_US),
    ):
        font["name"].setName(value, name_id, platform, encoding, language)


def rename_records(font, renames):
    """把全部名称记录里的家族名换掉（可变字体的实例名一并覆盖）。"""
    for record in font["name"].names:
        try:
            value = record.toUnicode()
        except UnicodeDecodeError:
            continue
        for old, new in renames:
            value = value.replace(old, new)
        record.string = value.encode(record.getEncoding(), "replace")


def make_face(variable, subfamily, weight, bold):
    """钉死 wght 轴，改成一族里的静态脸。"""
    font = instantiateVariableFont(variable, {"wght": weight}, updateFontNames=False)
    for table in DROPPED_TABLES:
        if table in font:
            del font[table]
    for name_id in NAME_IDS_TO_DROP:
        font["name"].names = [record for record in font["name"].names if record.nameID != name_id]

    set_name(font, NAME_FAMILY, FAMILY)
    set_name(font, NAME_SUBFAMILY, subfamily)
    set_name(font, NAME_FULL, f"{FAMILY} {subfamily}")
    set_name(font, NAME_POSTSCRIPT, f"{FILE_FAMILY}-{subfamily}")
    set_name(font, NAME_TYPOGRAPHIC_FAMILY, FAMILY)
    set_name(font, NAME_TYPOGRAPHIC_SUBFAMILY, subfamily)

    os2 = font["OS/2"]
    os2.usWeightClass = weight
    selection = os2.fsSelection & ~(FS_SELECTION_ITALIC | FS_SELECTION_BOLD | FS_SELECTION_REGULAR)
    selection |= FS_SELECTION_BOLD if bold else FS_SELECTION_REGULAR
    os2.fsSelection = selection
    mac_style = font["head"].macStyle & ~MAC_STYLE_BOLD
    if bold:
        mac_style |= MAC_STYLE_BOLD
    font["head"].macStyle = mac_style
    return font


def save_woff2(font, path):
    """写成 woff2，返回字节数。"""
    font.flavor = "woff2"
    font.save(path)
    return path.stat().st_size


def main():
    OUTPUT_DIR.mkdir(parents=True, exist_ok=True)
    with gzip.open(SOURCE_DIR / "MiSans-VF.ttf.gz") as source:
        data = source.read()

    total = 0
    for subfamily, weight, bold in FACES:
        font = make_face(TTFont(io.BytesIO(data)), subfamily, weight, bold)
        path = OUTPUT_DIR / f"{FILE_FAMILY}-{subfamily}.woff2"
        size = save_woff2(font, path)
        total += size
        print(f"{path.name}  wght={weight}  {size} 字节")

    mono = TTFont(SOURCE_DIR / "JetBrainsMono-VF.ttf")
    rename_records(mono, MONO_RENAMES)
    size = save_woff2(mono, OUTPUT_DIR / "JetBrainsMono-VF.woff2")
    print(f"JetBrainsMono-VF.woff2  {size} 字节")
    print(f"合计 {total + size} 字节")


if __name__ == "__main__":
    main()
