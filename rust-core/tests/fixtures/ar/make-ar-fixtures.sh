#!/bin/bash
# 重新生成本目录里由系统工具造的 ar 夹具（macOS 的 BSD ar）：
#   bsd.ar   ar rcS 造（不带符号表）：`#1/N` 的长名（带空格的名字、中文名）、执行位、奇数长度的成员
# basic.ar 与 gnu.ar 是手拼的 GNU 系（长名表 + /N），gnu.ar 由 rust-core 的 containertests::write_ar_fixtures 写出。
# 解出来的树与 `ar x` 逐字节一致（含权限位）。
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d "${TMPDIR:-/tmp}/zpack-ar-fixtures.XXXXXX")"
trap 'rm -rf "$work"' EXIT
cd "$work"
printf 'bsd body\n' >"plain.txt"
printf 'ts' >"trailing space "
printf '目录里的中文文件\n' >"载荷 文件.txt"
printf '#!/bin/sh\necho hi\n' >"exec.sh"
chmod 755 "exec.sh"
printf 'x' >"odd.bin"
# -S：不写符号表（macOS 的 ar 只认 Mach-O 目标文件，带 s 会把普通文件丢掉）
ar rcS bsd.ar plain.txt "trailing space " "载荷 文件.txt" exec.sh odd.bin
cp bsd.ar "$here/bsd.ar"
echo "$here/bsd.ar  $(stat -f %z "$here/bsd.ar") 字节"
