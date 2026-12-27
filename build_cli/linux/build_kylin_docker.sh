#!/usr/bin/env bash
# 在 macOS / 任意宿主机上通过 Docker（--platform linux/amd64 ubuntu:20.04）一键构建银河麒麟 V10 SP1 完整发行包。
# 产物：dev_temp/zpack-kylin/（可直接刻盘带进纯内网麒麟机，零外置依赖、glibc <= 2.31、GLIBCXX <= 3.4.28）。
#
# 用法：
#   bash build_cli/linux/build_kylin_docker.sh          # 全流程（镜像 + 静态库 + Rust 编译 + 组装发行目录）
#   bash build_cli/linux/build_kylin_docker.sh deps     # 仅构建镜像与 Linux 静态库（7z + FFmpeg n9.0 + OCR）
#   bash build_cli/linux/build_kylin_docker.sh build    # 仅编译 Rust 与组装 dev_temp/zpack-kylin/
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
IMAGE_TAG="${ZPACK_KYLIN_IMAGE:-zpack-kylin-builder:20.04}"
MODE="${1:-all}"
LINUX_OUT="$ROOT/dev_temp/linux-x86_64"
KYLIN_DIST="$ROOT/dev_temp/gui-kylin-dist"
BUNDLE_DIR="$ROOT/dev_temp/zpack-kylin"

case "$MODE" in
  deps|build|all) ;;
  *)
    echo "用法: $0 [deps|build|all]" >&2
    exit 1
    ;;
esac

# 透传代理（Docker 内访问宿主代理需把 127.0.0.1/localhost 替换为 host.docker.internal）
docker_proxy_value() {
  local raw="${1:-}"
  printf '%s' "$raw" | sed -E 's#://(127\.0\.0\.1|localhost):#://host.docker.internal:#g'
}
PROXY_HTTP="$(docker_proxy_value "${http_proxy:-${HTTP_PROXY:-}}")"
PROXY_HTTPS="$(docker_proxy_value "${https_proxy:-${HTTPS_PROXY:-}}")"

BUILD_PROXY_ARGS=()
RUN_PROXY_ARGS=()
if [ -n "$PROXY_HTTP" ]; then
  BUILD_PROXY_ARGS+=(--build-arg "http_proxy=$PROXY_HTTP" --build-arg "HTTP_PROXY=$PROXY_HTTP")
  RUN_PROXY_ARGS+=(-e "http_proxy=$PROXY_HTTP" -e "HTTP_PROXY=$PROXY_HTTP")
fi
if [ -n "$PROXY_HTTPS" ]; then
  BUILD_PROXY_ARGS+=(--build-arg "https_proxy=$PROXY_HTTPS" --build-arg "HTTPS_PROXY=$PROXY_HTTPS")
  RUN_PROXY_ARGS+=(-e "https_proxy=$PROXY_HTTPS" -e "HTTPS_PROXY=$PROXY_HTTPS")
fi

if ! docker image inspect "$IMAGE_TAG" >/dev/null 2>&1 || [ "${REBUILD_IMAGE:-0}" = "1" ]; then
  echo "── 构建 Ubuntu 20.04 (linux/amd64) 麒麟同源镜像：$IMAGE_TAG ──"
  docker build --platform linux/amd64 \
    "${BUILD_PROXY_ARGS[@]}" \
    -f "$HERE/Dockerfile.kylin" \
    -t "$IMAGE_TAG" \
    "$HERE"
fi

if [ "$MODE" != "deps" ]; then
  echo "── 构建 Kylin 专用降级前端（Chrome 78 基线 → dev_temp/gui-kylin-dist/，不影响现代端 dist/）──"
  (cd "$ROOT/gui-tauri" && pnpm build:kylin)
fi

mkdir -p "$ROOT/dev_temp/cargo-linux-cache"
echo "── 在 Ubuntu 20.04 (linux/amd64) 容器中执行 build_cli/linux/build.sh ${MODE} ──"
docker run --rm --platform linux/amd64 \
  "${RUN_PROXY_ARGS[@]}" \
  -e "FORCE=${FORCE:-0}" \
  -e "CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}" \
  -e "ZPACK_EMBED_DIST_DIR=/workspace/dev_temp/gui-kylin-dist" \
  -v "$ROOT:/workspace" \
  -v "$ROOT/dev_temp/cargo-linux-cache:/usr/local/cargo/registry" \
  -w /workspace \
  "$IMAGE_TAG" \
  bash build_cli/linux/build.sh "$MODE"

