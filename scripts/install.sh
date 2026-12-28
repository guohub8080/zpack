#!/bin/sh
# zpack 一行在线安装 / 离线拉包脚本（POSIX sh，兼容 macOS / Linux / 银河麒麟 V10 SP1）
#
# 默认安装（纯 CLI）：
#   curl -fsSL https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.sh | sh
#
# 自定义目录 / 指定 Kylin 完整版 / 指定版本 / 仅拉包不安装：
#   ZPACK_INSTALL_DIR=/opt/zpack curl -fsSL https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.sh | sh -s -- --dir ~/my-tools/zpack --edition kylin
#   curl -fsSL https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.sh | sh -s -- --download-only --dir ~/Desktop --edition kylin
set -eu

REPO="${ZPACK_REPO:-guohub8080/zpack}"
VERSION="${ZPACK_VERSION:-latest}"
EDITION="${ZPACK_EDITION:-cli}"
INSTALL_DIR="${ZPACK_INSTALL_DIR:-}"
DOWNLOAD_ONLY="${ZPACK_DOWNLOAD_ONLY:-0}"
NO_MODIFY_PATH="${ZPACK_NO_MODIFY_PATH:-0}"
NO_DESKTOP="${ZPACK_NO_DESKTOP:-0}"
GITHUB_MIRROR="${ZPACK_GITHUB_MIRROR:-}"
BASE_URL="${ZPACK_BASE_URL:-}"

usage() {
  cat <<'EOF'
zpack 一行安装与离线拉包工具（macOS / Linux / 银河麒麟 V10 SP1）

用法:
  install.sh [选项]

选项:
  -d, --dir <目录>         自定义安装目录或拉包保存目录（环境变量: ZPACK_INSTALL_DIR）
                           默认: cli 版 ~/.local/bin；kylin 版 ~/zpack-kylin；--download-only 当前目录
  -e, --edition <形态>     安装包形态: cli（默认单文件）或 kylin（Linux x86_64 含桌面桥接与图标）
                           （环境变量: ZPACK_EDITION）
  -v, --version <版本>     Release 标签，如 v0.1.0 或 latest（默认: latest；环境变量: ZPACK_VERSION）
      --download-only      仅下载压缩包并校验 SHA256 到 --dir，不解压、不改 PATH（适合带进内网刻盘）
      --no-desktop         kylin 版安装时不创建桌面与开始菜单图标
      --no-modify-path     不输出/不调整 PATH 提示
      --repo <owner/repo>  指定 GitHub 仓库（默认: guohub8080/zpack）
      --mirror <前缀>      GitHub 下载加速前缀（环境变量: ZPACK_GITHUB_MIRROR）
      --base-url <URL>     直接指定下载根 URL（适合内网镜像或本地测试；环境变量: ZPACK_BASE_URL）
  -h, --help               显示此帮助信息

示例:
  curl -fsSL https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.sh | sh
  curl -fsSL https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.sh | sh -s -- --dir /opt/zpack
  curl -fsSL https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.sh | sh -s -- --edition kylin --dir ~/apps/zpack
  curl -fsSL https://raw.githubusercontent.com/guohub8080/zpack/main/scripts/install.sh | sh -s -- --download-only --edition kylin --dir ~/Desktop
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    -d|--dir)
      [ $# -ge 2 ] || { echo "✗ $1 缺少目录参数" >&2; exit 2; }
      INSTALL_DIR="$2"
      shift 2
      ;;
    --dir=*)
      INSTALL_DIR="${1#*=}"
      shift
      ;;
    -e|--edition)
      [ $# -ge 2 ] || { echo "✗ $1 缺少形态参数（cli / kylin）" >&2; exit 2; }
      EDITION="$2"
      shift 2
      ;;
    --edition=*)
      EDITION="${1#*=}"
      shift
      ;;
    -v|--version)
      [ $# -ge 2 ] || { echo "✗ $1 缺少版本号参数" >&2; exit 2; }
      VERSION="$2"
      shift 2
      ;;
    --version=*)
      VERSION="${1#*=}"
      shift
      ;;
    --download-only)
      DOWNLOAD_ONLY=1
      shift
      ;;
    --no-desktop)
      NO_DESKTOP=1
      shift
      ;;
    --no-modify-path)
      NO_MODIFY_PATH=1
      shift
      ;;
    --repo)
      [ $# -ge 2 ] || { echo "✗ --repo 缺少参数" >&2; exit 2; }
      REPO="$2"
      shift 2
      ;;
    --mirror)
      [ $# -ge 2 ] || { echo "✗ --mirror 缺少参数" >&2; exit 2; }
      GITHUB_MIRROR="$2"
      shift 2
      ;;
    --base-url)
      [ $# -ge 2 ] || { echo "✗ --base-url 缺少参数" >&2; exit 2; }
      BASE_URL="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "✗ 未知参数: $1（使用 --help 查看用法）" >&2
      exit 2
      ;;
  esac
done

case "$EDITION" in
  cli|kylin) ;;
  *)
    echo "✗ 不支持的形态: $EDITION（仅支持 cli 或 kylin）" >&2
    exit 2
    ;;
