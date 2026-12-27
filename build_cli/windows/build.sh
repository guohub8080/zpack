#!/usr/bin/env bash
# Windows 全静态单文件 + Tauri NSIS 桌面安装包产线总入口（MSYS2/UCRT64 全内嵌 FFmpeg n9.0 + FFprobe n9.0 + 7-Zip 25.01 + PP-OCRv5 + IMAPI2）：
#   bash build_cli/windows/build.sh            # 全流程：静态依赖 → 全功能单文件 bin/zpack.exe →（若装有 Node/pnpm）NSIS 桌面安装包
#   bash build_cli/windows/build.sh deps       # 仅准备 7-Zip + 编码器全家 + FFmpeg/FFprobe n9.0 + PP-OCRv5 权重（幂等缓存）
#   bash build_cli/windows/build.sh build      # 仅 Rust release 单文件构建 + PE DLL 白名单校验 + 内嵌能力冒烟
#   bash build_cli/windows/build.sh installer  # 构建 Tauri 2 Windows NSIS 桌面安装包（自动捆绑 bin/zpack.exe → bin/zpack-windows-x86_64-setup.exe）
#   bash build_cli/windows/build.sh msvc-cli   # 仅 MSVC 最小单文件回退构建（无 FFmpeg，仅供调试对比）
#
# 支持直接在 Git Bash、PowerShell bash 或 MSYS2 UCRT64 终端执行：若当前不在 MSYS2 UCRT64 环境，脚本会自动定位
# C:\msys64（可通过 ZPACK_MSYS2_ROOT 覆盖）并透传环境变量切入 UCRT64 执行静态编译。
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
PREFIX="$HERE/prefix"
MODE="${1:-all}"

case "$MODE" in
  deps|build|cli|installer|all|msvc-cli|__ucrt64_deps|__ucrt64_build) ;;
  -h|--help)
    sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'
    exit 0
    ;;
  *)
    echo "用法: $0 [all|deps|build|installer|msvc-cli]" >&2
    exit 1
    ;;
esac

cd "$ROOT"

MSYS2_PACKAGES="git make perl diffutils tar xz curl mingw-w64-ucrt-x86_64-toolchain mingw-w64-ucrt-x86_64-cmake mingw-w64-ucrt-x86_64-ninja mingw-w64-ucrt-x86_64-nasm mingw-w64-ucrt-x86_64-pkgconf mingw-w64-ucrt-x86_64-libiconv mingw-w64-ucrt-x86_64-zlib mingw-w64-ucrt-x86_64-bzip2 mingw-w64-ucrt-x86_64-xz mingw-w64-ucrt-x86_64-rust"

locate_msys2_root() {
  local candidate
  for candidate in "${ZPACK_MSYS2_ROOT:-}" "/c/msys64" "C:/msys64" "/d/msys64" "D:/msys64"; do
    [ -n "$candidate" ] || continue
    if [ -x "$candidate/usr/bin/bash.exe" ] || [ -x "$candidate/usr/bin/bash" ]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  return 1
}

run_in_ucrt64() {
  local submode="$1"
  if [ "${MSYSTEM:-}" = "UCRT64" ] && [ -x "/ucrt64/bin/gcc" ]; then
    export PATH="/ucrt64/bin:/usr/bin:$PATH"
    "$0" "$submode"
    return 0
  fi

  local msys_root
  if ! msys_root="$(locate_msys2_root)"; then
    echo "✗ 未检测到 MSYS2（默认查找 C:\\msys64，或通过 ZPACK_MSYS2_ROOT 指定）。" >&2
    echo "  安装 MSYS2 后请在 UCRT64 终端执行一次：" >&2
    echo "  pacman -S --needed $MSYS2_PACKAGES" >&2
    exit 1
  fi
  if [ ! -x "$msys_root/ucrt64/bin/gcc.exe" ] && [ ! -x "$msys_root/ucrt64/bin/gcc" ]; then
    echo "✗ 已找到 MSYS2 ($msys_root)，但缺少 UCRT64 编译工具链；请先执行：" >&2
    echo "  $msys_root/usr/bin/pacman.exe -S --needed --noconfirm $MSYS2_PACKAGES" >&2
    exit 1
  fi

  local repo_for_msys="$ROOT"
  if command -v cygpath >/dev/null 2>&1; then
    local win_root
    win_root="$(cygpath -m "$ROOT")"
    repo_for_msys="$("$msys_root/usr/bin/cygpath.exe" -u "$win_root")"
  fi

  echo "── 切入 MSYS2 UCRT64 工具链 ($msys_root) 执行 $submode ──"
  MSYSTEM=UCRT64 \
  CHERE_INVOKING=1 \
  LOCALAPPDATA="${LOCALAPPDATA:-}" \
  APPDATA="${APPDATA:-}" \
  USERPROFILE="${USERPROFILE:-}" \
  https_proxy="${https_proxy:-}" \
  http_proxy="${http_proxy:-}" \
  FORCE="${FORCE:-0}" \
  KEEP_WORK="${KEEP_WORK:-0}" \
  KEEP_SRC="${KEEP_SRC:-0}" \
  ZPACK_FFMPEG_SEED="${ZPACK_FFMPEG_SEED:-}" \
  ZPACK_OCR_MODEL_DIR="${ZPACK_OCR_MODEL_DIR:-}" \
  "$msys_root/usr/bin/bash.exe" -lc "export PATH=\"/ucrt64/bin:/usr/bin:\$PATH\" && cd \"$repo_for_msys\" && bash build_cli/windows/build.sh \"$submode\""
}

