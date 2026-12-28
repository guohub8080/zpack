#!/usr/bin/env bash
# 银河麒麟 V10 SP1（Kylin 版）一键离线安装 / 强制覆盖升级 + 光驱权限一劳永逸配置脚本：
#   推荐用法：sudo bash install.sh   （或直接 bash install.sh，脚本会自动按需请求一次 sudo）
#
# 功能：
# 1. 自动识别真实桌面用户（即使通过 `sudo bash install.sh` 运行，也准确安装到原用户的 ~/zpack-kylin 与桌面，绝不误装进 /root）；
# 2. 自动停止后台旧版 zpack-kylin 进程，解锁只读权限并强删旧二进制后强制覆盖（保留 Debug/ 历史日志）；
# 3. 一次性配置光驱刻录权限（cdrom 组 + /etc/udev/rules.d/99-zpack-optical.rules 即时放行 sr*/光驱 sg* + /etc/sudoers.d/zpack-optical 免密调用 xorriso），
#    无需关闭麒麟 kysec 外设管控、无需重启注销，以后普通用户双击桌面图标即可直接识别光驱并刻录；
# 4. 刷新桌面与开始菜单快捷方式及 ~/.local/bin/zpack，并做二进制字节一致性校验。
set -euo pipefail

NO_SUDO=0
for arg in "$@"; do
  case "$arg" in
    --no-sudo) NO_SUDO=1 ;;
    -h|--help)
      echo "用法: sudo bash install.sh   或   bash install.sh [--no-sudo]"
      exit 0
      ;;
    *)
      echo "未知参数: $arg（支持 --no-sudo）" >&2
      exit 2
      ;;
  esac
done

SRC_DIR="$(cd "$(dirname "$0")" && pwd)"

# 识别真实桌面用户与主目录（兼容 `sudo bash install.sh` 与普通用户 `bash install.sh`）
if [ "$(id -u)" -eq 0 ] && [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != "root" ]; then
  TARGET_USER="$SUDO_USER"
  TARGET_GROUP="$(id -gn "$SUDO_USER")"
  TARGET_HOME="$(getent passwd "$SUDO_USER" 2>/dev/null | cut -d: -f6 || true)"
  [ -n "$TARGET_HOME" ] || TARGET_HOME="/home/$SUDO_USER"
else
  TARGET_USER="$(id -un)"
  TARGET_GROUP="$(id -gn)"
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

