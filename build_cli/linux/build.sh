#!/usr/bin/env bash
# Linux x86_64（银河麒麟 V10 SP1 / Ubuntu 20.04 ABI 基线）完整静态产线总入口：
#   bash build_cli/linux/build.sh              # 全流程：7-Zip + FFmpeg n9.0/ffprobe + PP-OCRv5 → Rust release → ABI 校验
#   bash build_cli/linux/build.sh deps         # 仅构建静态 C/C++ 库与下载 OCR 权重（prefix 幂等）
#   bash build_cli/linux/build.sh build        # 仅编译 Rust release（zpack + zpack-kylin）与严格 ABI/DLL 审计
#   bash build_cli/linux/build.sh all          # 等价缺省全流程
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
PREFIX="$HERE/prefix"
MODE="${1:-all}"
OUT_DIR="${ZPACK_LINUX_OUT_DIR:-$ROOT/dev_temp/linux-x86_64}"

case "$MODE" in
  deps|build|all) ;;
  -h|--help)
    sed -n '2,6p' "$0" | sed 's/^# \{0,1\}//'
    exit 0
    ;;
  *)
    echo "用法: $0 [deps|build|all]" >&2
    exit 1
    ;;
esac

cd "$ROOT"

audit_linux_elf() {
  local target_bin="$1"
  local label="$2"
  echo "── 审计 ${label} 动态库与 glibc/GLIBCXX ABI 底线 ──"
  local ldd_out
  ldd_out="$(ldd "$target_bin")"
  echo "$ldd_out" | sed 's/^/  /'

  # 仅允许 Linux 出厂系统基础库（glibc 含 libmvec.so.1 / libstdc++ / libgcc_s / ld-linux），零任何第三方 .so
  local bad_so
  bad_so="$(printf '%s\n' "$ldd_out" | awk '{print $1}' | grep -vE '^(linux-vdso\.so\.1|libc\.so\.6|libm\.so\.6|libmvec\.so\.1|libdl\.so\.2|libpthread\.so\.0|librt\.so\.1|libgcc_s\.so\.1|libstdc\+\+\.so\.6|/lib64/ld-linux-x86-64\.so\.2|ld-linux-x86-64\.so\.2)$' || true)"
  if [ -n "$bad_so" ]; then
    echo "✗ ${label} 链接了非系统出厂动态库：" >&2
    printf '  %s\n' $bad_so >&2
    exit 1
  fi

  # 校验最高 GLIBC 符号 <= 2.31、最高 GLIBCXX 符号 <= 3.4.28（银河麒麟 V10 SP1 实测底线）
  python3 - "$target_bin" "$label" <<'PYEOF'
import re, subprocess, sys

bin_path, label = sys.argv[1], sys.argv[2]
out = subprocess.check_output(["readelf", "-V", bin_path], text=True, errors="replace")

def ver_tuple(text):
    return tuple(int(part) for part in text.split("."))

glibc_vers = sorted(set(re.findall(r"GLIBC_(\d+\.\d+(?:\.\d+)?)", out)), key=ver_tuple)
glibcxx_vers = sorted(set(re.findall(r"GLIBCXX_(\d+\.\d+(?:\.\d+)?)", out)), key=ver_tuple)

max_glibc = glibc_vers[-1] if glibc_vers else "0.0"
max_glibcxx = glibcxx_vers[-1] if glibcxx_vers else "0.0"
print(f"  ✓ {label} 最高符号版本: GLIBC_{max_glibc} (上限 2.31), GLIBCXX_{max_glibcxx} (上限 3.4.28)")

if ver_tuple(max_glibc) > (2, 31):
    sys.stderr.write(f"✗ {label} GLIBC_{max_glibc} 超出麒麟 V10 SP1 底线 2.31\n")
    sys.exit(1)
if ver_tuple(max_glibcxx) > (3, 4, 28):
    sys.stderr.write(f"✗ {label} GLIBCXX_{max_glibcxx} 超出麒麟 V10 SP1 底线 3.4.28\n")
    sys.exit(1)
PYEOF
}

run_deps() {
  echo "── 1/3 准备官方 7-Zip 25.01 C++ 静态库（已剥离 RAR）──"
  bash "$HERE/sevenzip_static.sh"

  echo "── 2/3 准备编码器全家 + FFmpeg n9.0 + ffprobe 静态直调库 ──"
  bash "$HERE/ffmpeg_static.sh"

  echo "── 3/3 准备 PP-OCRv5-mobile 内置离线 OCR 权重 ──"
  local ocr_dir="${ZPACK_OCR_MODEL_DIR:-$ROOT/build_cli/ocr/prefix/ppocrv5-mobile}"
  if [ -f "$ocr_dir/det.mnn" ] && [ -f "$ocr_dir/rec.mnn" ] && [ -f "$ocr_dir/dict.txt" ]; then
    echo "✓ PP-OCRv5-mobile 权重已就绪（跳过）"
  else
    bash "$ROOT/build_cli/ocr/fetch_models.sh"
  fi
}

run_build() {
  export ZPACK_FFMPEG_PREFIX="$PREFIX"
  export ZPACK_SEVENZ_PREFIX="$PREFIX"
  # 隔离容器内 Linux target 目录，避免覆盖宿主机 macOS 的 target/ 缓存
  export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/dev_temp/target-linux-amd64}"

  echo "── 编译 Rust release：zpack（完整静态单文件）──"
  cargo build --release -p zpack

  mkdir -p "$OUT_DIR"
  cp "$CARGO_TARGET_DIR/release/zpack" "$OUT_DIR/zpack"
  chmod +x "$OUT_DIR/zpack"
  audit_linux_elf "$OUT_DIR/zpack" "zpack CLI"

  if [ -f "$ROOT/rust-gui-engine/src/kylin_bridge.rs" ]; then
    echo "── 编译 Rust release：zpack-kylin（Kylin 本地回环桌面桥接器）──"
    cargo build --release -p zpack-gui-engine --bin zpack-kylin
    cp "$CARGO_TARGET_DIR/release/zpack-kylin" "$OUT_DIR/zpack-kylin"
    chmod +x "$OUT_DIR/zpack-kylin"
    audit_linux_elf "$OUT_DIR/zpack-kylin" "zpack-kylin 桌面桥接"
  fi

  echo "── 产物摘要 ──"
  ls -lh "$OUT_DIR"
  echo "  版本: $("$OUT_DIR/zpack" --version)"
  echo "  内置 FFmpeg: $("$OUT_DIR/zpack" ffmpeg -version 2>/dev/null | head -n 1)"
}

case "$MODE" in
  deps) run_deps ;;
  build) run_build ;;
  all) run_deps; run_build ;;
esac
