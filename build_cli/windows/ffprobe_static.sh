#!/usr/bin/env bash
# Windows x86_64（MSYS2/UCRT64）的 ffprobe 进程内直调对象库（私有依赖闭包 + C 源码级宏前缀隔离 + main 目标层改名）。
# 产出：build_cli/windows/prefix/lib/libzpack_ffprobe_cli.a
#
# Windows 专属双坑与治本解法：
#   1. 陷阱 #15：fftools/cmdutils.h 在 _WIN32 下 `#undef main` 会取消 `-Dmain=` 宏改名；
#   2. 陷阱 #41（2026-12-28 实测踩坑）：MinGW-w64 x86_64 GCC 访问 `extern const char program_name[]` /
#      `extern const int program_birth_year` 时会生成 `.rdata$.refptr.program_name`（`.linkonce discard` COMDAT）
#      间接指针节。若只对已编好的 COFF `.o` 做 `objcopy --redefine-syms`，`.refptr.program_name` 节符号仍保持原名，
#      链接时被 GNU ld 按 COMDAT 去重合并到先入链的 `libzpack_ffmpeg_cli.a` 上，导致 `ffprobe -version` 打出
#      `ffmpeg version ... Copyright (c) 2000-`。
#   → 治本：与 mac/linux 同源，从 C 源码挂 `-include rename.h` 重新编译私有闭包（让 GCC 直接生成
#     `.refptr.zpack_ffprobe_program_name`），再仅对 `ffprobe_zpack.o` 的 `main` 执行一次
#     `objcopy --redefine-sym main=zpack_ffprobe_cli_main` 绕开 `#undef main`。
#
# 收尾三条硬门禁自检：
#   ① 与 libzpack_ffmpeg_cli.a 零同名全局定义（含 `.refptr.*` COMDAT 符号）；
#   ② 单独链接 ffprobe_only.exe（不含 libzpack_ffmpeg_cli.a），实证不欠 ffmpeg 归档任何符号；
#   ③ 按 rust-core/build.rs 同一套线性静态库顺序链接并实跑 5 步交替冒烟程序（核对 2007/2000 出生年份与 -h 用法）。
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

CONFIG_FLAGS="$(grep -E "^(CFLAGS|CPPFLAGS)=" ffbuild/config.mak | tr -d '\r' | sed "s/^[A-Z]*=//;s|\$(SRC_PATH)|$(pwd)|g" | tr '\n' ' ')"
SHARED_OBJS="$(find fftools -name '*.o' | grep -Ev '/(ffmpeg|ffprobe|ffplay)\.o$|ffplay_renderer|_zpack\.o$' | sort)"

# 提取 COFF 对象中的非弱 C 标识符全局定义（用于计算闭包与生成 rename.h）
extract_defined_c_syms() {
  nm -g --defined-only "$1" | tr -d '\r' \
    | awk 'NF >= 3 && $(NF-1) !~ /^[WwVv]$/ && $NF ~ /^[A-Za-z_][A-Za-z0-9_]*$/ { print $NF }'
}

# 提取全部全局符号定义（含 MinGW x64 的 `.refptr.*` COMDAT 间接指针符号，用于自检①防重名合并）
extract_defined_syms_with_refptr() {
  nm -g --defined-only "$1" | tr -d '\r' \
    | awk 'NF >= 3 && $(NF-1) !~ /^[WwVv]$/ && $NF ~ /^(\.refptr\.)?[A-Za-z_][A-Za-z0-9_]*$/ { print $NF }'
}

