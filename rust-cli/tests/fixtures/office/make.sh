#!/usr/bin/env bash
# office 家族的合成样本：旧格式 Office 文档（doc / xls / ppt），全是机器造的，不含任何人的文档。
#
#   legacy.doc   textutil 从 src.html 转出的 Word 97 文档：一个标题、一段中英文混排的正文
#                （HTML 里必须声明 charset——不声明的话 textutil 按 Latin-1 读，中文进文档就是乱码）
#   sheet.xls    LibreOffice 从 sheet.csv 转出的 Excel 97 工作簿：name / score 两列三行
#   slides.ppt   LibreOffice 从 slides.fodp 转出的 PowerPoint 97 演示：两页，各一个文本框
#
# 需要 macOS 的 textutil 与 LibreOffice（缺省看 /Applications，装在别处给 LO_BIN）。
# 内容确定：textutil 两次产出逐字节相同（连时区都无关）；LibreOffice 连着跑两次也相同——
# 但它会把文档属性里的时间写成生成时刻，隔一阵再生成不保证还一样。入库的这一份是基准，
# 测试与差分都按它来；重跑之后不一样的话以入库的为准（或者有意更新它）。
#
# 用法：bash make.sh
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
LO_BIN="${LO_BIN:-/Applications/LibreOffice.app/Contents/MacOS/soffice}"
command -v textutil >/dev/null || { echo "✗ 需要 macOS 的 textutil"; exit 1; }
[ -x "$LO_BIN" ] || { echo "✗ 找不到 LibreOffice：给 LO_BIN 指到 soffice"; exit 1; }

cd "$HERE"
textutil -convert doc -output legacy.doc src.html
"$LO_BIN" --headless --convert-to xls --outdir "$HERE" sheet.csv >/dev/null 2>&1
"$LO_BIN" --headless --convert-to ppt --outdir "$HERE" slides.fodp >/dev/null 2>&1
ls -l legacy.doc sheet.xls slides.ppt
