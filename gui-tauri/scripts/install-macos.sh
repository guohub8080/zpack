#!/usr/bin/env bash
# 构建并安装 zpack macOS 桌面应用包（Tauri 2 桌面壳 + 内嵌全静态单文件 zpack CLI 引擎）。
#
# 用法：
#   bash gui-tauri/scripts/install-macos.sh              # 构建并安装到 /Applications/zpack.app
#   bash gui-tauri/scripts/install-macos.sh --no-install # 仅在 dev_temp/macos-tauri-app/zpack.app 组装与校验
# 环境变量：
#   ENGINE=<路径>          覆盖内嵌的 CLI 引擎路径（缺省 bin/zpack；不存在时自动跑 build_cli/mac/build.sh）
#   REBUILD_ENGINE=1       强制先重跑 build_cli/mac/build.sh 再组装
#   INSTALL_DIR=<目录>     安装目标目录（缺省 /Applications）
#   SIGN_IDENTITY=<身份>   codesign 签名身份（缺省 "-"，即 adhoc 签名）
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
GUI_DIR="$ROOT/gui-tauri"
TAURI_CONF="$GUI_DIR/src-tauri/tauri.conf.json"
STAGE_ROOT="$ROOT/dev_temp/macos-tauri-app"
STAGE_APP="$STAGE_ROOT/zpack.app"
INSTALL_DIR="${INSTALL_DIR:-/Applications}"
DEST_APP="$INSTALL_DIR/zpack.app"
ENGINE="${ENGINE:-$ROOT/bin/zpack}"
SIGN_IDENTITY="${SIGN_IDENTITY:--}"
DO_INSTALL=1

for arg in "$@"; do
  case "$arg" in
    --no-install) DO_INSTALL=0 ;;
    -h|--help)
      sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "✗ 未知参数: ${arg}（支持 --no-install）" >&2
      exit 2
      ;;
  esac
done

cd "$ROOT"

if [ "${REBUILD_ENGINE:-0}" = "1" ] || [ ! -x "$ENGINE" ]; then
  echo "── 构建全静态 CLI 引擎（bin/zpack）──"
  bash "$ROOT/build_cli/mac/build.sh"
fi
[ -x "$ENGINE" ] || { echo "✗ 找不到可执行引擎: $ENGINE" >&2; exit 1; }

echo "── 构建 Tauri 2 前端正式包（pnpm build）──"
(cd "$GUI_DIR" && pnpm build)

echo "── 构建 Tauri 2 桌面壳（release + custom-protocol）──"
cargo build --release -p zpack-tauri --features custom-protocol
GUI_BIN="$ROOT/target/release/zpack-tauri"
[ -x "$GUI_BIN" ] || { echo "✗ 找不到桌面壳产物: $GUI_BIN" >&2; exit 1; }

check_zero_brew() {
  local target_bin="$1"
  local label="$2"
  local brew_deps
  brew_deps=$(otool -L "$target_bin" | grep -c "/opt/homebrew" || true)
  if [ "$brew_deps" != "0" ]; then
    echo "✗ ${label} 仍链接 brew 动态库：" >&2
    otool -L "$target_bin" | grep "/opt/homebrew" >&2
    exit 1
  fi
  echo "✓ ${label} 零 brew 动态依赖"
}

echo "── 校验零非系统动态依赖 ──"
check_zero_brew "$GUI_BIN" "Tauri 桌面壳"
check_zero_brew "$ENGINE" "内置 zpack 引擎"

read_tauri_field() {
  python3 - "$TAURI_CONF" "$1" <<'PYEOF'
import json, sys
with open(sys.argv[1], encoding="utf-8") as handle:
    conf = json.load(handle)
print(conf[sys.argv[2]])
PYEOF
}

APP_NAME="$(read_tauri_field productName)"
BUNDLE_ID="$(read_tauri_field identifier)"
APP_VERSION="$(read_tauri_field version)"

echo "── 组装 ${APP_NAME}.app（${BUNDLE_ID} ${APP_VERSION}）──"
rm -rf "$STAGE_APP"
mkdir -p "$STAGE_APP/Contents/MacOS" "$STAGE_APP/Contents/Resources"

cp "$GUI_BIN" "$STAGE_APP/Contents/MacOS/zpack"
chmod +x "$STAGE_APP/Contents/MacOS/zpack"

cp "$ENGINE" "$STAGE_APP/Contents/Resources/zpack"
chmod +x "$STAGE_APP/Contents/Resources/zpack"

cp "$GUI_DIR/src-tauri/icons/icon.icns" "$STAGE_APP/Contents/Resources/AppIcon.icns"

cat > "$STAGE_APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>zh_CN</string>
	<key>CFBundleDisplayName</key>
	<string>${APP_NAME}</string>
	<key>CFBundleExecutable</key>
	<string>zpack</string>
	<key>CFBundleIconFile</key>
	<string>AppIcon.icns</string>
	<key>CFBundleIdentifier</key>
	<string>${BUNDLE_ID}</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>${APP_NAME}</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>${APP_VERSION}</string>
	<key>CFBundleVersion</key>
	<string>${APP_VERSION}</string>
	<key>LSMinimumSystemVersion</key>
	<string>13.0</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSPrincipalClass</key>
	<string>NSApplication</string>
	<key>NSSupportsAutomaticGraphicsSwitching</key>
	<true/>
</dict>
</plist>
PLIST

# 清除扩展属性与资源叉，确保 codesign 严格验签通过
xattr -cr "$STAGE_APP"
codesign --force --deep --sign "$SIGN_IDENTITY" "$STAGE_APP"
codesign --verify --deep --strict "$STAGE_APP"
echo "✓ 已签名并校验: $STAGE_APP"

if [ "$DO_INSTALL" = "1" ]; then
  osascript -e "tell application id \"${BUNDLE_ID}\" to quit" >/dev/null 2>&1 || true
  sleep 0.5
  rm -rf "$DEST_APP"
  ditto "$STAGE_APP" "$DEST_APP"
  xattr -cr "$DEST_APP"
  codesign --force --deep --sign "$SIGN_IDENTITY" "$DEST_APP"
  codesign --verify --deep --strict "$DEST_APP"
  echo "✓ 已安装到: $DEST_APP"
fi

echo "── 产物摘要 ──"
du -sh "$STAGE_APP" "$STAGE_APP/Contents/MacOS/zpack" "$STAGE_APP/Contents/Resources/zpack" | awk '{print " ", $2 ": " $1}'
echo "  引擎版本: $("$STAGE_APP/Contents/Resources/zpack" --version)"
echo "  内置 FFmpeg: $("$STAGE_APP/Contents/Resources/zpack" ffmpeg -version 2>/dev/null | head -n 1)"
echo "  内置 OCR: $("$STAGE_APP/Contents/Resources/zpack" image ocr --help >/dev/null 2>&1 && echo '已启用')"