esac

detect_asset() {
  if [ "$EDITION" = "kylin" ]; then
    echo "zpack-kylin-linux-x86_64.tar.gz"
    return 0
  fi
  os_name="$(uname -s)"
  arch_name="$(uname -m)"
  case "$os_name" in
    Darwin)
      case "$arch_name" in
        arm64|aarch64) echo "zpack-macos-arm64.tar.gz" ;;
        *)
          echo "✗ 暂不支持当前 macOS 架构: $arch_name（仅提供 arm64）" >&2
          exit 1
          ;;
      esac
      ;;
    Linux)
      case "$arch_name" in
        x86_64|amd64) echo "zpack-linux-x86_64.tar.gz" ;;
        *)
          echo "✗ 暂不支持当前 Linux 架构: $arch_name（仅提供 x86_64）" >&2
          exit 1
          ;;
      esac
      ;;
    *)
      echo "✗ 不支持的操作系统: $os_name（Windows 请使用 scripts/install.ps1）" >&2
      exit 1
      ;;
  esac
}

download_file() {
  url="$1"
  dest="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --retry 3 "$url" -o "$dest"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "$dest" "$url"
  else
    echo "✗ 需要 curl 或 wget 才能下载安装包" >&2
    exit 1
  fi
}

compute_sha256() {
  file_path="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$file_path" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$file_path" | awk '{print $1}'
  elif command -v openssl >/dev/null 2>&1; then
    openssl dgst -sha256 "$file_path" | awk '{print $NF}'
  else
    echo ""
  fi
}

sync_agent_skills() {
  zpack_bin="$1"
  [ -x "$zpack_bin" ] || return 0
  if [ -d "${HOME}/.agents/skills" ] || [ -d "${HOME}/.claude/skills" ]; then
    if "$zpack_bin" skill --install >/dev/null 2>&1; then
      echo "✓ 已自动同步本机 AI Agent 技能文档 (zpack/SKILL.md)"
    fi
  fi
}

ASSET="$(detect_asset)"

if [ -z "$INSTALL_DIR" ]; then
  if [ "$DOWNLOAD_ONLY" = "1" ]; then
    INSTALL_DIR="."
  elif [ "$EDITION" = "kylin" ]; then
    INSTALL_DIR="$HOME/zpack-kylin"
  else
    INSTALL_DIR="$HOME/.local/bin"
  fi
fi

# 展开前导 ~/
case "$INSTALL_DIR" in
  "~") INSTALL_DIR="$HOME" ;;
  "~/"*) INSTALL_DIR="$HOME/${INSTALL_DIR#~/}" ;;
esac

if [ -n "$BASE_URL" ]; then
  DOWNLOAD_BASE="${BASE_URL%/}"
else
  if [ "$VERSION" = "latest" ]; then
    RAW_BASE="https://github.com/${REPO}/releases/latest/download"
  else
    RAW_BASE="https://github.com/${REPO}/releases/download/${VERSION}"
  fi
  if [ -n "$GITHUB_MIRROR" ]; then
    DOWNLOAD_BASE="${GITHUB_MIRROR%/}/${RAW_BASE}"
  else
    DOWNLOAD_BASE="$RAW_BASE"
  fi
fi

ASSET_URL="${DOWNLOAD_BASE}/${ASSET}"
SUMS_URL="${DOWNLOAD_BASE}/SHA256SUMS.txt"
SINGLE_SHA_URL="${DOWNLOAD_BASE}/${ASSET}.sha256"

WORK_DIR="$(mktemp -d 2>/dev/null || mktemp -d -t zpack-install)"
cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT INT TERM

echo "==> 准备拉取 ${ASSET}（版本: ${VERSION}）"
echo "    来源: ${ASSET_URL}"
download_file "$ASSET_URL" "${WORK_DIR}/${ASSET}"

# 优先使用统一 SHA256SUMS.txt，回退至单文件 <asset>.sha256
EXPECTED_SHA=""
if download_file "$SUMS_URL" "${WORK_DIR}/SHA256SUMS.txt" 2>/dev/null; then
  EXPECTED_SHA="$(awk -v target="$ASSET" '$2 == target || $2 == "*" target { print $1; exit }' "${WORK_DIR}/SHA256SUMS.txt")"
