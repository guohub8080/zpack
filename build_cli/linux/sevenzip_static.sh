#!/usr/bin/env bash
# 7z 官方 C++ 静态产线（Linux x86_64）：7-Zip 25.01（ip7z/7zip）Alone2 bundle 铸进程内直调库。
# 产出 libzpack_7zcli.a → build_cli/linux/prefix/lib/（rust-core/build.rs 直接链接）。
# 关键红线与手法（对齐 mac/sevenzip_static.sh）：
#   1. 剥除全部 Rar*.o（unRAR 许可限制代码严禁入产物），并经 nm 自检零 RAR 符号；
#   2. main 改名 extern "C" int Z7_CDECL zpack_7z_main；
#   3. ld -r 合并全部非 RAR 对象为单一可重定位对象再 ar 归档（等价 whole-archive，保静态 ctor 注册表）。
# 幂等：库存在即跳过；FORCE=1 强制重建。
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PREFIX="$SCRIPT_DIR/prefix"
SRC="$SCRIPT_DIR/src/7zip"
BUNDLE="$SRC/CPP/7zip/Bundles/Alone2"
BUILD="$BUNDLE/b/g"
LIB="libzpack_7zcli.a"
DEST="$PREFIX/lib/$LIB"
SEVENZIP_TAG="25.01"
JOBS="$(nproc)"

if [ -f "$DEST" ] && [ "${FORCE:-0}" != "1" ]; then
  echo "✓ 7z 直调库已就绪: $(du -h "$DEST" | cut -f1)（FORCE=1 重建）"
  exit 0
fi

if [ ! -f "$BUNDLE/makefile" ]; then
  rm -rf "$SRC"
  mkdir -p "$(dirname "$SRC")"
  git clone --depth 1 --branch "$SEVENZIP_TAG" https://github.com/ip7z/7zip.git "$SRC"
fi

MAINAR="$SRC/CPP/7zip/UI/Console/MainAr.cpp"
if ! grep -q 'extern "C" int Z7_CDECL zpack_7z_main' "$MAINAR"; then
  sed -i 's/^int Z7_CDECL main[[:space:]]*$/extern "C" int Z7_CDECL zpack_7z_main/' "$MAINAR"
  sed -i 's/^int Z7_CDECL main(int numArgs, char \*args\[\])/extern "C" int Z7_CDECL zpack_7z_main(int numArgs, char *args[])/' "$MAINAR"
fi
grep -q 'extern "C" int Z7_CDECL zpack_7z_main' "$MAINAR" || { echo "✗ main 改名补丁失败" >&2; exit 1; }

echo "── 编译 7-Zip 25.01 Alone2（Linux x86_64 GCC）──"
# main 改名后最终链接可执行文件必败（crt 找不到 main）——属预期，只要 .o 齐全
(cd "$BUNDLE" && make -j"$JOBS" -f ../../cmpl_gcc.mak USE_ASM= CFLAGS_EXTRA="-fPIC" 2>&1 | tail -n 20) || true

OBJ_COUNT="$(find "$BUILD" -maxdepth 1 -name '*.o' 2>/dev/null | wc -l | tr -d ' ')"
[ "$OBJ_COUNT" -gt 200 ] || { echo "✗ 7-Zip 对象未产出（$OBJ_COUNT 个，目录 $BUILD）" >&2; exit 1; }

cd "$BUILD"
NON_RAR_OBJS="$(ls *.o | grep -v '^Rar')"
RAR_COUNT="$((OBJ_COUNT - $(printf '%s\n' "$NON_RAR_OBJS" | wc -l | tr -d ' ')))"
echo "对象 $OBJ_COUNT 个，剥除 Rar*.o $RAR_COUNT 个"

ld -r -o zpack_7z_combined.o $NON_RAR_OBJS
rm -f "$LIB"
ar rcs "$LIB" zpack_7z_combined.o

SYMS_FILE="$BUILD/zpack_7z_syms.txt"
nm --defined-only "$LIB" > "$SYMS_FILE"
grep -q " T zpack_7z_main$" "$SYMS_FILE" || { echo "✗ zpack_7z_main 符号缺失" >&2; exit 1; }
if grep -qE "N4NRar| T Rar" "$SYMS_FILE"; then
  echo "✗ 检测到 RAR 符号混入" >&2
  grep -E "N4NRar| T Rar" "$SYMS_FILE" | head -n 10 >&2
  exit 1
fi
rm -f "$SYMS_FILE"

mkdir -p "$PREFIX/lib"
cp "$LIB" "$DEST"
echo "✓ Linux 7z 直调库就绪: $(du -h "$DEST" | cut -f1)"