extract_undef_c_syms() {
  nm -u "$1" | tr -d '\r' \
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

# ── 生成 C 源码级前缀改名头（让 GCC 直接产出 .refptr.zpack_ffprobe_*，彻底消解 COMDAT 碰撞）──
: > "$WORK/rename.raw"
for object in $PRIVATE_OBJS; do
  extract_defined_c_syms "$object" \
    | awk '$1 != "main" { print "#define " $1 " zpack_ffprobe_" $1 }' >> "$WORK/rename.raw"
done
sort -u -o "$WORK/rename.h" "$WORK/rename.raw"

for must_sym in program_name program_birth_year show_help_default show_version parse_options; do
  grep -q "^#define ${must_sym} zpack_ffprobe_${must_sym}$" "$WORK/rename.h" || {
    echo "✗ rename.h 缺少关键隔离符号: ${must_sym}" >&2
    exit 1
  }
done

# ── 从 C 源码重编私有副本，并对 ffprobe_zpack.o 的 main 做 objcopy 目标层改名 ──
PRIVATE_OUT=""
obj_idx=0
for object in $PRIVATE_OBJS; do
  source_file="${object%.o}.c"
  [ -f "$source_file" ] || { echo "✗ ${object} 缺少对应 C 源文件 ${source_file}" >&2; exit 1; }
  obj_idx=$((obj_idx + 1))
  output_object="$WORK/$(printf '%02d_%s' "$obj_idx" "$(basename "${object%.o}")")_ffprobe_zpack.o"
  if [ "$object" = "fftools/ffprobe.o" ]; then
    output_object="$WORK/ffprobe_zpack.o"
  fi
  eval gcc $CONFIG_FLAGS -I. -Ifftools -include "$WORK/rename.h" -Wno-error=missing-prototypes \
    -c "$source_file" -o "$output_object"
  if [ "$object" = "fftools/ffprobe.o" ]; then
    objcopy --redefine-sym main=zpack_ffprobe_cli_main "$output_object"
  fi
  PRIVATE_OUT="$PRIVATE_OUT $output_object"
done
ar rcs "$WORK/$ARCHIVE" $PRIVATE_OUT

# ── 自检①：与 libzpack_ffmpeg_cli.a 零同名全局定义（含 .refptr.* COMDAT 节符号）──
extract_defined_syms_with_refptr "$FFMPEG_CLI_LIB" | sort -u > "$WORK/ffmpeg_defs.txt"
extract_defined_syms_with_refptr "$WORK/$ARCHIVE" | sort -u > "$WORK/ffprobe_defs.txt"
if comm -12 "$WORK/ffmpeg_defs.txt" "$WORK/ffprobe_defs.txt" | grep -q .; then
  echo "✗ ffmpeg 与 ffprobe 存在同名全局或 .refptr 符号：" >&2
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

# ── 自检③：单进程内 5 步交替直调 ffprobe/ffmpeg 的 -version 与 -h，严验程序名、年份（2007 vs 2000）与用法互不串台 ──
cat > "$WORK/smoke.c" <<'EOF'
#include <stdarg.h>
#include <stdio.h>

int zpack_ffmpeg_cli_main(int argc, char **argv);
int zpack_ffprobe_cli_main(int argc, char **argv);

void av_log_set_callback(void (*callback)(void *, int, const char *, va_list));
void av_log_default_callback(void *ptr, int level, const char *fmt, va_list vl);
void av_log_set_level(int level);
void av_log_set_flags(int flags);

static int reset_and_run(int (*tool_main)(int, char **), char **argv) {
    av_log_set_callback(av_log_default_callback);
    av_log_set_level(32);
    av_log_set_flags(0);
    int rc = tool_main(2, argv);
    fflush(stdout);
    fflush(stderr);
    return rc;
}

#define STEP_MARK "\n==zpack-smoke-step==\n"

int main(void) {
    char *ffprobe_version_argv[] = {"ffprobe", "-version", NULL};
    char *ffmpeg_version_argv[] = {"ffmpeg", "-version", NULL};
    char *ffprobe_help_argv[] = {"ffprobe", "-h", NULL};
    char *ffmpeg_help_argv[] = {"ffmpeg", "-h", NULL};
    int failed = 0;

    printf(STEP_MARK); fflush(stdout);
    failed |= reset_and_run(zpack_ffprobe_cli_main, ffprobe_version_argv);
    printf(STEP_MARK); fflush(stdout);
    failed |= reset_and_run(zpack_ffmpeg_cli_main, ffmpeg_version_argv);
    printf(STEP_MARK); fflush(stdout);
    failed |= reset_and_run(zpack_ffprobe_cli_main, ffprobe_version_argv);
    printf(STEP_MARK); fflush(stdout);
    failed |= reset_and_run(zpack_ffprobe_cli_main, ffprobe_help_argv);
    printf(STEP_MARK); fflush(stdout);
    failed |= reset_and_run(zpack_ffmpeg_cli_main, ffmpeg_help_argv);
    return failed ? 1 : 0;
}
EOF

gcc -O2 "$WORK/smoke.c" "$FFMPEG_CLI_LIB" "$WORK/$ARCHIVE" \
  "${LIBAV_LINEAR_LIBS[@]}" \
  "${STATIC_RUNTIME_ARGS[@]}" \
  "${WIN32_SYS_LIBS[@]}" \
  -static-libgcc \
  -o "$WORK/smoke.exe"

"$WORK/smoke.exe" > "$WORK/smoke.raw" 2>&1 || {
  echo "✗ 冒烟程序退出非 0:" >&2
  cat "$WORK/smoke.raw" >&2
  exit 1
}
tr -d '\r' < "$WORK/smoke.raw" > "$WORK/smoke.out"

for step in 1 2 3 4 5; do
  awk -v step="$step" '/^==zpack-smoke-step==$/ { seen += 1; next } seen == step' "$WORK/smoke.out" > "$WORK/step$step.out"
done
smoke_fail() { echo "✗ ${1}:" >&2; head -n 12 "$WORK/step${2}.out" >&2; exit 1; }

head -n 1 "$WORK/step1.out" | grep -q '^ffprobe version .*Copyright (c) 2007-' \
  || smoke_fail "第 1 步 ffprobe -version 横幅或 2007 年份不对" 1
head -n 1 "$WORK/step2.out" | grep -q '^ffmpeg version .*Copyright (c) 2000-' \
  || smoke_fail "第 2 步 ffmpeg -version 横幅或 2000 年份不对" 2
head -n 1 "$WORK/step3.out" | grep -q '^ffprobe version .*Copyright (c) 2007-' \
  || smoke_fail "第 3 步 ffprobe -version 横幅被先跑的 ffmpeg 带偏" 3
grep -q 'usage: ffprobe \[OPTIONS\]' "$WORK/step4.out" \
  || smoke_fail "第 4 步 ffprobe -h 用法文本不对" 4
grep -q 'usage: ffmpeg \[options\]' "$WORK/step5.out" \
  || smoke_fail "第 5 步 ffmpeg -h 用法文本不对" 5

cp "$WORK/$ARCHIVE" "$DEST_DIR/$ARCHIVE"
echo "✓ Windows ffprobe 直调库就绪: $(du -h "$DEST_DIR/$ARCHIVE" | cut -f1)（私有副本 $(echo $PRIVATE_OBJS | wc -w | tr -d ' ') 个，三条自检全过）"
