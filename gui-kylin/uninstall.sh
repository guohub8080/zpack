#!/usr/bin/env bash
# 银河麒麟 V10 SP1（Kylin 版）一键干净卸载脚本：
# 1. 自动结束仍在运行的 zpack-kylin 进程；
# 2. 清理桌面图标、开始菜单项、~/.local/bin/zpack 软链以及安装时写入的光驱 udev/sudoers 规则；
# 3. 安全解锁权限并彻底删除安装目录（默认 ~/zpack-kylin；加 --keep-debug 可保留 Debug/ 日志）。
# 注意：麒麟桌面图标右键「卸载」仅针对 apt/dpkg 软件包，离线绿色版请直接运行本脚本卸载。
set -euo pipefail

KEEP_DEBUG=0
NO_SUDO=0

for arg in "$@"; do
  case "$arg" in
    --keep-debug) KEEP_DEBUG=1 ;;
    --no-sudo) NO_SUDO=1 ;;
    -h|--help)
      echo "用法: sudo bash uninstall.sh [--keep-debug]   或   bash uninstall.sh [--keep-debug] [--no-sudo]"
      exit 0
      ;;
    *)
      echo "未知参数: $arg（支持 --keep-debug / --no-sudo）" >&2
      exit 2
      ;;
  esac
done

if [ "$(id -u)" -eq 0 ] && [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != "root" ]; then
  TARGET_HOME="$(getent passwd "$SUDO_USER" 2>/dev/null | cut -d: -f6 || true)"
  [ -n "$TARGET_HOME" ] || TARGET_HOME="/home/$SUDO_USER"
else
  TARGET_HOME="$HOME"
fi

INSTALL_DIR="${ZPACK_KYLIN_HOME:-$TARGET_HOME/zpack-kylin}"
APPS_DIR="$TARGET_HOME/.local/share/applications"
LOCAL_BIN="$TARGET_HOME/.local/bin"
if [ -d "$TARGET_HOME/桌面" ]; then
  DESKTOP_DIR="$TARGET_HOME/桌面"
elif [ -d "$TARGET_HOME/Desktop" ]; then
  DESKTOP_DIR="$TARGET_HOME/Desktop"
else
  DESKTOP_DIR="$(xdg-user-dir DESKTOP 2>/dev/null || echo "$TARGET_HOME/Desktop")"
fi

# 切回用户主目录，防止从 INSTALL_DIR 内部直接运行 uninstall.sh 时工作目录被删导致异常
cd "$TARGET_HOME" 2>/dev/null || cd /

echo "── 1/4 停止运行中的 zpack-kylin 进程 ──"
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

echo "── 2/4 移除桌面图标、开始菜单项与 CLI 软链 ──"
rm -f "$DESKTOP_DIR/zpack-kylin.desktop" "$APPS_DIR/zpack-kylin.desktop" "$LOCAL_BIN/zpack"
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
fi

echo "── 3/4 清理光驱 udev 与 sudoers 规则 ──"
UDEV_RULE="/etc/udev/rules.d/99-zpack-optical.rules"
SUDOERS_FILE="/etc/sudoers.d/zpack-optical"
if [ -e "$UDEV_RULE" ] || [ -e "$SUDOERS_FILE" ]; then
  if [ "$(id -u)" -eq 0 ]; then
    rm -f "$UDEV_RULE" "$SUDOERS_FILE"
    command -v udevadm >/dev/null 2>&1 && udevadm control --reload-rules >/dev/null 2>&1 || true
  elif [ "$NO_SUDO" = "0" ] && command -v sudo >/dev/null 2>&1 && { [ -t 0 ] || sudo -n true >/dev/null 2>&1; }; then
    sudo rm -f "$UDEV_RULE" "$SUDOERS_FILE" || true
    command -v udevadm >/dev/null 2>&1 && sudo udevadm control --reload-rules >/dev/null 2>&1 || true
  fi
fi

echo "── 4/4 清理安装目录 $INSTALL_DIR ──"
case "$INSTALL_DIR" in
  ""|"/"|"$TARGET_HOME"|"$TARGET_HOME/")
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
    echo "✓ 卸载完成（已彻底清理 $INSTALL_DIR、快捷方式与系统光驱规则）"
  fi
else
  echo "✓ 安装目录已不存在，已清理残留快捷方式与系统规则"
fi
