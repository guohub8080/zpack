#!/usr/bin/env bash
# Windows x86_64（MSYS2/UCRT64）的 ffprobe 进程内直调对象库（私有依赖闭包 + objcopy 目标层符号前缀改名）。
# 产出：build_cli/windows/prefix/lib/libzpack_ffprobe_cli.a
#
# Windows 专属避坑：
#   - 绕过陷阱 #15（fftools/cmdutils.h 在 _WIN32 下 #undef main 使 -Dmain= 失效）：直接对已编译的
#     fftools COFF .o 闭包副本执行 objcopy --redefine-syms，将 main → zpack_ffprobe_cli_main、其余全局定义
#     符号统一加 zpack_ffprobe_ 前缀；同时完整保留 deps_static.sh 已打好的 prepare_app_arguments 补丁（陷阱 #17）。
# 收尾三条硬门禁自检：
#   ① 与 libzpack_ffmpeg_cli.a 零同名全局定义；
#   ② 单独链接 ffprobe_only.exe（不含 libzpack_ffmpeg_cli.a），实证不欠 ffmpeg 归档任何符号；
#   ③ 按 rust-core/build.rs 同一套线性静态库顺序（无 --start-group）链接并实跑 smoke.exe，
#      在单进程内交替直调 zpack_ffmpeg_cli_main 与 zpack_ffprobe_cli_main 核对横幅。
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
PREFIX="$HERE/prefix"
FFMPEG_SRC="${FFMPEG_SRC:-$HERE/src/ffmpeg}"
FFMPEG_CLI_LIB="$PREFIX/lib/libzpack_ffmpeg_cli.a"
ARCHIVE="libzpack_ffprobe_cli.a"
DEST_DIR="$PREFIX/lib"

if [ -f "$DEST_DIR/$ARCHIVE" ] && [ "${FORCE:-0}" != "1" ]; then
  echo "✓ ffprobe 直调库已就绪: $(du -h "$DEST_DIR/$ARCHIVE" | cut -f1)（FORCE=1 重铸）"
  exit 0
fi
[ -f "$FFMPEG_SRC/ffbuild/config.mak" ] || { echo "✗ 找不到 ffmpeg 构建树的 config.mak: $FFMPEG_SRC" >&2; exit 1; }
[ -f "$FFMPEG_CLI_LIB" ] || { echo "✗ 缺少 $FFMPEG_CLI_LIB" >&2; exit 1; }
[ -f "$FFMPEG_SRC/fftools/ffprobe.o" ] && [ -f "$FFMPEG_SRC/fftools/opt_common.o" ] \
  || { echo "✗ fftools 对象不完整（需先编译 FFmpeg）" >&2; exit 1; }

WORK="$(mktemp -d -t zpack-ffprobe-XXXXXX)"
[ "${KEEP_WORK:-0}" = "1" ] || trap 'rm -rf "$WORK"' EXIT
cd "$FFMPEG_SRC"

SHARED_OBJS="$(find fftools -name '*.o' | grep -Ev '/(ffmpeg|ffprobe|ffplay)\.o$|ffplay_renderer|_zpack\.o$' | sort)"

# 提取 COFF 对象中的真实 C 全局定义符号（过滤 .text/.rdata$/.pdata/.xdata 等节符号与弱内联符号）
extract_defined_c_syms() {
  nm -g --defined-only "$1" \
    | awk 'NF >= 3 && $(NF-1) ~ /^[TDBRC]$/ && $NF ~ /^[A-Za-z_][A-Za-z0-9_]*$/ { print $NF }'
}

extract_undef_c_syms() {
  nm -u "$1" \
    | awk 'NF >= 2 && $NF ~ /^[A-Za-z_][A-Za-z0-9_]*$/ { print $NF }'
}

# ── 依赖闭包计算 ──
: > "$WORK/defs.txt"
for object in $SHARED_OBJS fftools/ffprobe.o; do
  extract_defined_c_syms "$object" | awk -v holder="$object" '{ print $1 "\t" holder }' >> "$WORK/defs.txt"
done

PRIVATE_OBJS="fftools/ffprobe.o"
FRONTIER="$PRIVATE_OBJS"
while [ -n "$FRONTIER" ]; do
  NEXT_FRONTIER=""
  for object in $FRONTIER; do
    for symbol in $(extract_undef_c_syms "$object"); do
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
          case " $PRIVATE_OBJS " in
            *" $definer "*) ;;
            *)
              PRIVATE_OBJS="$PRIVATE_OBJS $definer"
              NEXT_FRONTIER="$NEXT_FRONTIER $definer"
              ;;
          esac
        done
      fi
    done
  done
  FRONTIER="$NEXT_FRONTIER"
done

# ── 生成 objcopy 符号重命名映射表（绕过 _WIN32 下 #undef main 宏取消陷阱）──
: > "$WORK/redefine.raw"
for object in $PRIVATE_OBJS; do
  extract_defined_c_syms "$object" | awk '
    $1 == "main" { print "main zpack_ffprobe_cli_main"; next }
    { print $1 " zpack_ffprobe_" $1 }
  ' >> "$WORK/redefine.raw"
