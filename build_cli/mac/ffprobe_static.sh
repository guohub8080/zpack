#!/usr/bin/env bash
# mac 产线的 ffprobe 进程内直调对象库：Rust 媒体引擎取流信息用（官方 ffprobe 的 JSON 输出）。
# 由 ffmpeg_static.sh 在 libav 家族与 ffmpeg CLI 对象库之后调用；源码树在时也可以单独跑。
# 产出：prefix/lib/libzpack_ffprobe_cli.a（rust-core/build.rs 直接链接）。
#
# 为什么不能「ffprobe.o 改个 main 名就归档」（2026-12-10 踩过）：
#   ffprobe 与 ffmpeg 同进一个进程，而 fftools 的每个工具自带一份「每工具全局量」——
#   8.1.2 / 9.0 里是 program_name / program_birth_year / show_help_default，定义在各自的 main 文件、
#   被共享的 opt_common.c 引用。两个归档成员里的同名定义，链接器只给警告（ld: duplicate symbol …）
#   且退出码 0，谁胜出看链接顺序——实测 ffprobe -version 打出的是「ffmpeg version」。
#   所以 ffprobe 自成一套：它引用到的 fftools 对象（依赖闭包）各编一份私有副本，私有副本的外部符号
#   全部经预处理宏加前缀，与 ffmpeg 只共享 libav 库。mac 没有 objcopy（Xcode 工具链不带），改名走
#   -include 一个生成的宏头——与 -Dmain= 是同一个手法。
#   闭包是算出来的不是写死的：8.1.2 实测 = ffprobe + cmdutils + opt_common + textformat 的 11 个对象
#   （只看 fftools/*.o 会漏掉子目录）。
#
# 收尾自检三条，不过就退出非 0：
#   ① 两套对象没有同名的外部定义（nm 对着两份归档比）；
#   ② ffprobe 这一套不欠 ffmpeg CLI 归档里的任何符号（依赖闭包走全了）；
#   ③ 一个几行的 C 程序把两个 main 交替各调一次，横幅与用法必须是各自的程序名（直接链接，不经 Rust）。
#     注意 rustc 在 mac 上恒带 -Wl,-dead_strip，Apple ld 在这个旗标下把归档成员间的重复定义降级成
#     「警告 + 退出码 0」——所以①不能指望链接器报错，得 nm 对着比。
# 幂等：库存在即跳过；FORCE=1 重铸；KEEP_WORK=1 保留中间产物（默认用完即清）。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"        # build_cli/mac
REPO_ROOT="$(cd "$ROOT/../.." && pwd)"
PREFIX="$ROOT/prefix"
FFMPEG_SRC="$ROOT/src/ffmpeg"
FFMPEG_CLI_LIB="$PREFIX/lib/libzpack_ffmpeg_cli.a"
ARCHIVE="libzpack_ffprobe_cli.a"
DEST_DIR="$PREFIX/lib"

if [ -f "$DEST_DIR/$ARCHIVE" ] && [ "${FORCE:-0}" != "1" ]; then
  echo "ffprobe 直调库已就绪: $(du -h "$DEST_DIR/$ARCHIVE" | cut -f1)（FORCE=1 重铸）"
  exit 0
fi
[ -f "$FFMPEG_SRC/ffbuild/config.mak" ] || { echo "✗ 找不到 ffmpeg 源码树的 config.mak：先跑 build_cli/mac/ffmpeg_static.sh"; exit 1; }
[ -f "$FFMPEG_CLI_LIB" ] || { echo "✗ ffmpeg CLI 对象库不在：先跑 build_cli/mac/ffmpeg_static.sh"; exit 1; }
[ -f "$FFMPEG_SRC/fftools/ffprobe.o" ] && [ -f "$FFMPEG_SRC/fftools/opt_common.o" ] \
  || { echo "✗ fftools 的对象还没编（缺 ffprobe.o / opt_common.o）：先跑 build_cli/mac/ffmpeg_static.sh"; exit 1; }

WORK="$(mktemp -d)"
[ "${KEEP_WORK:-0}" = "1" ] || trap 'rm -rf "$WORK"' EXIT
cd "$FFMPEG_SRC"
# 与 make 编这些对象时同一份旗标（configure 产出的 CFLAGS + CPPFLAGS；$(SRC_PATH) 换成本地路径）
CONFIG_FLAGS=$(grep -E "^(CFLAGS|CPPFLAGS)=" ffbuild/config.mak | sed "s/^[A-Z]*=//;s|\$(SRC_PATH)|$(pwd)|g" | tr '\n' ' ')
# ffmpeg CLI 归档收的共享对象——与 ffmpeg_static.sh 里 ar rcs 那一行同一个排除表达式
SHARED_OBJS=$(ls fftools/*.o fftools/*/*.o | grep -vE '/(ffmpeg|ffprobe|ffplay)\.o$|ffplay_renderer|_zpack\.o$')