# 提取 PE 可执行文件的导入 DLL 名（每行一个）：优先 objdump，其次 MSVC dumpbin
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

audit_pe_imports() {
  local target_exe="$1"
  echo "── PE 导入表审计（仅允许 Windows 系统出厂 / UCRT DLL，零 MSYS2/第三方 DLL）──"
  local imports bad_dlls
  imports="$(list_pe_imports "$target_exe")"
  if [ -z "$imports" ]; then
    echo "✗ PE 导入表解析为空，拒绝放行: $target_exe" >&2
    exit 1
  fi
  bad_dlls="$(printf '%s\n' "$imports" | grep -viE '^(kernel32|ntdll|user32|advapi32|ws2_32|secur32|shlwapi|shell32|ole32|oleaut32|combase|uuid|psapi|gdi32|vfw32|msvfw32|avifil32|avicap32|msacm32|userenv|bcrypt|bcryptprimitives|crypt32|mfplat|mfuuid|strmiids|ncrypt|rpcrt4|propsys|imm32|winmm|version|cfgmgr32|setupapi|comctl32|comdlg32|dxgi|d3d9|d3d11|d3d12|opengl32|powrprof|dwmapi|uxtheme|synchronization|api-ms-win-.*|ext-ms-win-.*|ucrtbase|msvcrt|vcruntime140|vcruntime140_1)\.dll$' || true)"
  if [ -n "$bad_dlls" ]; then
    echo "✗ 检测到非系统出厂 / MSYS2 动态 DLL 入链：" >&2
    printf '  %s\n' $bad_dlls >&2
    exit 1
  fi
  echo "✓ DLL 全部为系统出厂 / UCRT（共 $(printf '%s\n' "$imports" | wc -l | tr -d ' ') 项）"
}

smoke_full_cli() {
  local exe="$1"
  echo "── 全内嵌单文件能力冒烟（版本 / FFmpeg 直调 / 7z 直调 / 内置 PP-OCRv5）──"
  "$exe" --version
  local ff_banner
  ff_banner="$("$exe" ffmpeg -version | head -n 1)"
  echo "  $ff_banner"
  printf '%s\n' "$ff_banner" | grep -q "ffmpeg version" || {
    echo "✗ zpack.exe 未静态内嵌 FFmpeg" >&2
    exit 1
  }

  local smoke_dir="$ROOT/dev_temp/win-cli-smoke"
  rm -rf "$smoke_dir"
  mkdir -p "$smoke_dir"
  printf 'zpack windows full static smoke\n' > "$smoke_dir/hello.txt"
  "$exe" compress "$smoke_dir/hello.txt" --output "$smoke_dir/out.7z"
  "$exe" test "$smoke_dir/out.7z"

  local ocr_out
  ocr_out="$("$exe" image ocr "$ROOT/gui-tauri/src-tauri/icons/icon.png" --engine builtin)"
  printf '%s\n' "$ocr_out" | grep -q '"engine":"builtin-ppocrv5"' || {
    echo "✗ zpack.exe 未静态内嵌 PP-OCRv5 离线 OCR 模型: $ocr_out" >&2
    exit 1
  }
  rm -rf "$smoke_dir"
  echo "✓ 全内嵌能力冒烟全绿（FFmpeg n9.0 + FFprobe n9.0 + 7-Zip 25.01 + PP-OCRv5）"
}

