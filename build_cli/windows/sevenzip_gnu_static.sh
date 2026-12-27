#!/usr/bin/env bash
# 7z 官方 C++ 静态产线（Windows MSYS2/UCRT64 GCC）：7-Zip 25.01（ip7z/7zip）Alone2 bundle 铸进程内直调库。
# 产出 libzpack_7zcli.a → build_cli/windows/prefix/lib/（rust-core/build.rs 以 static:+whole-archive 链入，与 FFmpeg n9.0 同套 UCRT64 工具链）。
#   bash build_cli/windows/sevenzip_gnu_static.sh          # 库在则跳过
#   FORCE=1 bash build_cli/windows/sevenzip_gnu_static.sh  # 强制重建
#   KEEP_SRC=1 …                                          # 成功后保留源码树（默认删掉：零解压残留）
#
# 关键红线与手法：
#   1. 复用 sevenzip_patch.pl + ZpackEntry.cpp：宿主进程内不读 GetCommandLineW()，不翻转 SetFileApisToOEM / SetDefaultDllDirectories；
#   2. 剥除全部 Rar*.o（unRAR 许可红线）与 resource.o（避免 7-Zip 的 PE .rsrc 污染 zpack.exe 资源段）；
#   3. 直接 ar 归档原始 COFF .o（不做 COFF ld -r，保持 x64 .pdata/.xdata SEH 异常表与 .CRT$XCU 静态注册表完整），
#      由 rust-core/build.rs 以 static:+whole-archive=zpack_7zcli 整包链入。
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
PREFIX="$HERE/prefix"
SRC="$HERE/src/7zip-gnu"
BUNDLE="$SRC/CPP/7zip/Bundles/Alone2"
BUILD="$BUNDLE/b/g"
LIB="libzpack_7zcli.a"
DEST="$PREFIX/lib/$LIB"
SEVENZIP_TAG="25.01"
JOBS="$(nproc)"

if [ -f "$DEST" ] && [ "${FORCE:-0}" != "1" ]; then
  echo "✓ 7z MinGW 直调库已就绪: $(du -h "$DEST" | cut -f1)（FORCE=1 重建）"
  exit 0
fi

if [ ! -f "$BUNDLE/makefile.gcc" ]; then
  ok=""
  for attempt in 1 2 3; do
    rm -rf "$SRC"
    mkdir -p "$(dirname "$SRC")"
    if git -c core.autocrlf=false clone --depth 1 --branch "$SEVENZIP_TAG" https://github.com/ip7z/7zip.git "$SRC"; then
      ok=1
      break
    fi
    echo "! 7-Zip 克隆第 ${attempt}/3 次失败，3 秒后重试…" >&2
    sleep 3
  done
  [ -n "$ok" ] || { echo "✗ 7-Zip 源码克隆失败" >&2; exit 1; }
fi

echo "── 7-Zip 25.01 源码补丁（Windows 进程内直调钩子）──"
perl "$HERE/sevenzip_patch.pl" "$SRC/CPP" "$HERE/sevenzip_host/ZpackEntry.cpp"

echo "── 编译 7-Zip 25.01 Alone2（MSYS2/UCRT64 x86_64 GCC）──"
rm -rf "$BUILD"
# main 已改名 zpack_7z_main_impl，最终链接 7zz.exe 必因缺 main 退出——属预期，只验全量 .o 对象产出
(cd "$BUNDLE" && make -j"$JOBS" -f ../../cmpl_gcc.mak IS_MINGW=1 IS_X64=1 USE_ASM= CFLAGS_WARN_WALL="-Wall -Wextra" 2>&1 | tail -n 25) || true

OBJ_COUNT="$(find "$BUILD" -maxdepth 1 -name '*.o' 2>/dev/null | wc -l | tr -d ' ')"
if [ "$OBJ_COUNT" -le 200 ] || [ ! -f "$BUILD/ZpackEntry.o" ] || [ ! -f "$BUILD/MainAr.o" ]; then
  echo "✗ 7-Zip 对象未完整产出（共 $OBJ_COUNT 个，目录 $BUILD）" >&2
  exit 1
fi

cd "$BUILD"
NON_RAR_OBJS="$(ls *.o | grep -Ev '^(Rar|resource\.o$)')"
STRIPPED_COUNT="$((OBJ_COUNT - $(printf '%s\n' "$NON_RAR_OBJS" | wc -l | tr -d ' ')))"
echo "对象 $OBJ_COUNT 个，剥除 Rar*.o 与 resource.o 共 $STRIPPED_COUNT 个"

mkdir -p "$PREFIX/lib"
rm -f "$DEST"
ar rcs "$DEST" $NON_RAR_OBJS

# 自检：入口符号在、RAR 归档成员与符号一个不剩
MEMBERS_FILE="$BUILD/zpack_7z_members.txt"
SYMS_FILE="$BUILD/zpack_7z_syms.txt"
ar t "$DEST" > "$MEMBERS_FILE"
nm --defined-only "$DEST" > "$SYMS_FILE"

grep -qE " T zpack_7z_main$" "$SYMS_FILE" || { echo "✗ zpack_7z_main 符号缺失" >&2; exit 1; }
grep -qE " T zpack_7z_main_impl$" "$SYMS_FILE" || { echo "✗ zpack_7z_main_impl 符号缺失" >&2; exit 1; }
if grep -qiE "^rar|^resource\.o$" "$MEMBERS_FILE"; then
  echo "✗ 禁入对象混入归档:" >&2
  grep -iE "^rar|^resource\.o$" "$MEMBERS_FILE" >&2
  exit 1
fi
if grep -qE "N4NRar| T Rar[A-Za-z0-9_]*$" "$SYMS_FILE"; then
  echo "✗ 检测到 RAR 符号混入:" >&2
  grep -E "N4NRar| T Rar[A-Za-z0-9_]*$" "$SYMS_FILE" | head -n 10 >&2
  exit 1
fi

echo "✓ Windows 7z MinGW 直调库就绪: $(du -h "$DEST" | cut -f1)"

if [ "${KEEP_SRC:-0}" != "1" ]; then
  cd "$HERE"
  rm -rf "$SRC"
  echo "源码树已清理（KEEP_SRC=1 可保留）"
fi