# ── 依赖闭包：从 ffprobe 出发沿「fftools 对象之间的引用」走到底，走到的对象都要有私有副本 ──
# 定义表：每行「符号\t对象」（nm 输出的最后一个字段是带前导下划线的符号名）。ffmpeg 的 main 对象与
# 改名对象不在表里——闭包不许走到它们身上，真需要会在自检②里报出来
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
      # 私有集合里已有定义者就算解析掉（opt_common 引用 show_help_default，ffprobe 自己就定义了它）：
      # 改名之后这条引用只认私有副本，不该把 ffmpeg 那边的定义者也拉进来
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

# ── 改名头：私有副本（含 ffprobe）定义的全部外部符号 → #define 原名 zpack_ffprobe_原名 ──
# main 归 -Dmain= 管（只 ffprobe 有）；不是普通 C 标识符的符号原样留着——真撞了名，自检①会报
: > "$WORK/rename.h"
for object in $PRIVATE_OBJS; do
  nm -g --defined-only "$object" | awk '{ print $NF }' | sed 's/^_//' \
    | awk '/^[A-Za-z_][A-Za-z0-9_]*$/ && $0 != "main" { print "#define " $0 " zpack_ffprobe_" $0 }' >> "$WORK/rename.h"
done
sort -u -o "$WORK/rename.h" "$WORK/rename.h"

# ── 编私有副本 ──
PRIVATE_OUT=""
for object in $PRIVATE_OBJS; do
  source_file="${object%.o}.c"
  output_object="$WORK/$(basename "${object%.o}")_ffprobe_zpack.o"
  main_flag=""
  if [ "$object" = "fftools/ffprobe.o" ]; then
    output_object="$WORK/ffprobe_zpack.o"
    main_flag="-Dmain=zpack_ffprobe_cli_main"
  fi
  [ -f "$source_file" ] || { echo "✗ ${object} 没有对应的 C 源文件（${source_file}），进不了 ffprobe 的私有副本"; exit 1; }
  eval cc $CONFIG_FLAGS -I. -include "$WORK/rename.h" $main_flag -Wno-error=missing-prototypes \
    -c "$source_file" -o "$output_object"
  PRIVATE_OUT="$PRIVATE_OUT $output_object"
done
ar rcs "$WORK/$ARCHIVE" $PRIVATE_OUT

# ── 自检①：两套对象没有同名的外部定义 ──
nm -g --defined-only "$FFMPEG_CLI_LIB" | awk 'NF >= 3 { print $NF }' | sort -u > "$WORK/ffmpeg_defs.txt"
nm -g --defined-only "$WORK/$ARCHIVE" | awk 'NF >= 3 { print $NF }' | sort -u > "$WORK/ffprobe_defs.txt"
if comm -12 "$WORK/ffmpeg_defs.txt" "$WORK/ffprobe_defs.txt" | grep -q .; then
  echo "✗ 两套对象有同名的外部定义（链接器只警告，谁胜出看链接顺序）:"
  comm -12 "$WORK/ffmpeg_defs.txt" "$WORK/ffprobe_defs.txt"
  exit 1
fi
# ── 自检②：ffprobe 这一套不欠 ffmpeg CLI 归档的任何符号 ──
nm -u "$WORK/$ARCHIVE" | awk 'NF >= 2 { print $NF }' | sort -u > "$WORK/ffprobe_undef.txt"
if comm -12 "$WORK/ffprobe_undef.txt" "$WORK/ffmpeg_defs.txt" | grep -q .; then
  echo "✗ ffprobe 这一套还在引用 ffmpeg CLI 归档的符号（依赖闭包没走全）:"
  comm -12 "$WORK/ffprobe_undef.txt" "$WORK/ffmpeg_defs.txt"
  exit 1
fi

# ── 自检③：两个 main 交替直调，横幅与用法各是各的程序名 ──
export PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig"
cat > "$WORK/smoke.c" <<'EOF'
#include <stdio.h>

int zpack_ffmpeg_cli_main(int argc, char **argv);
int zpack_ffprobe_cli_main(int argc, char **argv);

/* libavutil 的日志回调 / 级别 / 标志是进程级的全局量，两个 main 都会改它且不还原
   （-version 把回调换成只写 stdout 的 log_callback_help，之后连 debug 日志都漏出来）。
   同一个进程里换工具前复位到新进程的初值——Rust 侧每次调用前做同样三下 */