ucrt64_deps_impl() {
  echo "── 1/3 准备官方 7-Zip 25.01 C++ 静态库（UCRT64 GCC，已剥离 RAR）──"
  bash "$HERE/sevenzip_gnu_static.sh"

  echo "── 2/3 准备编码器全家 + FFmpeg n9.0 + FFprobe n9.0 静态库 ──"
  if [ "${FORCE:-0}" != "1" ] \
     && [ -f "$PREFIX/lib/libavcodec.a" ] \
     && [ -f "$PREFIX/lib/libzpack_ffmpeg_cli.a" ] \
     && [ -f "$PREFIX/lib/libzpack_ffprobe_cli.a" ] \
     && [ -f "$PREFIX/lib/libjxl_merged.a" ] \
     && [ -f "$PREFIX/lib/libstdc++.a" ] \
     && [ -f "$PREFIX/lib/libwinpthread.a" ]; then
    echo "✓ FFmpeg n9.0 + FFprobe n9.0 静态底座已就绪（跳过）"
  else
    bash "$HERE/deps_static.sh"
  fi

  echo "── 3/3 准备 PP-OCRv5-mobile 内置离线 OCR 权重 ──"
  local ocr_dir="${ZPACK_OCR_MODEL_DIR:-$ROOT/build_cli/ocr/prefix/ppocrv5-mobile}"
  if [ -f "$ocr_dir/det.mnn" ] && [ -f "$ocr_dir/rec.mnn" ] && [ -f "$ocr_dir/dict.txt" ]; then
    echo "✓ PP-OCRv5-mobile 权重已就绪（跳过）"
  else
    bash "$ROOT/build_cli/ocr/fetch_models.sh"
  fi
}

ucrt64_build_impl() {
  if [ ! -x "/ucrt64/bin/cargo" ] || [ ! -x "/ucrt64/bin/rustc" ]; then
    echo "✗ 未找到 /ucrt64/bin/cargo（请先在 MSYS2 UCRT64 安装 mingw-w64-ucrt-x86_64-rust）" >&2
    exit 1
  fi
  for req_lib in libzpack_7zcli.a libavcodec.a libzpack_ffmpeg_cli.a libzpack_ffprobe_cli.a; do
    if [ ! -f "$PREFIX/lib/$req_lib" ]; then
      echo "✗ 缺少静态库 $PREFIX/lib/$req_lib（请先运行 bash build_cli/windows/build.sh deps）" >&2
      exit 1
    fi
  done

  local host_triple
  host_triple="$(/ucrt64/bin/rustc -vV | awk '/^host:/ {print $2}' | tr -d '\r')"
  [ -n "$host_triple" ] || host_triple="x86_64-pc-windows-gnu"

  export ZPACK_SEVENZ_PREFIX="$PREFIX"
  export ZPACK_FFMPEG_PREFIX="$PREFIX"
  # +crt-static 在 windows-gnu 下将动态 -lgcc_s 切换为静态 -lgcc_eh -l:libpthread.a，同时保持动态 ucrtbase.dll 共享同一套 fd 表
  export RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static"

  echo "── Rust release 全静态单文件构建（$host_triple）──"
  /ucrt64/bin/cargo build --release -p zpack --target "$host_triple"
  mkdir -p "$ROOT/bin"
  cp "$ROOT/target/$host_triple/release/zpack.exe" "$ROOT/bin/zpack.exe"

  audit_pe_imports "$ROOT/bin/zpack.exe"
  smoke_full_cli "$ROOT/bin/zpack.exe"
  echo "✓ 单文件引擎就绪: $ROOT/bin/zpack.exe（$(du -h "$ROOT/bin/zpack.exe" | cut -f1)）"
}

ensure_pnpm_on_path() {
  local win_home=""
  if [ -n "${USERPROFILE:-}" ] && command -v cygpath >/dev/null 2>&1; then
    win_home="$(cygpath -u "$USERPROFILE")"
  fi
  for extra_dir in \
    "${win_home:+$win_home/.cargo/bin}" \
    "$HOME/.cargo/bin" \
    "/c/Program Files/nodejs" \
    "${APPDATA:+$(command -v cygpath >/dev/null 2>&1 && cygpath -u "$APPDATA" || printf '%s' "$APPDATA")/npm}" \
    "${LOCALAPPDATA:+$(command -v cygpath >/dev/null 2>&1 && cygpath -u "$LOCALAPPDATA" || printf '%s' "$LOCALAPPDATA")/pnpm}"; do
    if [ -n "$extra_dir" ] && [ -d "$extra_dir" ]; then
      export PATH="$extra_dir:$PATH"
    fi
  done

  if command -v pnpm >/dev/null 2>&1; then
    return 0
  fi
  if command -v npm >/dev/null 2>&1; then
    npm install -g pnpm >/dev/null 2>&1 || true
    if command -v pnpm >/dev/null 2>&1; then
      return 0
    fi
  fi
  if command -v corepack >/dev/null 2>&1; then
    corepack enable >/dev/null 2>&1 || true
    if command -v pnpm >/dev/null 2>&1; then
      return 0
    fi
  fi
  return 1
}

