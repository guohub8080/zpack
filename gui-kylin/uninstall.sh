#!/usr/bin/env bash
# 银河麒麟 V10 SP1（Kylin 版）一键干净卸载脚本：
# 1. 自动结束仍在运行的 zpack-kylin 进程；
# 2. 清理桌面图标、开始菜单项与 ~/.local/bin/zpack 软链；
# 3. 安全解锁权限并彻底删除安装目录（默认 ~/zpack-kylin；加 --keep-debug 可保留 Debug/ 日志）。
# 注意：麒麟桌面图标右键「卸载」仅针对 apt/dpkg 软件包，离线绿色版请直接运行本脚本卸载。
set -euo pipefail

INSTALL_DIR="${ZPACK_KYLIN_HOME:-$HOME/zpack-kylin}"
APPS_DIR="$HOME/.local/share/applications"
LOCAL_BIN="$HOME/.local/bin"
DESKTOP_DIR="$(xdg-user-dir DESKTOP 2>/dev/null || echo "$HOME/Desktop")"
[ -d "$DESKTOP_DIR" ] || DESKTOP_DIR="$HOME/桌面"
KEEP_DEBUG=0

for arg in "$@"; do
  case "$arg" in
    --keep-debug) KEEP_DEBUG=1 ;;
    -h|--help)
      echo "用法: bash uninstall.sh [--keep-debug]"
      exit 0
      ;;
    *)
      echo "未知参数: $arg（支持 --keep-debug）" >&2
      exit 2
      ;;
  esac
done

# 切回用户主目录，防止从 INSTALL_DIR 内部直接运行 uninstall.sh 时工作目录被删导致异常
cd "$HOME"

echo "── 1/3 停止运行中的 zpack-kylin 进程 ──"
if command -v pgrep >/dev/null 2>&1 && pgrep -x zpack-kylin >/dev/null 2>&1; then
  pkill -TERM -x zpack-kylin 2>/dev/null || true
  for _ in 1 2 3 4 5 6; do
    pgrep -x zpack-kylin >/dev/null 2>&1 || break
    sleep 0.3
  done
  if pgrep -x zpack-kylin >/dev/null 2>&1; then
    pkill -KILL -x zpack-kylin 2>/dev/null || true
  fi
fi

echo "── 2/3 移除桌面图标、开始菜单项与 CLI 软链 ──"
rm -f "$DESKTOP_DIR/zpack-kylin.desktop" "$APPS_DIR/zpack-kylin.desktop" "$LOCAL_BIN/zpack"
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
fi

echo "── 3/3 清理安装目录 $INSTALL_DIR ──"
case "$INSTALL_DIR" in
  ""|"/"|"$HOME"|"$HOME/")
    echo "✗ 拒绝删除危险目录：$INSTALL_DIR" >&2
    exit 1
    ;;
esac

if [ -d "$INSTALL_DIR" ]; then
  chmod -R u+rwX "$INSTALL_DIR" 2>/dev/null || true
  if [ "$KEEP_DEBUG" = "1" ] && [ -d "$INSTALL_DIR/Debug" ]; then
    for entry in "$INSTALL_DIR"/*; do
      [ -e "$entry" ] || continue
      if [ "$(basename "$entry")" != "Debug" ]; then
        rm -rf "$entry"
      fi
    done
    echo "✓ 卸载完成（已按 --keep-debug 保留 $INSTALL_DIR/Debug）"
  else
    rm -rf "$INSTALL_DIR"
    echo "✓ 卸载完成（已彻底清理 $INSTALL_DIR 与全部快捷方式）"
  fi
else
  echo "✓ 安装目录已不存在，已清理残留快捷方式"
fi