elif download_file "$SINGLE_SHA_URL" "${WORK_DIR}/${ASSET}.sha256" 2>/dev/null; then
  EXPECTED_SHA="$(awk '{ print $1; exit }' "${WORK_DIR}/${ASSET}.sha256")"
fi

if [ -n "$EXPECTED_SHA" ]; then
  ACTUAL_SHA="$(compute_sha256 "${WORK_DIR}/${ASSET}")"
  if [ -n "$ACTUAL_SHA" ]; then
    if [ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]; then
      echo "✗ SHA256 校验失败！" >&2
      echo "  预期: ${EXPECTED_SHA}" >&2
      echo "  实际: ${ACTUAL_SHA}" >&2
      exit 1
    fi
    echo "✓ SHA256 校验通过: ${ACTUAL_SHA}"
  fi
else
  echo "! 未找到远端校验文件，跳过 SHA256 自动核对"
fi

mkdir -p "$INSTALL_DIR"
ABS_INSTALL_DIR="$(cd "$INSTALL_DIR" && pwd)"

if [ "$DOWNLOAD_ONLY" = "1" ]; then
  cp "${WORK_DIR}/${ASSET}" "${ABS_INSTALL_DIR}/${ASSET}"
  if [ -n "$EXPECTED_SHA" ]; then
    printf '%s  %s\n' "$EXPECTED_SHA" "$ASSET" > "${ABS_INSTALL_DIR}/${ASSET}.sha256"
  fi
  echo "✓ 离线包已拉取至: ${ABS_INSTALL_DIR}/${ASSET}"
  exit 0
fi

tar -xzf "${WORK_DIR}/${ASSET}" -C "$WORK_DIR"

if [ "$EDITION" = "kylin" ]; then
  EXTRACTED_DIR="${WORK_DIR}/zpack-kylin"
  if [ ! -d "$EXTRACTED_DIR" ]; then
    echo "✗ 归档内未找到 zpack-kylin 目录" >&2
    exit 1
  fi
  if [ "$NO_DESKTOP" = "1" ]; then
    rm -rf "${ABS_INSTALL_DIR}/dist"
    cp -a "${EXTRACTED_DIR}/." "${ABS_INSTALL_DIR}/"
    chmod -R u+w "$ABS_INSTALL_DIR"
    chmod +x "${ABS_INSTALL_DIR}/zpack" "${ABS_INSTALL_DIR}/zpack-kylin" "${ABS_INSTALL_DIR}/kylin_dialog.py" "${ABS_INSTALL_DIR}/start-zpack.sh" "${ABS_INSTALL_DIR}/install.sh"
    mkdir -p "${ABS_INSTALL_DIR}/Debug"
    sync_agent_skills "${ABS_INSTALL_DIR}/zpack"
    echo "✓ zpack (Kylin 版) 已安装到: ${ABS_INSTALL_DIR}"
    echo "  启动桌面界面: bash ${ABS_INSTALL_DIR}/start-zpack.sh"
  else
    ZPACK_KYLIN_HOME="$ABS_INSTALL_DIR" bash "${EXTRACTED_DIR}/install.sh"
  fi
  exit 0
fi

# 纯 CLI 模式
BIN_SRC=""
if [ -f "${WORK_DIR}/zpack" ]; then
  BIN_SRC="${WORK_DIR}/zpack"
elif [ -f "${WORK_DIR}/bin/zpack" ]; then
  BIN_SRC="${WORK_DIR}/bin/zpack"
else
  echo "✗ 归档内未找到 zpack 可执行文件" >&2
  exit 1
fi

cp "$BIN_SRC" "${ABS_INSTALL_DIR}/zpack"
chmod +x "${ABS_INSTALL_DIR}/zpack"
echo "✓ zpack CLI 已安装至: ${ABS_INSTALL_DIR}/zpack"
"${ABS_INSTALL_DIR}/zpack" --version || true
sync_agent_skills "${ABS_INSTALL_DIR}/zpack"

if [ "$NO_MODIFY_PATH" != "1" ]; then
  case ":${PATH}:" in
    *":${ABS_INSTALL_DIR}:"*) ;;
    *)
      echo ""
      echo "提示：${ABS_INSTALL_DIR} 当前尚未在 PATH 中，可将其加入 shell 配置："
      echo "  export PATH=\"${ABS_INSTALL_DIR}:\$PATH\""
      ;;
  esac
fi
