#!/usr/bin/env bash
# 银河麒麟 V10 SP1（Kylin 版）一键启动脚本：
# 直接双击或经桌面图标调用，自动拉起本地回环桥接 `zpack-kylin`（前端资源已内嵌在二进制内，零散文件）
# 并用系统预装「奇安信可信浏览器」独立应用窗打开。
# 关闭浏览器窗口且无运行中任务后约 8～11 秒自动优雅退出后台进程，不留残留。
set -euo pipefail

APP_DIR="$(cd "$(dirname "$0")" && pwd)"
BRIDGE_BIN="$APP_DIR/zpack-kylin"
CLI_BIN="$APP_DIR/zpack"
DIST_DIR="$APP_DIR/dist"

export ZPACK_BIN="$CLI_BIN"
export QT_IM_MODULE="${QT_IM_MODULE:-fcitx}"
export GTK_IM_MODULE="${GTK_IM_MODULE:-fcitx}"
export XMODIFIERS="${XMODIFIERS:-@im=fcitx}"

if [ ! -x "$BRIDGE_BIN" ]; then
  echo "✗ 未找到可执行桥接程序：$BRIDGE_BIN" >&2
  exit 1
fi
if [ ! -x "$CLI_BIN" ]; then
  echo "✗ 未找到可执行核心引擎：$CLI_BIN" >&2
  exit 1
fi

if [ -f "$DIST_DIR/index.html" ]; then
  exec "$BRIDGE_BIN" --dist "$DIST_DIR" --open "$@"
fi
exec "$BRIDGE_BIN" --open "$@"
