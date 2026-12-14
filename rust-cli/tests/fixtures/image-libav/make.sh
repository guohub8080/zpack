#!/bin/bash
# 图片引擎端到端测试的夹具（rust-cli/tests/image_libav.rs）：全是合成的小图，来历逐个记在这里。
# 造一遍要本机有 ImageMagick（magick）、libtiff（tiffcp）、libjpeg-turbo（cjpeg）、macOS 的 sips、ffmpeg、
# 带 OpenCV 的 python3（cv2，libavif 的写手），以及 Rust 版 zpack（内置的 ffmpeg 造 EXR / HDR / JPEG XL）。
# 夹具已经入库，平时不用重造；内容确定——同一个版本的工具重造出来字节相同（2026-12-10 实测）。
# 用法：bash make.sh        （zpack 不在缺省位置时用 ZPACK=<路径> 指过去）
set -eu
cd "$(dirname "$0")"
export PATH="/opt/homebrew/bin:$PATH"
PY=/Library/Frameworks/Python.framework/Versions/3.12/bin/python3
ZPACK="${ZPACK:-$(cd "$(dirname "$0")/../../../.." && pwd)/target/debug/zpack}"   # 仓库根下的 Rust 版

# ── 源图（期望像素）。PNG 一律不由 ImageMagick 写：它给 PNG 带时间块（tIME 与 date:* 的 tEXt），每次造出来字节都不同 ──
"$PY" - <<'PYEOF'
import cv2
import numpy as np
from PIL import Image

# 64×32 的双级图：黑底、每 4 行一条白线、每 8 列一条白线
lines = np.zeros((32, 64), np.uint8)
lines[::4, :] = 255
lines[:, ::8] = 255
Image.fromarray(255 - lines).convert("1").save("bilevel-source.png")
Image.fromarray(255 - lines).convert("1").save("bilevel.png")