done
sort -u -o "$WORK/redefine.txt" "$WORK/redefine.raw"
grep -q "^main zpack_ffprobe_cli_main$" "$WORK/redefine.txt" \
  || { echo "✗ ffprobe.o 未发现 main 入口符号" >&2; exit 1; }

# ── 目标文件层批量改名并归档 ──
PRIVATE_OUT=""
obj_idx=0
for object in $PRIVATE_OBJS; do
  obj_idx=$((obj_idx + 1))
  flat_name="$(printf '%02d_%s' "$obj_idx" "$(basename "${object%.o}")")_ffprobe_zpack.o"
  output_object="$WORK/$flat_name"
  objcopy --redefine-syms="$WORK/redefine.txt" "$object" "$output_object"
  PRIVATE_OUT="$PRIVATE_OUT $output_object"
done
ar rcs "$WORK/$ARCHIVE" $PRIVATE_OUT

# ── 自检①：与 libzpack_ffmpeg_cli.a 零同名非弱全局定义 ──
extract_defined_c_syms "$FFMPEG_CLI_LIB" | sort -u > "$WORK/ffmpeg_defs.txt"
extract_defined_c_syms "$WORK/$ARCHIVE" | sort -u > "$WORK/ffprobe_defs.txt"
if comm -12 "$WORK/ffmpeg_defs.txt" "$WORK/ffprobe_defs.txt" | grep -q .; then
  echo "✗ ffmpeg 与 ffprobe 存在同名全局定义：" >&2
  comm -12 "$WORK/ffmpeg_defs.txt" "$WORK/ffprobe_defs.txt" >&2
  exit 1
fi

# 准备与 rust-core/build.rs 完全一致的线性静态库与系统库参数（无 --start-group，顺带验证 GNU ld 单遍拓扑顺序）
STATIC_RUNTIME_ARGS=()
for rt_lib in z bz2 lzma iconv stdc++ atomic winpthread; do
  if [ -f "$PREFIX/lib/lib${rt_lib}.a" ]; then
    STATIC_RUNTIME_ARGS+=("$PREFIX/lib/lib${rt_lib}.a")
  fi
done
if [ ! -f "$PREFIX/lib/libwinpthread.a" ] && [ -f "$PREFIX/lib/libpthread.a" ]; then
  STATIC_RUNTIME_ARGS+=("$PREFIX/lib/libpthread.a")
fi

WIN32_SYS_LIBS=(
  -lws2_32 -lsecur32 -lbcrypt -lncrypt -lcrypt32
  -lole32 -loleaut32 -luuid -lstrmiids -lmfuuid
  -lgdi32 -luser32 -ladvapi32 -lshell32 -lshlwapi
  -lpsapi -lvfw32 -lavicap32 -lwinmm -limm32 -lcfgmgr32 -luserenv
)

LIBAV_LINEAR_LIBS=(
  -L"$PREFIX/lib"
  -lavdevice -lavfilter -lavformat -lavcodec -lswscale -lswresample -lavutil
  -lvpx -laom -ljxl_threads -ljxl_merged -lmp3lame -lopus -lx264 -lx265
  -lavutil
)

# ── 自检②：仅链 libzpack_ffprobe_cli.a（不带 libzpack_ffmpeg_cli.a），实证零符号倒欠 ──
cat > "$WORK/ffprobe_only.c" <<'EOF'
int zpack_ffprobe_cli_main(int argc, char **argv);
int main(void) {
    char *argv[] = {"ffprobe", "-version", 0};
    return zpack_ffprobe_cli_main(2, argv);
}
EOF

gcc -O2 "$WORK/ffprobe_only.c" "$WORK/$ARCHIVE" \
  "${LIBAV_LINEAR_LIBS[@]}" \
  "${STATIC_RUNTIME_ARGS[@]}" \
  "${WIN32_SYS_LIBS[@]}" \
  -static-libgcc \
  -o "$WORK/ffprobe_only.exe"

# ── 自检③：单进程内同时链入并交替调用 ffmpeg + ffprobe 两个 main ──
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
  "${LIBAV_LINEAR_LIBS[@]}" \
  "${STATIC_RUNTIME_ARGS[@]}" \
  "${WIN32_SYS_LIBS[@]}" \
  -static-libgcc \
  -o "$WORK/smoke.exe"

"$WORK/smoke.exe" > "$WORK/smoke.out" 2>&1
grep -q "ffmpeg version" "$WORK/smoke.out" || { echo "✗ 冒烟缺 ffmpeg 横幅" >&2; cat "$WORK/smoke.out" >&2; exit 1; }
grep -q "ffprobe version" "$WORK/smoke.out" || { echo "✗ 冒烟缺 ffprobe 横幅" >&2; cat "$WORK/smoke.out" >&2; exit 1; }

cp "$WORK/$ARCHIVE" "$DEST_DIR/$ARCHIVE"
echo "✓ Windows ffprobe 直调库就绪: $(du -h "$DEST_DIR/$ARCHIVE" | cut -f1)（三条自检全过）"
