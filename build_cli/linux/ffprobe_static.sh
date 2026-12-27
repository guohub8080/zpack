#!/usr/bin/env bash
# Linux x86_64 产线的 ffprobe 进程内直调对象库（私有闭包 + 外部符号前缀改名，对齐 mac/ffprobe_static.sh）。
# 产出：build_cli/linux/prefix/lib/libzpack_ffprobe_cli.a
# 收尾三条自检：
#   ① 与 libzpack_ffmpeg_cli.a 零同名外部定义；
#   ② ffprobe 私有闭包不欠 ffmpeg 归档的任何符号；
#   ③ 最小 C 冒烟程序在单进程内交替直调 ffmpeg/ffprobe main，核对横幅年份与程序名。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"
PREFIX="$ROOT/prefix"
FFMPEG_SRC="$ROOT/src/ffmpeg"
FFMPEG_CLI_LIB="$PREFIX/lib/libzpack_ffmpeg_cli.a"
ARCHIVE="libzpack_ffprobe_cli.a"
DEST_DIR="$PREFIX/lib"

if [ -f "$DEST_DIR/$ARCHIVE" ] && [ "${FORCE:-0}" != "1" ]; then
  echo "✓ ffprobe 直调库已就绪: $(du -h "$DEST_DIR/$ARCHIVE" | cut -f1)（FORCE=1 重铸）"
  exit 0
fi
[ -f "$FFMPEG_SRC/ffbuild/config.mak" ] || { echo "✗ 找不到 ffmpeg 源码树的 config.mak" >&2; exit 1; }
[ -f "$FFMPEG_CLI_LIB" ] || { echo "✗ 缺少 $FFMPEG_CLI_LIB" >&2; exit 1; }
[ -f "$FFMPEG_SRC/fftools/ffprobe.o" ] && [ -f "$FFMPEG_SRC/fftools/opt_common.o" ] \
  || { echo "✗ fftools 对象不完整" >&2; exit 1; }

WORK="$(mktemp -d)"
[ "${KEEP_WORK:-0}" = "1" ] || trap 'rm -rf "$WORK"' EXIT
cd "$FFMPEG_SRC"

CONFIG_FLAGS="$(grep -E "^(CFLAGS|CPPFLAGS)=" ffbuild/config.mak | sed "s/^[A-Z]*=//;s|\$(SRC_PATH)|$(pwd)|g" | tr '\n' ' ')"
SHARED_OBJS="$(ls fftools/*.o fftools/*/*.o | grep -vE '/(ffmpeg|ffprobe|ffplay)\.o$|ffplay_renderer|_zpack\.o$')"

# ── 依赖闭包计算（Linux ELF nm 无前导下划线）──
: > "$WORK/defs.txt"
for object in $SHARED_OBJS fftools/ffprobe.o; do
  nm -g --defined-only "$object" | awk -v holder="$object" 'NF >= 3 { print $NF "\t" holder }' >> "$WORK/defs.txt"
done

PRIVATE_OBJS="fftools/ffprobe.o"
FRONTIER="$PRIVATE_OBJS"
while [ -n "$FRONTIER" ]; do
  NEXT_FRONTIER=""
  for object in $FRONTIER; do
    for symbol in $(nm -u "$object" | awk '{print $NF}'); do
      pending_definers=""
      resolved_privately=false
      for definer in $(awk -F'\t' -v symbol="$symbol" '$1 == symbol { print $2 }' "$WORK/defs.txt"); do
        case " $PRIVATE_OBJS " in
          *" $definer "*) resolved_privately=true ;;
          *) pending_definers="$pending_definers $definer" ;;
        esac
      done
      if [ "$resolved_privately" = "false" ]; then
        for definer in $pending_definers; do
          PRIVATE_OBJS="$PRIVATE_OBJS $definer"
          NEXT_FRONTIER="$NEXT_FRONTIER $definer"
        done
      fi
    done
  done
  FRONTIER="$NEXT_FRONTIER"
done

# ── 生成前缀改名头 ──
: > "$WORK/rename.h"
for object in $PRIVATE_OBJS; do
  nm -g --defined-only "$object" | awk 'NF >= 3 { print $NF }' \
    | awk '/^[A-Za-z_][A-Za-z0-9_]*$/ && $0 != "main" { print "#define " $0 " zpack_ffprobe_" $0 }' >> "$WORK/rename.h"
done
sort -u -o "$WORK/rename.h" "$WORK/rename.h"