if [ "$MODE" = "deps" ]; then
  echo "✓ Linux 静态库依赖构建完毕（位于 build_cli/linux/prefix/lib/）"
  exit 0
fi

echo "── 组装银河麒麟 V10 SP1 极简发行目录与单文件压缩包 ──"
rm -rf "$BUNDLE_DIR"
mkdir -p "$BUNDLE_DIR/Debug"

cp "$LINUX_OUT/zpack" "$BUNDLE_DIR/zpack"
chmod +x "$BUNDLE_DIR/zpack"
if [ -x "$LINUX_OUT/zpack-kylin" ]; then
  cp "$LINUX_OUT/zpack-kylin" "$BUNDLE_DIR/zpack-kylin"
  chmod +x "$BUNDLE_DIR/zpack-kylin"
fi
# zpack-kylin 已通过 rust-gui-engine/build.rs 内嵌 gui-tauri/dist（>10MB）；仅在未内嵌时才回落复制 dist/
kylin_bytes="$(wc -c < "$BUNDLE_DIR/zpack-kylin" 2>/dev/null | tr -d ' ' || echo 0)"
if [ "$kylin_bytes" -lt 8000000 ] && [ -d "$KYLIN_DIST" ]; then
  mkdir -p "$BUNDLE_DIR/dist"
  cp -R "$KYLIN_DIST/." "$BUNDLE_DIR/dist/"
fi
if [ -f "$ROOT/gui-tauri/src-tauri/icons/icon.png" ]; then
  cp "$ROOT/gui-tauri/src-tauri/icons/icon.png" "$BUNDLE_DIR/zpack.png"
fi
if [ -d "$ROOT/gui-kylin" ]; then
  cp "$ROOT/gui-kylin/kylin_dialog.py" "$BUNDLE_DIR/kylin_dialog.py"
  cp "$ROOT/gui-kylin/start-zpack.sh" "$BUNDLE_DIR/start-zpack.sh"
  cp "$ROOT/gui-kylin/install.sh" "$BUNDLE_DIR/install.sh"
  cp "$ROOT/gui-kylin/uninstall.sh" "$BUNDLE_DIR/uninstall.sh"
  cp "$ROOT/gui-kylin/README.md" "$BUNDLE_DIR/使用说明-麒麟版.md"
  chmod +x "$BUNDLE_DIR/kylin_dialog.py" "$BUNDLE_DIR/start-zpack.sh" "$BUNDLE_DIR/install.sh" "$BUNDLE_DIR/uninstall.sh"
fi

TARBALL="$ROOT/dev_temp/zpack-kylin-linux-x86_64.tar.gz"
SHA_FILE="${TARBALL}.sha256"
rm -f "$TARBALL" "$SHA_FILE"
TAR_EXTRA_FLAGS=()
if tar --no-xattrs -cf - "$BUNDLE_DIR/zpack.png" >/dev/null 2>&1; then
  TAR_EXTRA_FLAGS+=(--no-xattrs)
fi
if tar --no-mac-metadata -cf - "$BUNDLE_DIR/zpack.png" >/dev/null 2>&1; then
  TAR_EXTRA_FLAGS+=(--no-mac-metadata)
fi
COPYFILE_DISABLE=1 tar ${TAR_EXTRA_FLAGS[@]+"${TAR_EXTRA_FLAGS[@]}"} -czf "$TARBALL" -C "$ROOT/dev_temp" zpack-kylin
if command -v sha256sum >/dev/null 2>&1; then
  (cd "$ROOT/dev_temp" && sha256sum "$(basename "$TARBALL")" > "$(basename "$SHA_FILE")")
else
  (cd "$ROOT/dev_temp" && shasum -a 256 "$(basename "$TARBALL")" > "$(basename "$SHA_FILE")")
fi

echo "✓ 银河麒麟 V10 SP1 发行目录与单包已就绪："
echo "  目录: ${BUNDLE_DIR}（共 $(find "$BUNDLE_DIR" -type f | wc -l | tr -d ' ') 个文件）"
du -sh "$BUNDLE_DIR" "$BUNDLE_DIR"/* | awk '{print " ", $2 ": " $1}'
echo "  单包: $TARBALL ($(du -h "$TARBALL" | cut -f1))"
echo "  校验: $(cat "$SHA_FILE")"