# 1100×300 的平滑渐变：sips 把它切成三块 512×512（多块拼的 HEIC）；没有细线条，有损编码的差在个位数
grid_x, grid_y = np.meshgrid(np.arange(1100), np.arange(300))
grid = np.dstack([
    (grid_x * 255 // 1099).astype(np.uint8),
    (grid_y * 255 // 299).astype(np.uint8),
    np.full((300, 1100), 128, np.uint8),
])
Image.fromarray(grid, "RGB").save("grid-source.png")

# 16×16 的 RGB 渐变
x, y = np.meshgrid(np.arange(16), np.arange(16))
gradient = np.dstack([(x * 16).astype(np.uint8), (y * 16).astype(np.uint8), ((x + y) * 8).astype(np.uint8)])
Image.fromarray(gradient, "RGB").save("rgb16.png")
Image.fromarray(gradient, "RGB").save("rgb16.ppm")

# 24×16 的四色块：左上红、右上绿、左下蓝、右下白（HEIC 的方向用例看四个角）
blocks = np.zeros((16, 24, 3), np.uint8)
blocks[:8, :12], blocks[:8, 12:] = (220, 30, 30), (30, 200, 30)
blocks[8:, :12], blocks[8:, 12:] = (30, 30, 220), (240, 240, 240)
Image.fromarray(blocks, "RGB").save("heic-source.png")

# 24×16 的透明图：颜色是渐变，alpha 从顶行的 255 降到底行的 0
columns, rows = np.meshgrid(np.arange(24), np.arange(16))
alpha = np.dstack([
    (columns * 10).astype(np.uint8),
    (rows * 16).astype(np.uint8),
    ((columns + rows) * 6).astype(np.uint8),
    (255 - rows * 17).astype(np.uint8),
])
cv2.imwrite("alpha-source.png", alpha)

# 64×48 的平滑渐变：有损 JPEG 的源图——没有细线条与饱和色块，质量 90 的差在个位数
xs, ys = np.meshgrid(np.arange(64), np.arange(48))
smooth = np.dstack([
    (xs * 4).astype(np.uint8),
    (ys * 5).astype(np.uint8),
    np.clip((xs + ys) * 2 + 40, 0, 255).astype(np.uint8),
])
Image.fromarray(smooth, "RGB").save("smooth.png")
Image.fromarray(smooth, "RGB").save("smooth.ppm")
PYEOF
# 96×64 的测试图：ffmpeg 的 testsrc2
ffmpeg -v error -y -f lavfi -i "testsrc2=size=96x64:duration=1" -frames:v 1 -pix_fmt rgb24 rgb96.ppm
ffmpeg -v error -y -i rgb96.ppm rgb96.png
magick bilevel-source.png -type bilevel -compress none src-bilevel.tif
magick rgb16.png -compress none rgb16.tif

# ── TIFF：传真与位序（tiffcp = libtiff 的写手）──
tiffcp -c g3:1d src-bilevel.tif fax-1d.tif                 # 一维 Group 3：缺口读取器自己解
tiffcp -c g3:2d src-bilevel.tif fax-2d.tif                 # 二维 Group 3：交给内置 FFmpeg
tiffcp -c g3:2d -f lsb2msb src-bilevel.tif fax-2d-lsb.tif  # 二维 + 低位在前
tiffcp -c lzw -f lsb2msb src-bilevel.tif lsb-lzw.tif       # 低位在前（FillOrder=2）：内存里归一
tiffcp -c packbits -f lsb2msb src-bilevel.tif lsb-packbits.tif
tiffcp -c lzma rgb16.tif lzma-xz.tif                       # LZMA：libtiff 4.6 起每根条带是一条 .xz 流

# ── JPEG（cjpeg = libjpeg-turbo 的写手）──
cjpeg -lossless 1 -outfile lossless.jpg rgb16.ppm
cjpeg -precision 12 -lossless 1 -outfile lossless-12.jpg rgb16.ppm   # 12 位的无损：按精度折回 8 位
cjpeg -sample 3x1 -q 90 -outfile sample-3x1.jpg smooth.ppm           # 横向采样因子 3
cjpeg -precision 12 -sample 2x2 -q 90 -outfile huffman-12.jpg smooth.ppm
cjpeg -arithmetic -q 90 -outfile arith.jpg smooth.ppm                # 算术编码：哪边都不支持

# ── HEIC（macOS 的 sips）；irot 的角度字节就地改，盒子大小不变 ──
sips -s format heic heic-source.png --out straight.heic >/dev/null 2>&1
sips -s format heic alpha-source.png --out alpha.heic >/dev/null 2>&1   # 带透明通道：容器里另有一张 alpha 辅助图
"$PY" - <<'PYEOF'
data = open("straight.heic", "rb").read()
at = data.index(b"irot")
assert data[at + 4] == 0, "sips 写的 irot 角度该是 0"
for angle in (1, 2, 3):   # 逆时针 90° 的个数 → EXIF Orientation 8 / 3 / 6
    changed = bytearray(data)
    changed[at + 4] = angle
    open("rotated-%d.heic" % angle, "wb").write(changed)
PYEOF

# ── 多块拼的 HEIC：1100×300 的平滑渐变（源图在上面造），sips 把它切成三块 512×512（ffprobe 报的是瓦片的尺寸）──
sips -s format heic grid-source.png --out grid.heic >/dev/null 2>&1

# ── AVIF（OpenCV 的 libavif，无损）──
"$PY" - <<'PYEOF'
import cv2
assert cv2.imwrite("alpha.avif", cv2.imread("alpha-source.png", cv2.IMREAD_UNCHANGED), [cv2.IMWRITE_AVIF_QUALITY, 100])
assert cv2.imwrite("plain.avif", cv2.imread("rgb16.png"), [cv2.IMWRITE_AVIF_QUALITY, 100])
PYEOF

# ── EXR / Radiance HDR / JPEG XL：Rust 版 zpack 自己的内置 ffmpeg 现造（产线带着 OpenEXR 与 libjxl 的编码器）──
[ -x "$ZPACK" ] || { echo "找不到 Rust 版 zpack（$ZPACK）——先 cargo build -p zpack，或用 ZPACK=<路径> 指过去" >&2; exit 1; }
BUILT_IN=("$ZPACK" __ffmpeg -v error -nostdin -y)
SDR_LAVFI="color=c=black:s=8x6,format=gbrpf32le,geq=r=0.5:g=0.25:b=0.75"        # SDR 值域：0.5 / 0.25 / 0.75
BRIGHT_LAVFI="color=c=0x404040:s=8x6,format=gbrpf32le,geq=r=4:g=2:b=1"           # 真 HDR：亮度 4 : 2 : 1
"${BUILT_IN[@]}" -f lavfi -i "$SDR_LAVFI" -frames:v 1 sdr.exr
"${BUILT_IN[@]}" -f lavfi -i "$BRIGHT_LAVFI" -frames:v 1 true.exr
"${BUILT_IN[@]}" -f lavfi -i "$BRIGHT_LAVFI" -frames:v 1 true.hdr
"${BUILT_IN[@]}" -i rgb16.png -frames:v 1 -c:v libjxl -distance 0 lossless.jxl  # 无损的 JPEG XL

# ── 坏文件 ──
"$PY" - <<'PYEOF'
import struct

# 截断的无损 JPEG（留六成）
lossless = open("lossless.jpg", "rb").read()
open("lossless-truncated.jpg", "wb").write(lossless[: len(lossless) * 6 // 10])

# 翻坏一个字节的二维传真：第一根条带开头算起第 48 个字节——会让解码器报「Incorrect code」
data = bytearray(open("fax-2d.tif", "rb").read())
order = "<" if data[:2] == b"II" else ">"
directory = struct.unpack(order + "I", data[4:8])[0]
count = struct.unpack(order + "H", data[directory:directory + 2])[0]
entries = [struct.unpack(order + "HHII", data[directory + 2 + 12 * idx: directory + 14 + 12 * idx]) for idx in range(count)]
_, _, size, value = next(entry for entry in entries if entry[0] == 273)
first_strip = value if size == 1 else struct.unpack(order + "I", data[value:value + 4])[0]
data[first_strip + 48] ^= 0x01
open("fax-2d-flipped.tif", "wb").write(data)
PYEOF

rm -f rgb16.ppm rgb96.ppm smooth.ppm src-bilevel.tif rgb16.tif bilevel-source.png
ls -l