void av_log_set_callback(void (*callback)(void *, int, const char *, __builtin_va_list));
void av_log_default_callback(void *ptr, int level, const char *fmt, __builtin_va_list vl);
void av_log_set_level(int level);
void av_log_set_flags(int flags);

/* 每一步之前打一行分界标记：脚本按标记切段，逐步断言 */
static int reset_and_run(int (*tool_main)(int, char **), char **argv)
{
    av_log_set_callback(av_log_default_callback);
    av_log_set_level(32 /* AV_LOG_INFO */);
    av_log_set_flags(0);
    return tool_main(2, argv);
}

#define STEP_MARK "\n==zpack-smoke-step==\n"

int main(void) {
    char *ffprobe_version_argv[] = {"ffprobe", "-version", NULL};
    char *ffmpeg_version_argv[] = {"ffmpeg", "-version", NULL};
    char *ffprobe_help_argv[] = {"ffprobe", "-h", NULL};
    char *ffmpeg_help_argv[] = {"ffmpeg", "-h", NULL};
    int failed = 0;
    /* ffprobe 先跑：之后 ffmpeg 的横幅与用法不能被它带偏，反过来也一样 */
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
# 与 Go 侧 go-astiav 的 #cgo pkg-config 同一份模块表
if ! cc "$WORK/smoke.c" -o "$WORK/smoke" "$FFMPEG_CLI_LIB" "$WORK/$ARCHIVE" \
    $(pkg-config --static --libs libavcodec libavdevice libavfilter libavformat libswresample libswscale libavutil) \
    2> "$WORK/link.err"; then
  echo "✗ 自检程序链接失败:"
  grep -v "was built for newer" "$WORK/link.err"
  exit 1
fi
# 出生年份是 fftools 里写死的常量（ffmpeg 2000 / ffprobe 2007）：横幅里的年份对得上，说明三个每工具全局量绑的都是自己那份
"$WORK/smoke" > "$WORK/smoke.out" 2>&1 || { echo "✗ 自检程序运行失败:"; head -20 "$WORK/smoke.out"; exit 1; }
# 出生年份是 fftools 里写死的常量（ffmpeg 2000 / ffprobe 2007）：横幅里的年份对得上，说明三个每工具全局量绑的都是自己那份
# 按分界标记切段，每一步的输出各落一个文件——管道那头的 grep -q / head 找到就退，pipefail 会把
# 上游 awk 的 SIGPIPE 记成失败，所以不边切边查
for step in 1 2 3 4 5; do
  awk -v step="$step" '/^==zpack-smoke-step==$/ { seen += 1; next } seen == step' "$WORK/smoke.out" > "$WORK/step$step.out"
done
smoke_fail() { echo "✗ ${1}:"; head -12 "$WORK/step${2}.out"; exit 1; }
# 出生年份是 fftools 里写死的常量（ffmpeg 2000 / ffprobe 2007）：横幅里的年份对得上，说明三个每工具全局量绑的都是自己那份
head -n 1 "$WORK/step1.out" | grep -q '^ffprobe version .*Copyright (c) 2007-' \
  || smoke_fail "第 1 步 ffprobe -version 的横幅不对（program_name / program_birth_year 绑到了 ffmpeg 那份）" 1
head -n 1 "$WORK/step2.out" | grep -q '^ffmpeg version .*Copyright (c) 2000-' \
  || smoke_fail "第 2 步 ffmpeg -version 的横幅不对（被先跑的 ffprobe 带偏）" 2
head -n 1 "$WORK/step3.out" | grep -q '^ffprobe version ' \
  || smoke_fail "第 3 步 ffprobe -version 的横幅不对（被中间跑的 ffmpeg 带偏）" 3
grep -q 'usage: ffprobe \[OPTIONS\]' "$WORK/step4.out" || smoke_fail "第 4 步 ffprobe -h 的用法文本不对（show_help_default 绑到了 ffmpeg 那份）" 4
grep -q 'usage: ffmpeg \[options\]' "$WORK/step5.out" || smoke_fail "第 5 步 ffmpeg -h 的用法文本不对" 5

mkdir -p "$DEST_DIR"
cp "$WORK/$ARCHIVE" "$DEST_DIR/$ARCHIVE"
echo "ffprobe 直调库就绪: $(du -h "$DEST_DIR/$ARCHIVE" | cut -f1)（私有副本 $(echo $PRIVATE_OBJS | wc -w | tr -d ' ') 个: $(echo $PRIVATE_OBJS | tr '\n' ' ')）"