run_installer() {
  if [ ! -f "$ROOT/bin/zpack.exe" ]; then
    echo "── 未检测到 bin/zpack.exe，先自动构建全静态单文件引擎 ──"
    run_in_ucrt64 __ucrt64_deps
    run_in_ucrt64 __ucrt64_build
  fi

  if ! ensure_pnpm_on_path; then
    echo "✗ 未找到 pnpm（或 Node.js Corepack），无法构建 Tauri 桌面安装包；请先安装 Node.js 与 pnpm 后重试" >&2
    exit 1
  fi

  # 若本机未装 rustup（~/.cargo/bin/cargo），回退复用 MSYS2 UCRT64 的 cargo 构建桌面壳，并加 +crt-static 杜绝 MSYS2 DLL
  if ! command -v cargo >/dev/null 2>&1; then
    local msys_root
    if msys_root="$(locate_msys2_root)" && [ -x "$msys_root/ucrt64/bin/cargo.exe" ]; then
      export PATH="$msys_root/ucrt64/bin:$PATH"
      export RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static"
    else
      echo "✗ 未找到 Rust cargo（rustup 或 MSYS2 UCRT64），无法构建 Tauri 桌面壳" >&2
      exit 1
    fi
  fi

  echo "── 构建 Tauri 2 Windows NSIS 桌面安装包（内嵌 resources/zpack.exe）──"
  mkdir -p "$ROOT/dev_temp"
  local bundle_cfg="$ROOT/dev_temp/tauri-windows-bundle.json"
  cat > "$bundle_cfg" <<'EOF'
{
  "bundle": {
    "resources": {
      "../../bin/zpack.exe": "resources/zpack.exe"
    }
  }
}
EOF

  local bundle_cfg_arg="$bundle_cfg"
  if command -v cygpath >/dev/null 2>&1; then
    bundle_cfg_arg="$(cygpath -m "$bundle_cfg")"
  fi

  (
    cd "$ROOT/gui-tauri"
    pnpm install --frozen-lockfile || pnpm install
    pnpm tauri build --bundles nsis --config "$bundle_cfg_arg"
  )

  local nsis_exe=""
  nsis_exe="$(find "$ROOT/target" -path '*/release/bundle/nsis/*-setup.exe' -type f | head -n 1 || true)"
  if [ -z "$nsis_exe" ] || [ ! -f "$nsis_exe" ]; then
    echo "✗ 未找到 Tauri 产出的 NSIS 安装包 (*-setup.exe)" >&2
    exit 1
  fi

  mkdir -p "$ROOT/bin"
  cp -f "$nsis_exe" "$ROOT/bin/zpack-windows-x86_64-setup.exe"
  echo "✓ Windows 桌面安装包就绪: $ROOT/bin/zpack-windows-x86_64-setup.exe（$(du -h "$ROOT/bin/zpack-windows-x86_64-setup.exe" | cut -f1)）"
}

run_msvc_fallback() {
  echo "── [MSVC 最小回退模式] 准备 7-Zip MSVC 静态库与 PP-OCRv5 ──"
  bash "$HERE/sevenzip_static.sh"
  local ocr_dir="${ZPACK_OCR_MODEL_DIR:-$ROOT/build_cli/ocr/prefix/ppocrv5-mobile}"
  if [ ! -f "$ocr_dir/det.mnn" ] || [ ! -f "$ocr_dir/rec.mnn" ] || [ ! -f "$ocr_dir/dict.txt" ]; then
    bash "$ROOT/build_cli/ocr/fetch_models.sh"
  fi
  export ZPACK_SEVENZ_PREFIX="$PREFIX"
  cargo build --release -p zpack --target x86_64-pc-windows-msvc
  mkdir -p "$ROOT/bin"
  cp "$ROOT/target/x86_64-pc-windows-msvc/release/zpack.exe" "$ROOT/bin/zpack.exe"
  audit_pe_imports "$ROOT/bin/zpack.exe"
  echo "✓ MSVC 最小版就绪（不含 FFmpeg）: $ROOT/bin/zpack.exe"
}

case "$MODE" in
  __ucrt64_deps)
    ucrt64_deps_impl
    ;;
  __ucrt64_build)
    ucrt64_build_impl
    ;;
  deps)
    run_in_ucrt64 __ucrt64_deps
    ;;
  build|cli)
    run_in_ucrt64 __ucrt64_build
    ;;
  installer)
    run_installer
    ;;
  all)
    run_in_ucrt64 __ucrt64_deps
    run_in_ucrt64 __ucrt64_build
    if [ "${ZPACK_SKIP_INSTALLER:-0}" != "1" ] && ensure_pnpm_on_path; then
      run_installer
    else
      echo "ℹ 跳过桌面安装包构建（如需构建 NSIS 安装包请安装 Node.js/pnpm 后执行 bash build_cli/windows/build.sh installer）"
    fi
    ;;
  msvc-cli)
    run_msvc_fallback
    ;;
esac
