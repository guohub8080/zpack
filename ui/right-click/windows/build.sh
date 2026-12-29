#!/usr/bin/env bash
# zpack 资源管理器右键菜单（Windows）——统一构建
# 产物：zpack-explorer-menu.dll（外壳扩展，载入 explorer.exe）+ zpack-explorer-host.exe（任务宿主）
# 不加入根工作区（根 Cargo.toml / Cargo.lock 另有工单锁着），自带 [workspace]。
# rustup 的 GNU 工具链自带 dlltool，但缺 as 汇编器：raw-dylib 链接要调 dlltool → as，
# 所以这里把 MSYS2 UCRT64 的 binutils（本机已有）放到 PATH 最前；没有就提示装。
#
# 顺序：binutils → clippy → release 构建 → 测试 → 拷产物 → 门禁脚本。
# release 构建排在测试之前：`shellext/tests/deployed_dll.rs` 要加载刚构建的 DLL（没构建时只会跳过，产线上要它真跑）。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
CRATE_DIR="$ROOT/ui/right-click/windows"
TARGET_DIR="$CRATE_DIR/target/release"
OUT_DIR="$CRATE_DIR/dist"
# MSYS2 UCRT64 binutils 所在（dlltool + as）；可用环境变量覆盖
UCRT64_BIN="${UCRT64_BIN:-/c/msys64/ucrt64/bin}"

# rustup GNU 工具链链接 raw-dylib 时要 dlltool + as；缺 as 报 "error calling dlltool 'dlltool.exe': CreateProcess"
ensure_binutils() {
  if [ -x "$UCRT64_BIN/dlltool.exe" ] && [ -x "$UCRT64_BIN/as.exe" ]; then
    export PATH="$UCRT64_BIN:$PATH"
    return
  fi
  echo "✗ 找不到 dlltool/as（$UCRT64_BIN）：请装 MSYS2 UCRT64 的 binutils（pacman -S mingw-w64-ucrt-x86_64-binutils），或设 UCRT64_BIN 指向其 bin 目录" >&2
  exit 1
}

cd "$CRATE_DIR"
echo "── binutils ──"
ensure_binutils
# 用 sed 不用 head：head 读够就退出，pipefail 下会让上游吃 SIGPIPE(141) 误判失败
dlltool --version | sed -n 1p
as --version | sed -n 1p

echo "── clippy（-D warnings）──"
cargo clippy --workspace --all-targets -- -D warnings

echo "── 构建（release）──"
cargo build --release --workspace

echo "── 测试（含加载刚构建 DLL 的用例）──"
# 不接管道：`set -o pipefail` 下 `| head` 会把长输出截成 SIGPIPE(141) 误判失败，grep 又会吞掉细节
cargo test --workspace --quiet

mkdir -p "$OUT_DIR"
cp "$TARGET_DIR/zpack_explorer_menu.dll" "$OUT_DIR/zpack-explorer-menu.dll"
cp "$TARGET_DIR/zpack_explorer_host.exe" "$OUT_DIR/zpack-explorer-host.exe"
echo "✓ 产物："
ls -l "$OUT_DIR"
echo

echo "── 门禁脚本（命令行 / 登记计划 / 任务文件通道 / 导入表审计）──"
bash "$ROOT/verify/verify-explorer-menu.sh" "$OUT_DIR"

HOST_WIN="$(cygpath -w "$OUT_DIR/zpack-explorer-host.exe" 2>/dev/null || echo "$OUT_DIR/zpack-explorer-host.exe")"
echo
echo "下一步："
echo "  注册（当前用户）  \"$HOST_WIN\" --register"
echo "  查看              \"$HOST_WIN\" --status"
echo "  注销              \"$HOST_WIN\" --unregister"
echo "  注册会重启资源管理器（任务栏会闪一下）；加 --dry-run 只打印计划不动手。"
