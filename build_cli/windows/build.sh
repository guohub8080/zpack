#!/usr/bin/env bash
# Windows 产线总入口（MSYS2/UCRT64 工具链；Rust 单文件构建）：
#   bash build_cli/windows/build.sh        # 全流程：编码器全家 → FFmpeg n9.0 → Rust release → DLL 校验
#   bash build_cli/windows/build.sh deps   # 仅依赖产线（prefix 幂等缓存，重跑秒过）
#   bash build_cli/windows/build.sh build  # 仅 Rust release 构建
# 前置（一次性）：MSYS2/UCRT64 工具链——
#   /c/msys64/usr/bin/bash -lc "pacman -S --needed git make perl diffutils mingw-w64-ucrt-x86_64-{toolchain,cmake,nasm,pkgconf,libiconv,rust}"
# 产物：bin/zpack.exe（仅系统出厂 DLL；Windows 侧 7z/libav 与 Rust 链接闭环待实机首跑验证）。
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
PREFIX="$HERE/prefix"
MODE="${1:-all}"

export PATH="/ucrt64/bin:$PATH"

cd "$ROOT"

case "$MODE" in
deps|all)
  if [ -f "$PREFIX/lib/libavcodec.a" ] && [ -f "$PREFIX/lib/libzpack_ffmpeg_cli.a" ]; then
    echo "✓ deps prefix 已就绪（跳过）"
  else
    bash "$HERE/deps_static.sh"
  fi
  ;;
esac

case "$MODE" in
build|all)
  export ZPACK_FFMPEG_PREFIX="$PREFIX"
  cargo build --release -p zpack
  mkdir -p bin
  cp target/release/zpack.exe bin/zpack.exe

  echo "── DLL 依赖校验（仅系统出厂 DLL）──"
  BAD_DLL=$(objdump -p bin/zpack.exe | grep "DLL Name" | grep -viE "kernel32|ntdll|user32|advapi32|ws2_32|secur32|shlwapi|shell32|ole32|oleaut32|uuid|psapi|gdi32|vfw32|avicap32|userenv|bcrypt|crypt32|mfuuid|strmiids|ncrypt|api-ms-win|ucrtbase|msvcrt" || true)
  if [ -n "$BAD_DLL" ]; then
    echo "✗ 非出厂 DLL 入链：$BAD_DLL"
    exit 1
  fi
  echo "✓ DLL 全部系统出厂"
  echo "✓ $ROOT/bin/zpack.exe（$(du -h bin/zpack.exe | cut -f1)）"
  ;;
*) echo "用法: $0 [deps|build|all]" >&2; exit 1 ;;
esac
