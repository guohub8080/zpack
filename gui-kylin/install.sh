#!/usr/bin/env bash
# 银河麒麟 V10 SP1（Kylin 版）一键离线安装 / 强制覆盖升级脚本：
# 1. 自动结束仍在后台运行的旧版 zpack-kylin 进程（彻底避免 Linux ETXTBSY "Text file busy" 覆盖失败）；
# 2. 解锁旧目录只读权限、强删旧版程序与旧版散落 dist/（保留 Debug/ 历史日志），强制覆盖复制到 ~/zpack-kylin；
# 3. 覆盖刷新桌面与开始菜单（UKUI 应用菜单）「zpack (Kylin版)」图标与 ~/.local/bin/zpack 软链，并校验字节一致。
set -euo pipefail

SRC_DIR="$(cd "$(dirname "$0")" && pwd)"
INSTALL_DIR="${ZPACK_KYLIN_HOME:-$HOME/zpack-kylin}"
APPS_DIR="$HOME/.local/share/applications"
LOCAL_BIN="$HOME/.local/bin"
DESKTOP_DIR="$(xdg-user-dir DESKTOP 2>/dev/null || echo "$HOME/Desktop")"
[ -d "$DESKTOP_DIR" ] || DESKTOP_DIR="$HOME/桌面"

stop_running_bridge() {
  if ! command -v pgrep >/dev/null 2>&1; then
    return 0
  fi
  if pgrep -x zpack-kylin >/dev/null 2>&1; then
    echo "── 检测到旧版 zpack-kylin 仍在运行，正在安全停止以便强制覆盖 ──"
    pkill -TERM -x zpack-kylin 2>/dev/null || true
    for _ in 1 2 3 4 5 6; do
      pgrep -x zpack-kylin >/dev/null 2>&1 || break
      sleep 0.3
    done
    if pgrep -x zpack-kylin >/dev/null 2>&1; then
      pkill -KILL -x zpack-kylin 2>/dev/null || true
      sleep 0.2
    fi
  fi
}

echo "── 1/4 停止旧版后台进程并清理旧程序文件 ──"
stop_running_bridge
mkdir -p "$INSTALL_DIR" "$APPS_DIR" "$LOCAL_BIN"

if [ "$SRC_DIR" != "$INSTALL_DIR" ]; then
  # 若历史安装来自只读光盘或曾丢失写权限，先整体恢复当前用户读写执行权限再强删旧文件
  chmod -R u+rwX "$INSTALL_DIR" 2>/dev/null || true
  rm -rf \
    "$INSTALL_DIR/dist" \
    "$INSTALL_DIR/zpack" \
    "$INSTALL_DIR/zpack-kylin" \
    "$INSTALL_DIR/kylin_dialog.py" \
    "$INSTALL_DIR/start-zpack.sh" \
    "$INSTALL_DIR/install.sh" \
    "$INSTALL_DIR/uninstall.sh" \
    "$INSTALL_DIR/zpack.png" \
    "$INSTALL_DIR/使用说明-麒麟版.md"

  echo "── 2/4 强制覆盖复制到 $INSTALL_DIR（保留已有 Debug/ 日志）──"
  for item in zpack zpack-kylin kylin_dialog.py start-zpack.sh install.sh uninstall.sh zpack.png 使用说明-麒麟版.md; do
    if [ -e "$SRC_DIR/$item" ]; then
      cp -f "$SRC_DIR/$item" "$INSTALL_DIR/$item"
    fi
  done
  if [ -d "$SRC_DIR/dist" ]; then
    cp -rf "$SRC_DIR/dist" "$INSTALL_DIR/dist"
  fi
  chmod -R u+rwX "$INSTALL_DIR"
else
  echo "── 2/4 当前目录已是目标安装目录 $INSTALL_DIR，跳过复制 ──"
  chmod -R u+rwX "$INSTALL_DIR" 2>/dev/null || true
fi

chmod +x "$INSTALL_DIR/zpack" "$INSTALL_DIR/zpack-kylin" "$INSTALL_DIR/kylin_dialog.py" "$INSTALL_DIR/start-zpack.sh" "$INSTALL_DIR/install.sh"
[ -f "$INSTALL_DIR/uninstall.sh" ] && chmod +x "$INSTALL_DIR/uninstall.sh"
mkdir -p "$INSTALL_DIR/Debug"
rm -f "$LOCAL_BIN/zpack"
ln -s "$INSTALL_DIR/zpack" "$LOCAL_BIN/zpack"

# 覆盖校验：确认安装目录里的核心二进制与安装包字节完全一致
if [ "$SRC_DIR" != "$INSTALL_DIR" ]; then
  if ! cmp -s "$SRC_DIR/zpack" "$INSTALL_DIR/zpack" || ! cmp -s "$SRC_DIR/zpack-kylin" "$INSTALL_DIR/zpack-kylin"; then
    echo "✗ 覆盖校验失败：$INSTALL_DIR 中的程序与安装包不一致，请检查磁盘空间或文件占用" >&2
    exit 1
  fi
fi

echo "── 3/4 强制刷新开始菜单与桌面快捷方式 ──"
DESKTOP_FILE="$APPS_DIR/zpack-kylin.desktop"
rm -f "$DESKTOP_FILE"
cat > "$DESKTOP_FILE" <<EOF
[Desktop Entry]
Type=Application
Version=1.0
Name=zpack (Kylin版)
GenericName=单文件离线文档媒体工具箱
Comment=压缩解压、PDF、OFD发票、离线OCR、音视频与字体全能工具箱
Exec=$INSTALL_DIR/start-zpack.sh %F
Icon=$INSTALL_DIR/zpack.png
Terminal=false
Categories=Utility;Archiving;AudioVideo;Office;
StartupNotify=true
EOF
chmod +x "$DESKTOP_FILE"

if [ -d "$DESKTOP_DIR" ]; then
  rm -f "$DESKTOP_DIR/zpack-kylin.desktop"
  cp -f "$DESKTOP_FILE" "$DESKTOP_DIR/zpack-kylin.desktop"
  chmod +x "$DESKTOP_DIR/zpack-kylin.desktop"
  # 麒麟 UKUI 信任桌面快捷方式（免首次弹“不信任的启动器”）
  if command -v gio >/dev/null 2>&1; then
    gio set "$DESKTOP_DIR/zpack-kylin.desktop" metadata::trusted true >/dev/null 2>&1 || true
  fi
fi
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
fi

echo "── 4/4 冒烟自检 ──"
"$INSTALL_DIR/zpack" --version
"$INSTALL_DIR/zpack-kylin" --help >/dev/null
echo ""
echo "✓ 安装 / 覆盖升级完成！（安装目录：$INSTALL_DIR）"
echo "  · 请以后统一从桌面「zpack (Kylin版)」图标或开始菜单打开（勿再运行旧解压目录中的旧脚本）。"
echo "  · 如需卸载，请执行：bash $INSTALL_DIR/uninstall.sh（勿使用麒麟桌面图标右键“卸载”）。"
echo "  · 如遇任何异常，请打开 $INSTALL_DIR/Debug/ 查看自动生成的 .md 排障报告。"
