#!/usr/bin/env bash
# 银河麒麟 V10 SP1（Kylin 版）一键离线安装脚本：
# 1. 将发行目录整体复制到 ~/zpack-kylin（避免光盘只读挂载无法落盘 Debug/ 日志）；
# 2. 在桌面与开始菜单（UKUI 应用菜单）自动生成「zpack (Kylin版)」图标，以后直接双击桌面图标即可使用；
# 3. 同时创建 CLI 软链 ~/.local/bin/zpack，终端可直接运行 `zpack`。
set -euo pipefail

SRC_DIR="$(cd "$(dirname "$0")" && pwd)"
INSTALL_DIR="${ZPACK_KYLIN_HOME:-$HOME/zpack-kylin}"
APPS_DIR="$HOME/.local/share/applications"
LOCAL_BIN="$HOME/.local/bin"
DESKTOP_DIR="$(xdg-user-dir DESKTOP 2>/dev/null || echo "$HOME/Desktop")"
[ -d "$DESKTOP_DIR" ] || DESKTOP_DIR="$HOME/桌面"

echo "── 1/3 复制 zpack (Kylin 版) 到 $INSTALL_DIR ──"
mkdir -p "$INSTALL_DIR" "$APPS_DIR" "$LOCAL_BIN"
if [ "$SRC_DIR" != "$INSTALL_DIR" ]; then
  rm -rf "$INSTALL_DIR/dist"
  cp -a "$SRC_DIR/." "$INSTALL_DIR/"
  # 若直接从只读光盘挂载路径安装，恢复本机目录与文件的用户写权限，确保 Debug/ 日志与后续覆盖升级顺畅
  chmod -R u+w "$INSTALL_DIR"
fi
chmod +x "$INSTALL_DIR/zpack" "$INSTALL_DIR/zpack-kylin" "$INSTALL_DIR/kylin_dialog.py" "$INSTALL_DIR/start-zpack.sh" "$INSTALL_DIR/install.sh"
mkdir -p "$INSTALL_DIR/Debug"
ln -sf "$INSTALL_DIR/zpack" "$LOCAL_BIN/zpack"

echo "── 2/3 生成开始菜单与桌面快捷方式 ──"
DESKTOP_FILE="$APPS_DIR/zpack-kylin.desktop"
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
  cp "$DESKTOP_FILE" "$DESKTOP_DIR/zpack-kylin.desktop"
  chmod +x "$DESKTOP_DIR/zpack-kylin.desktop"
  # 麒麟 UKUI 信任桌面快捷方式（免首次弹“不信任的启动器”）
  if command -v gio >/dev/null 2>&1; then
    gio set "$DESKTOP_DIR/zpack-kylin.desktop" metadata::trusted true >/dev/null 2>&1 || true
  fi
fi

echo "── 3/3 冒烟自检 ──"
"$INSTALL_DIR/zpack" --version
echo ""
echo "✓ 安装完成！"
echo "  以后每次直接双击桌面「zpack (Kylin版)」图标（或从左下角开始菜单打开）即可使用。"
echo "  如遇任何异常，请打开 $INSTALL_DIR/Debug/ 目录查看自动生成的 .md 排障报告。"
