#!/usr/bin/env bash
# mac 完整版产线：静态 libav + 官方 7-Zip + ffmpeg/ffprobe CLI 进程内直调库 → Rust release 单文件。
# 产物 bin/zpack：单文件自包含（全部归档/图片/PDF/Office/媒体/刻录能力 + zpack ffmpeg 透传），裸机可跑。
# 首次运行自动触发 ffmpeg_static.sh / sevenzip_static.sh（prefix 幂等复用）。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)" && cd "$ROOT/../.."
PREFIX="$ROOT/prefix"

[ -f "$PREFIX/bin/ffmpeg" ] && [ -f "$PREFIX/lib/libzpack_ffmpeg_cli.a" ] || bash "$ROOT/ffmpeg_static.sh"
[ -f "$PREFIX/lib/libzpack_7zcli.a" ] || bash "$ROOT/sevenzip_static.sh"
[ -f "$PREFIX/lib/libzpack_ffprobe_cli.a" ] || bash "$ROOT/ffprobe_static.sh" \
  || echo "提示：ffprobe 直调库没有铸成（需要 build_cli/mac/src/ffmpeg 的对象在）"

OCR_DIR="${ZPACK_OCR_MODEL_DIR:-$ROOT/../ocr/prefix/ppocrv5-mobile}"
if [ ! -f "$OCR_DIR/det.mnn" ] || [ ! -f "$OCR_DIR/rec.mnn" ] || [ ! -f "$OCR_DIR/dict.txt" ]; then
  bash "$ROOT/../ocr/fetch_models.sh"
fi

echo "── Rust 静态链接构建（release）──"
export ZPACK_FFMPEG_PREFIX="$PREFIX"
cargo build --release -p zpack
mkdir -p bin
cp target/release/zpack bin/zpack

echo "── 校验零非系统动态依赖（brew 必须归零）──"
dynamic_count=$(otool -L bin/zpack | grep -c "/opt/homebrew" || true)
if [ "$dynamic_count" != "0" ]; then
  echo "✗ 仍链接 brew 动态库 $(otool -L bin/zpack | grep '/opt/homebrew' | head -5)"
  exit 1
fi
echo "✓ 零 brew 动态依赖"

echo "── 产物 ──"
du -h bin/zpack | awk '{print "  bin/zpack: "$1}'
otool -L bin/zpack | tail -n +2 | awk '{print "  动态依赖:", $1}'
echo "✓ 完成（Rust 单文件完整版：7z + libav + ffmpeg/ffprobe CLI 进程内直调，零释放）"
