#!/bin/bash
# 给 zpack 桌面壳的一页拍一张窗口截图（开发辅助，macOS）：起壳、等窗口、只截这个窗口、关壳。
# 用法：scripts/shot.sh <页名> <输出.png>
#   页名同环境变量 ZPACK_GUI_PAGE 的写法（compress / tasks / settings …）
#   ZPACK_GUI_DEMO_TASKS=1 时看板上预填样例任务卡；ZPACK_GUI_BIN 换被拍的二进制
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "${here}/../.." && pwd)"
page="${1:?用法：shot.sh <页名> <输出.png>}"
out="${2:?用法：shot.sh <页名> <输出.png>}"
bin="${ZPACK_GUI_BIN:-${root}/target/debug/zpack-gui}"

ZPACK_GUI_PAGE="${page}" "${bin}" >/dev/null 2>&1 &
pid=$!
trap 'kill "${pid}" 2>/dev/null || true' EXIT

# 等窗口上屏：最多十秒
window_id=""
for _attempt in 1 2 3 4 5 6 7 8 9 10; do
  sleep 1
  first_line="$(swift "${here}/window-id.swift" zpack-gui 2>/dev/null | /usr/bin/head -1 || true)"
  window_id="${first_line%% *}"
  if [ -n "${window_id}" ]; then
    break
  fi
done
if [ -z "${window_id}" ]; then
  echo "没等到窗口（${page}）" >&2
  exit 1
fi

# 鼠标停在哪，截出来就是哪里的悬停态（要无悬停的图，先用电脑操控把指针挪到空白处——
# 不在这里挪鼠标：那属于界面自动化，只走电脑操控一条路）
# 等首帧之后的字体与布局都落定
sleep 2
screencapture -l"${window_id}" -o "${out}"
echo "${first_line}"