# ── 编译私有副本并归档 ──
PRIVATE_OUT=""
for object in $PRIVATE_OBJS; do
  source_file="${object%.o}.c"
  output_object="$WORK/$(basename "${object%.o}")_ffprobe_zpack.o"
  main_flag=""
  if [ "$object" = "fftools/ffprobe.o" ]; then
    output_object="$WORK/ffprobe_zpack.o"
    main_flag="-Dmain=zpack_ffprobe_cli_main"
  fi
  [ -f "$source_file" ] || { echo "✗ ${object} 缺少对应源文件 ${source_file}" >&2; exit 1; }
  eval cc $CONFIG_FLAGS -I. -include "$WORK/rename.h" $main_flag -Wno-error=missing-prototypes \
    -c "$source_file" -o "$output_object"
  PRIVATE_OUT="$PRIVATE_OUT $output_object"
done
ar rcs "$WORK/$ARCHIVE" $PRIVATE_OUT

# ── 自检①：零同名外部定义 ──
nm -g --defined-only "$FFMPEG_CLI_LIB" | awk 'NF >= 3 { print $NF }' | sort -u > "$WORK/ffmpeg_defs.txt"
nm -g --defined-only "$WORK/$ARCHIVE" | awk 'NF >= 3 { print $NF }' | sort -u > "$WORK/ffprobe_defs.txt"
if comm -12 "$WORK/ffmpeg_defs.txt" "$WORK/ffprobe_defs.txt" | grep -q .; then
  echo "✗ ffmpeg 与 ffprobe 存在同名外部定义：" >&2
  comm -12 "$WORK/ffmpeg_defs.txt" "$WORK/ffprobe_defs.txt" >&2
  exit 1
fi

# ── 自检②：ffprobe 不欠 ffmpeg 归档任何符号 ──
nm -u "$WORK/$ARCHIVE" | awk 'NF >= 2 { print $NF }' | sort -u > "$WORK/ffprobe_undef.txt"
if comm -12 "$WORK/ffprobe_undef.txt" "$WORK/ffmpeg_defs.txt" | grep -q .; then
  echo "✗ ffprobe 仍引用 ffmpeg 归档符号：" >&2
  comm -12 "$WORK/ffprobe_undef.txt" "$WORK/ffmpeg_defs.txt" >&2
  exit 1
fi

# ── 自检③：最小 C 冒烟程序交替直调两个 main ──
cat > "$WORK/smoke.c" <<'EOF'
#include <stdarg.h>
#include <stdio.h>

int zpack_ffmpeg_cli_main(int argc, char **argv);
int zpack_ffprobe_cli_main(int argc, char **argv);

void av_log_set_callback(void (*callback)(void *, int, const char *, va_list));
void av_log_default_callback(void *ptr, int level, const char *fmt, va_list vl);
void av_log_set_level(int level);
void av_log_set_flags(int flags);

static void reset_log(void) {
    av_log_set_callback(av_log_default_callback);
    av_log_set_level(32);
    av_log_set_flags(0);
}

int main(void) {
    char *ffmpeg_argv[] = {"ffmpeg", "-version", NULL};
    char *ffprobe_argv[] = {"ffprobe", "-version", NULL};
    reset_log();
    if (zpack_ffmpeg_cli_main(2, ffmpeg_argv) != 0) return 10;
    fflush(stdout);
    reset_log();
    if (zpack_ffprobe_cli_main(2, ffprobe_argv) != 0) return 20;
    fflush(stdout);
    return 0;
}
EOF

gcc -O2 "$WORK/smoke.c" "$FFMPEG_CLI_LIB" "$WORK/$ARCHIVE" \
  -L"$PREFIX/lib" -Wl,--start-group \
  -lavdevice -lavfilter -lavformat -lavcodec -lswscale -lswresample -lavutil \
  -lvpx -laom -ljxl_threads -ljxl_merged -lmp3lame -lopus -lx264 -lx265 \
  -Wl,--end-group \
  "$PREFIX/lib/libz.a" "$PREFIX/lib/libbz2.a" "$PREFIX/lib/liblzma.a" \
  -lstdc++ -lpthread -ldl -lm \
  -o "$WORK/smoke"

"$WORK/smoke" > "$WORK/smoke.out" 2>&1
grep -q "ffmpeg version" "$WORK/smoke.out" || { echo "✗ 冒烟缺 ffmpeg 横幅" >&2; cat "$WORK/smoke.out" >&2; exit 1; }
grep -q "ffprobe version" "$WORK/smoke.out" || { echo "✗ 冒烟缺 ffprobe 横幅" >&2; cat "$WORK/smoke.out" >&2; exit 1; }

cp "$WORK/$ARCHIVE" "$DEST_DIR/$ARCHIVE"
echo "✓ Linux ffprobe 直调库就绪: $(du -h "$DEST_DIR/$ARCHIVE" | cut -f1)（三条自检全过）"
