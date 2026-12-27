#!/usr/bin/env bash
# Windows 产线总入口（MSVC stable-x86_64-pc-windows-msvc 单文件构建：7-Zip + PP-OCRv5）：
#   bash build_cli/windows/build.sh              # 全流程：7-Zip 静态库 + PP-OCRv5 权重 → Rust release → PE DLL 校验
#   bash build_cli/windows/build.sh deps         # 仅准备 7-Zip 静态库与 PP-OCRv5 权重（幂等缓存）
#   bash build_cli/windows/build.sh build        # 仅 Rust release 构建与 PE 导入表校验
#   bash build_cli/windows/build.sh ffmpeg-deps  # 可选（MSYS2/UCRT64）：构建编码器全家 + FFmpeg n9.0（待 build.rs 接线）
# 产物：bin/zpack.exe（仅 Windows 系统出厂 / MSVC UCRT 运行时 DLL，零第三方 DLL）。
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
PREFIX="$HERE/prefix"
MODE="${1:-all}"

case "$MODE" in
  deps|build|all|ffmpeg-deps) ;;
  -h|--help)
    sed -n '2,7p' "$0" | sed 's/^# \{0,1\}//'
    exit 0
    ;;
  *)
    echo "用法: $0 [deps|build|all|ffmpeg-deps]" >&2
    exit 1
    ;;
esac

cd "$ROOT"

# 提取 PE 可执行文件的导入 DLL 名（每行一个）：优先 MSVC dumpbin，其次 objdump
list_pe_imports() {
  local target_exe="$1"
  if command -v objdump >/dev/null 2>&1; then
    objdump -p "$target_exe" | awk '/DLL Name:/ {print $3}' | tr -d '\r'
    return 0
  fi

  local vcvars="${ZPACK_VCVARS64:-}"
  local vswhere="/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe"
  if [ -z "$vcvars" ] && [ -x "$vswhere" ]; then
    local vs_install
    vs_install="$("$vswhere" -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath | tr -d '\r')"
    if [ -n "$vs_install" ]; then
      vcvars="$(cygpath -u "$vs_install")/VC/Auxiliary/Build/vcvars64.bat"
    fi
  fi
  if [ -z "$vcvars" ] || [ ! -f "$vcvars" ]; then
    echo "✗ 未找到 objdump 或 MSVC dumpbin（vcvars64.bat），无法校验 PE 导入表" >&2
    return 1
  fi

  local vcvars_win target_win probe_dir probe_cmd probe_out
  vcvars_win="$(cygpath -w "$vcvars")"
  target_win="$(cygpath -w "$target_exe")"
  probe_dir="$ROOT/dev_temp/pe-audit"
  mkdir -p "$probe_dir"
  probe_cmd="$probe_dir/dump-imports.cmd"
  probe_out="$probe_dir/imports.txt"
  cat <<EOF | sed 's/$/\r/' > "$probe_cmd"
@echo off
call "$vcvars_win" >nul
if errorlevel 1 exit /b 2
dumpbin /NOLOGO /DEPENDENTS "$target_win" > "$(cygpath -w "$probe_out")"
exit /b %errorlevel%
EOF
  (cd "$probe_dir" && cmd.exe //c "$(basename "$probe_cmd")")
  tr -d '\r' < "$probe_out" | awk '/^[[:space:]]+[^[:space:]]+\.[Dd][Ll][Ll][[:space:]]*$/ {gsub(/^[[:space:]]+|[[:space:]]+$/, ""); print}'
}

run_deps() {
  echo "── 1/2 准备官方 7-Zip 25.01 C++ 静态库（MSVC /MD，已剥离 RAR）──"
  bash "$HERE/sevenzip_static.sh"

  echo "── 2/2 准备 PP-OCRv5-mobile 内置离线 OCR 权重 ──"
  local ocr_dir="${ZPACK_OCR_MODEL_DIR:-$ROOT/build_cli/ocr/prefix/ppocrv5-mobile}"
  if [ -f "$ocr_dir/det.mnn" ] && [ -f "$ocr_dir/rec.mnn" ] && [ -f "$ocr_dir/dict.txt" ]; then
    echo "✓ PP-OCRv5-mobile 权重已就绪（跳过）"
  else
    bash "$ROOT/build_cli/ocr/fetch_models.sh"
  fi
}

run_build() {
  export ZPACK_SEVENZ_PREFIX="$PREFIX"
  echo "── Rust release 构建（x86_64-pc-windows-msvc）──"
  cargo build --release -p zpack --target x86_64-pc-windows-msvc
  mkdir -p bin
  cp target/x86_64-pc-windows-msvc/release/zpack.exe bin/zpack.exe

  echo "── PE 导入表校验（仅 Windows 系统出厂 / MSVC UCRT DLL）──"
  local imports bad_dlls
  imports="$(list_pe_imports "$ROOT/bin/zpack.exe")"
  if [ -z "$imports" ]; then
    echo "✗ PE 导入表解析为空，拒绝放行" >&2
    exit 1
  fi
  bad_dlls="$(printf '%s\n' "$imports" | grep -viE '^(kernel32|ntdll|user32|advapi32|ws2_32|secur32|shlwapi|shell32|ole32|oleaut32|combase|uuid|psapi|gdi32|vfw32|avicap32|userenv|bcrypt|bcryptprimitives|crypt32|mfuuid|strmiids|ncrypt|rpcrt4|propsys|imm32|winmm|version|cfgmgr32|setupapi|api-ms-win-.*|ext-ms-win-.*|ucrtbase|msvcrt|vcruntime140|vcruntime140_1)\.dll$' || true)"
  if [ -n "$bad_dlls" ]; then
    echo "✗ 非系统出厂 DLL 入链：" >&2
    printf '  %s\n' $bad_dlls >&2
    exit 1
  fi
  echo "✓ DLL 全部为系统出厂 / MSVC UCRT（共 $(printf '%s\n' "$imports" | wc -l | tr -d ' ') 项）"
  echo "✓ $ROOT/bin/zpack.exe（$(du -h bin/zpack.exe | cut -f1)）"
}

case "$MODE" in
  deps)
    run_deps
    ;;
  build)
    run_build
    ;;
  all)
    run_deps
    run_build
    ;;
  ffmpeg-deps)
    export PATH="/ucrt64/bin:$PATH"
    if [ -f "$PREFIX/lib/libavcodec.a" ] && [ -f "$PREFIX/lib/libzpack_ffmpeg_cli.a" ]; then
      echo "✓ FFmpeg deps prefix 已就绪（跳过）"
    else
      bash "$HERE/deps_static.sh"
    fi
    ;;
esac