setup_optical_permissions_as_root() {
  local user_name="$1"
  local udev_rule="/etc/udev/rules.d/99-zpack-optical.rules"
  local sudoers_file="/etc/sudoers.d/zpack-optical"
  local sudoers_tmp="/etc/sudoers.d/.zpack-optical.tmp.$$"

  # 1. 将桌面用户加入 cdrom / plugdev 系统组（永久生效）
  if getent group cdrom >/dev/null 2>&1; then
    usermod -aG cdrom "$user_name" 2>/dev/null || true
  fi
  if getent group plugdev >/dev/null 2>&1; then
    usermod -aG plugdev "$user_name" 2>/dev/null || true
  fi

  # 2. 写入仅针对光驱（sr* 与 SCSI type==5 光盘设备）的 udev 读写放行规则，不触碰 U 盘或硬盘管控
  if [ -d /etc/udev/rules.d ]; then
    cat > "$udev_rule" <<'EOF'
# zpack (Kylin版) 光驱读写规则：仅放行光驱块设备 sr* 与 SCSI type==5 光盘通用设备，不影响 U 盘/硬盘管控
SUBSYSTEM=="block", KERNEL=="sr[0-9]*", GROUP="cdrom", MODE="0666", TAG+="uaccess"
SUBSYSTEM=="scsi_generic", ATTRS{type}=="5", GROUP="cdrom", MODE="0666", TAG+="uaccess"
EOF
    chmod 0644 "$udev_rule"
    if command -v udevadm >/dev/null 2>&1; then
      udevadm control --reload-rules >/dev/null 2>&1 || true
      udevadm trigger --subsystem-match=block --subsystem-match=scsi_generic >/dev/null 2>&1 || true
    fi
  fi

  # 3. 对当前已插入的光驱节点立即赋权（无需注销或重启，当前桌面会话立刻生效）
  for sr_dev in /dev/sr[0-9]*; do
    [ -e "$sr_dev" ] || continue
    chmod 0666 "$sr_dev" 2>/dev/null || true
    if command -v setfacl >/dev/null 2>&1; then
      setfacl -m "u:${user_name}:rw" "$sr_dev" 2>/dev/null || true
    fi
  done
  for sg_sys in /sys/class/scsi_generic/sg[0-9]*; do
    [ -e "$sg_sys/device/type" ] || continue
    if [ "$(cat "$sg_sys/device/type" 2>/dev/null || echo "")" = "5" ]; then
      sg_dev="/dev/$(basename "$sg_sys")"
      if [ -e "$sg_dev" ]; then
        chmod 0666 "$sg_dev" 2>/dev/null || true
        if command -v setfacl >/dev/null 2>&1; then
          setfacl -m "u:${user_name}:rw" "$sg_dev" 2>/dev/null || true
        fi
      fi
    fi
  done

  # 4. 若系统已安装 xorriso，为其配置单一路径免密 sudoers 兜底（应对 kysec / CAP_SYS_RAWIO 严格内核策略）
  local xorriso_bin=""
  for candidate in /usr/bin/xorriso /bin/xorriso; do
    if [ -x "$candidate" ]; then
      xorriso_bin="$candidate"
      break
    fi
  done
  if [ -n "$xorriso_bin" ] && [ -d /etc/sudoers.d ] && command -v visudo >/dev/null 2>&1; then
    cat > "$sudoers_tmp" <<EOF
# zpack (Kylin版) 免密调用系统光盘刻录引擎 xorriso（仅限该固定路径）
${user_name} ALL=(root) NOPASSWD: ${xorriso_bin}
EOF
    chmod 0440 "$sudoers_tmp"
    if visudo -cf "$sudoers_tmp" >/dev/null 2>&1; then
      mv -f "$sudoers_tmp" "$sudoers_file"
      chmod 0440 "$sudoers_file"
    else
      rm -f "$sudoers_tmp"
    fi
  fi
}

echo "── 1/5 停止旧版后台进程并清理旧程序文件 ──"
stop_running_bridge
mkdir -p "$INSTALL_DIR" "$APPS_DIR" "$LOCAL_BIN"

if [ "$SRC_DIR" != "$INSTALL_DIR" ]; then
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

  echo "── 2/5 强制覆盖复制到 $INSTALL_DIR（保留已有 Debug/ 日志）──"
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
  echo "── 2/5 当前目录已是目标安装目录 $INSTALL_DIR，跳过复制 ──"
  chmod -R u+rwX "$INSTALL_DIR" 2>/dev/null || true
fi

chmod +x "$INSTALL_DIR/zpack" "$INSTALL_DIR/zpack-kylin" "$INSTALL_DIR/kylin_dialog.py" "$INSTALL_DIR/start-zpack.sh" "$INSTALL_DIR/install.sh"
[ -f "$INSTALL_DIR/uninstall.sh" ] && chmod +x "$INSTALL_DIR/uninstall.sh"
mkdir -p "$INSTALL_DIR/Debug"
rm -f "$LOCAL_BIN/zpack"
ln -s "$INSTALL_DIR/zpack" "$LOCAL_BIN/zpack"

if [ "$SRC_DIR" != "$INSTALL_DIR" ]; then
  if ! cmp -s "$SRC_DIR/zpack" "$INSTALL_DIR/zpack" || ! cmp -s "$SRC_DIR/zpack-kylin" "$INSTALL_DIR/zpack-kylin"; then
    echo "✗ 覆盖校验失败：$INSTALL_DIR 中的程序与安装包不一致，请检查磁盘空间或文件占用" >&2
    exit 1
  fi
fi

echo "── 3/5 强制刷新开始菜单与桌面快捷方式 ──"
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
fi

# 若使用 `sudo bash install.sh` 执行，将用户主目录下的安装文件与桌面图标归还给真实桌面用户
if [ "$(id -u)" -eq 0 ] && [ "$TARGET_USER" != "root" ]; then
  chown -R "$TARGET_USER:$TARGET_GROUP" "$INSTALL_DIR" "$DESKTOP_FILE"
  chown -h "$TARGET_USER:$TARGET_GROUP" "$LOCAL_BIN/zpack" 2>/dev/null || true
  if [ -f "$DESKTOP_DIR/zpack-kylin.desktop" ]; then
    chown "$TARGET_USER:$TARGET_GROUP" "$DESKTOP_DIR/zpack-kylin.desktop"
  fi
  if command -v gio >/dev/null 2>&1 && [ -f "$DESKTOP_DIR/zpack-kylin.desktop" ]; then
    su - "$TARGET_USER" -c "gio set '$DESKTOP_DIR/zpack-kylin.desktop' metadata::trusted true" >/dev/null 2>&1 || true
  fi
else
  if command -v gio >/dev/null 2>&1 && [ -f "$DESKTOP_DIR/zpack-kylin.desktop" ]; then
    gio set "$DESKTOP_DIR/zpack-kylin.desktop" metadata::trusted true >/dev/null 2>&1 || true
  fi
fi

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
fi

echo "── 4/5 一次性配置光驱刻录读写权限（免注销即刻生效）──"
if [ "$NO_SUDO" = "1" ]; then
  echo "  已按 --no-sudo 跳过系统级光驱权限配置"
elif [ "$(id -u)" -eq 0 ]; then
  setup_optical_permissions_as_root "$TARGET_USER"
  echo "  ✓ 已为用户 $TARGET_USER 配置光驱读写权限（cdrom 组 + udev 规则 + xorriso 免密通道）"
elif command -v sudo >/dev/null 2>&1 && { [ -t 0 ] || sudo -n true >/dev/null 2>&1; }; then
  echo "  （如提示输入密码，请输入当前麒麟系统登录密码以永久放行光驱刻录权限）"
  if sudo bash -c "$(declare -f setup_optical_permissions_as_root); setup_optical_permissions_as_root '$TARGET_USER'"; then
    echo "  ✓ 已为用户 $TARGET_USER 配置光驱读写权限（cdrom 组 + udev 规则 + xorriso 免密通道）"
  else
    echo "  ! 未完成 sudo 光驱提权（其余所有压缩/PDF/OCR/音视频功能仍可正常使用；后续可随时重跑 sudo bash install.sh 补配）"
  fi
else
  echo "  ! 当前为非交互终端且无免密 sudo，跳过光驱权限配置（可在终端执行 sudo bash $INSTALL_DIR/install.sh 一键补配）"
fi

echo "── 5/5 冒烟自检 ──"
"$INSTALL_DIR/zpack" --version
"$INSTALL_DIR/zpack-kylin" --help >/dev/null
for skill_root in "$TARGET_HOME/.agents/skills" "$TARGET_HOME/.claude/skills"; do
  if [ -d "$skill_root" ]; then
    if "$INSTALL_DIR/zpack" skill --install "$skill_root" >/dev/null 2>&1; then
      if [ "$(id -u)" -eq 0 ] && [ "$TARGET_USER" != "root" ]; then
        chown -R "$TARGET_USER:$TARGET_GROUP" "$skill_root/zpack" 2>/dev/null || true
      fi
      echo "  ✓ 已同步 AI Agent 技能文档: $skill_root/zpack/SKILL.md"
    fi
  fi
done
echo ""
echo "✓ 安装 / 覆盖升级完成！（目标用户：$TARGET_USER，安装目录：$INSTALL_DIR）"
echo "  · 请以后统一从桌面「zpack (Kylin版)」图标或开始菜单打开。"
echo "  · 如需卸载，请执行：sudo bash $INSTALL_DIR/uninstall.sh（勿使用麒麟桌面图标右键“卸载”）。"
echo "  · 如遇任何异常，请打开 $INSTALL_DIR/Debug/ 查看自动生成的 .md 排障报告。"
