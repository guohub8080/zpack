#!/usr/bin/env bash
# zpack 资源管理器右键菜单（Windows）验收门禁：只测预期行为，全绿才算通过。
#
# 覆盖：--help 退出 0；--status 退出码与登记状态一致；--register/--unregister 的计划（--dry-run）与
# 幂等性；任务文件通道（gui 演练输出、direct 演练输出与分流、文件缺失 / JSON 损坏 / 空路径的退出码与不弹窗；
# direct 真路径的失败转桌面版与真引擎静默直跑）；
# PE 导入表审计（DLL 与 exe 只依赖系统出厂 DLL，白名单沿用 build_cli/windows/build.sh）。
# 真资源管理器里的菜单画面、桌面版移交要人手点，见工单 rightclick-002 的「本机实测」。
#
# 用法：bash verify/verify-explorer-menu.sh [产物目录]
#   产物目录缺省 ui/right-click/windows/dist（先跑 ui/right-click/windows/build.sh）；也可指到 target/release
#   环境变量 ZPACK_ENGINE 可指定用来核对 suggest 的引擎（缺省从安装目录找；找不到只跳过相关断言）
set -u

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIST="${1:-$ROOT/ui/right-click/windows/dist}"
HOST="$DIST/zpack-explorer-host.exe"
HOST_FALLBACK="$DIST/zpack_explorer_host.exe"
DLL="$DIST/zpack-explorer-menu.dll"
DLL_FALLBACK="$DIST/zpack_explorer_menu.dll"
[ -x "$HOST" ] || HOST="$HOST_FALLBACK"
[ -f "$DLL" ] || DLL="$DLL_FALLBACK"

# 仓库铁律：不往系统临时目录写持久文件；门禁的草稿都放 dev_temp/ 并在结束时清掉
SCRATCH="$ROOT/dev_temp/verify-explorer-menu-$$"
mkdir -p "$SCRATCH"

PASS_COUNT=0
FAIL_COUNT=0
report_pass() { PASS_COUNT=$((PASS_COUNT + 1)); echo "  ✓ $1"; }
report_fail() {
  FAIL_COUNT=$((FAIL_COUNT + 1))
  echo "  ✗ $1"
  echo "      期望: [$2]"
  echo "      实际: [$3]"
}
assert_equal() { # 用例名 期望值 实际值
  if [ "$2" = "$3" ]; then report_pass "$1"; else report_fail "$1" "$2" "$3"; fi
}
assert_contains() { # 用例名 子串 文本
  if printf '%s' "$3" | grep -qF -- "$2"; then report_pass "$1"; else report_fail "$1" "含「$2」" "$3"; fi
}
assert_not_contains() { # 用例名 子串 文本
  if printf '%s' "$3" | grep -qF -- "$2"; then report_fail "$1" "不含「$2」" "$3"; else report_pass "$1"; fi
}
cleanup() { rm -rf "$SCRATCH"; }
trap cleanup EXIT

# 写一份任务文件（内容经 heredoc 原样写入，JSON 里的反斜杠用 \\ 转义）
write_job() { printf '%s\n' "$2" > "$SCRATCH/$1"; }

run_host() { # 跑宿主，打印「退出码\n输出」；演练模式下不会弹窗
  local out code
  out="$(ZPACK_EXPLORER_HOST_DRY_RUN=1 timeout 30 "$HOST" "$@" 2>&1)"
  code=$?
  printf '%s\n%s\n' "$code" "$out"
}
code_of() { printf '%s' "$1" | sed -n 1p; }
text_of() { printf '%s' "$1" | sed '1d'; }

echo "── 产物 ──"
if [ ! -x "$HOST" ]; then echo "✗ 找不到宿主 $HOST（先跑 ui/right-click/windows/build.sh）"; exit 1; fi
if [ ! -f "$DLL" ]; then echo "✗ 找不到 DLL $DLL"; exit 1; fi
echo "  宿主：$HOST"
echo "  DLL ：$DLL"

echo "── PE 导入表审计（仅允许 Windows 系统出厂 / UCRT DLL）──"
# 白名单与 build_cli/windows/build.sh 的 audit_pe_imports 一致
SYSTEM_DLL_RE='^(kernel32|ntdll|user32|advapi32|ws2_32|secur32|shlwapi|shell32|ole32|oleaut32|combase|uuid|psapi|gdi32|vfw32|msvfw32|avifil32|avicap32|msacm32|userenv|bcrypt|bcryptprimitives|crypt32|mfplat|mfuuid|strmiids|ncrypt|rpcrt4|propsys|imm32|winmm|version|cfgmgr32|setupapi|comctl32|comdlg32|dxgi|d3d9|d3d11|d3d12|opengl32|powrprof|dwmapi|uxtheme|synchronization|api-ms-win-.*|ext-ms-win-.*|ucrtbase|msvcrt|vcruntime140|vcruntime140_1)\.dll$'
audit_imports() {
  local target="$1" label="$2" imports bad
  if ! command -v objdump >/dev/null 2>&1; then
    echo "  ⚠ 没有 objdump，跳过 $label 的导入表审计"
    return
  fi
  imports="$(objdump -p "$target" | awk '/DLL Name:/ {print $3}' | tr -d '\r')"
  if [ -z "$imports" ]; then
    report_fail "$label 导入表解析" "非空" "空"
    return
  fi
  bad="$(printf '%s\n' "$imports" | grep -viE "$SYSTEM_DLL_RE" || true)"
  if [ -n "$bad" ]; then
    report_fail "$label 只依赖系统 DLL" "无" "$bad"
  else
    report_pass "$label 只依赖系统 DLL（$(printf '%s\n' "$imports" | wc -l | tr -d ' ') 项）"
  fi
}
audit_imports "$DLL" "DLL"
audit_imports "$HOST" "宿主"

echo "── 命令行 ──"
out="$(run_host --help)"
assert_equal "--help 退出 0" "0" "$(code_of "$out")"
assert_contains "--help 列出注册命令" "--register" "$(text_of "$out")"
assert_contains "--help 列出注销命令" "--unregister" "$(text_of "$out")"
out="$(run_host --definitely-not-a-flag)"
assert_equal "未知参数退出 1（用法）" "1" "$(code_of "$out")"
out="$(run_host)"
assert_equal "无参数 = 打印帮助，退出 0" "0" "$(code_of "$out")"

echo "── 登记状态与计划（--dry-run，不动注册表）──"
# 当前是否已登记：从 --status 的退出码读（0 已登记 / 4 未登记）
status_out="$(timeout 30 "$HOST" --status 2>&1)"; status_code=$?
status_label=未登记
[ "$status_code" = 0 ] && status_label=已登记
case "$status_code" in
  0|4) report_pass "--status 退出码合法（$status_code：$status_label）" ;;
  *) report_fail "--status 退出码" "0 或 4" "$status_code" ;;
esac
plan="$(run_host --register --dry-run)"
assert_equal "--register --dry-run 退出 0" "0" "$(code_of "$plan")"
plan_text="$(text_of "$plan")"
assert_contains "注册计划写两个 ContextMenuHandlers（文件）" 'shellex\ContextMenuHandlers\zpack' "$plan_text"
assert_contains "注册计划写 CLSID 键" 'Software\Classes\CLSID\{4AA070E5-55C2-4C37-90E0-BAB2437AA1A3}' "$plan_text"
assert_contains "注册计划写 Shell Extensions\Approved" 'Shell Extensions\Approved' "$plan_text"
assert_contains "注册计划指向当前用户的 CLSID" 'Classes\*\shellex' "$plan_text"
unplan="$(run_host --unregister --dry-run)"
assert_equal "--unregister --dry-run 退出 0" "0" "$(code_of "$unplan")"
assert_contains "注销计划删文件处理器" 'shellex\ContextMenuHandlers\zpack' "$(text_of "$unplan")"
assert_contains "注销计划删 CLSID 键" 'CLSID' "$(text_of "$unplan")"
# 幂等：同一计划连打两次，文字一致
plan2="$(run_host --register --dry-run)"
assert_equal "--register --dry-run 可重复（幂等）" "$plan_text" "$(text_of "$plan2")"

echo "── 任务文件通道（演练模式：不弹窗、不启动桌面版、不真跑引擎）──"
write_job gui.json '{"mode":"gui","title":"归档浏览","page_id":"archive","paths":["C:\\Windows\\notepad.exe"]}'
out="$(run_host --zpack-job-file "$SCRATCH/gui.json")"
assert_equal "gui 任务演练退出 0" "0" "$(code_of "$out")"
assert_contains "gui 演练输出是 JSON 且带 page_id" '"page_id":"archive"' "$(text_of "$out")"
assert_contains "gui 演练报告移交方式（hot/cold）" '"handoff":' "$(text_of "$out")"
if [ -f "$SCRATCH/gui.json" ]; then report_fail "任务文件取单即删" "已删除" "仍存在"; else report_pass "任务文件取单即删"; fi

write_job direct.json '{"mode":"direct","title":"压缩为 ZIP","page_id":"compress","paths":["C:\\Windows\\notepad.exe","C:\\Windows\\win.ini"],"cli_args":["compress","C:\\Windows\\notepad.exe","C:\\Windows\\win.ini"]}'
out="$(run_host --zpack-job-file "$SCRATCH/direct.json")"
assert_equal "direct 任务演练退出 0" "0" "$(code_of "$out")"
assert_contains "direct 演练输出是 JSON 且带参数" '"arguments":["compress"' "$(text_of "$out")"
assert_contains "direct 演练补了防覆盖 --output" '"--output"' "$(text_of "$out")"
# 人类 2026-12-29 定案：direct 类不自绘进度窗——输入总量 ≤ 100 MB 静默直跑，超过交给桌面版
assert_contains "小输入的 direct 任务走静默直跑（不弹窗）" '"route":"silent"' "$(text_of "$out")"
write_job direct.json '{"mode":"direct","title":"压缩为 ZIP","page_id":"compress","paths":["C:\\Windows\\notepad.exe","C:\\Windows\\win.ini"],"cli_args":["compress","C:\\Windows\\notepad.exe","C:\\Windows\\win.ini"]}'
out="$(ZPACK_EXPLORER_SILENT_LIMIT=1 run_host --zpack-job-file "$SCRATCH/direct.json")"
assert_equal "超限的 direct 演练退出 0" "0" "$(code_of "$out")"
assert_contains "输入超过上限的 direct 任务交给桌面版" '"route":"gui"' "$(text_of "$out")"

out="$(run_host --zpack-job-file "$SCRATCH/nope.json")"
assert_equal "任务文件缺失退出 2" "2" "$(code_of "$out")"
assert_contains "缺失时说明原因" "无法读取任务文件" "$(text_of "$out")"
write_job bad.json '{"mode":"direct","title":"坏的",}'
out="$(run_host --zpack-job-file "$SCRATCH/bad.json")"
assert_equal "JSON 损坏退出 2" "2" "$(code_of "$out")"
assert_contains "损坏时说明原因" "不是合法的任务" "$(text_of "$out")"
write_job empty.json '{"mode":"gui","title":"空","page_id":"home","paths":[]}'
out="$(run_host --zpack-job-file "$SCRATCH/empty.json")"
assert_equal "空路径退出 2" "2" "$(code_of "$out")"
assert_contains "空路径说明原因" "没有选中任何路径" "$(text_of "$out")"

echo "── 桌面版缺席时的 gui 移交 ──"
# 点名一个不存在的安装目录：演练模式也该在「真跑」时报错而不是静默成功；演练模式只报告计划
write_job gui2.json '{"mode":"gui","title":"万能入口","page_id":"home","paths":["C:\\Windows\\notepad.exe"]}'
out="$(ZPACK_EXPLORER_INSTALL_DIR='Z:\definitely\missing\zpack' run_host --zpack-job-file "$SCRATCH/gui2.json")"
assert_equal "安装目录不存在时 gui 演练仍给出计划（退出 0，cold）" "0" "$(code_of "$out")"
assert_contains "移交方式是 cold（桌面版没在跑）" '"handoff":"cold"' "$(text_of "$out")"
assert_contains "冷启动带参数不写收件箱（免得回焦二次触发）" '"handoff_inbox":false' "$(text_of "$out")"
# 命令行放不下的大选区：冷启动也只能走收件箱
long_body="$(for idx in $(seq 1 1300); do printf '"C:/Windows/notepad.exe",'; done | sed 's/,$//')"
write_job gui3.json "{\"mode\":\"gui\",\"title\":\"万能入口\",\"page_id\":\"home\",\"paths\":[$long_body]}"
out="$(ZPACK_EXPLORER_INSTALL_DIR='Z:\definitely\missing\zpack' run_host --zpack-job-file "$SCRATCH/gui3.json")"
assert_equal "大选区 gui 演练退出 0" "0" "$(code_of "$out")"
assert_contains "大选区命令行放不下，改走收件箱" '"handoff_inbox":true' "$(text_of "$out")"
assert_contains "走收件箱时不带启动参数" '"arguments":[]' "$(text_of "$out")"

echo "── direct 任务真路径（安静模式：不弹窗）──"
# 引擎与桌面版都不在：直跑失败 → 转桌面版 → 桌面版也找不到 → 退出 2 并说明原因
write_job direct-fail.json '{"mode":"direct","title":"解压归档","page_id":"extract","paths":["C:\\Windows\\notepad.exe"],"cli_args":["extract","C:\\Windows\\notepad.exe"]}'
out="$(ZPACK_BIN='Z:\definitely\missing\zpack.exe' ZPACK_EXPLORER_INSTALL_DIR='Z:\definitely\missing\zpack' ZPACK_EXPLORER_HOST_QUIET=1 timeout 60 "$HOST" --zpack-job-file "$SCRATCH/direct-fail.json" 2>&1)"
assert_equal "引擎起不来时退出 2" "2" "$?"
assert_contains "失败后转桌面版；桌面版也没有时说明原因" "未找到桌面版" "$out"
# 真引擎在时：小输入静默直跑——退出 0、产物落地、不输出任何东西
ENGINE_BIN=""
if [ -n "${ZPACK_ENGINE:-}" ] && [ -f "$ZPACK_ENGINE" ]; then
  ENGINE_BIN="$ZPACK_ENGINE"
else
  # 已登记时 --status 会打印引擎路径（可能带空格，行尾可能有「（文件不存在！）」标记）
  engine_line="$(timeout 30 "$HOST" --status 2>&1 | grep -E '^  引擎：' | sed -e 's/^  引擎：//' -e 's/（文件不存在！）//' -e 's/[[:space:]]*$//')"
  if [ -n "$engine_line" ] && [ -f "$(cygpath -u "$engine_line")" ]; then ENGINE_BIN="$(cygpath -u "$engine_line")"; fi
fi
if [ -z "$ENGINE_BIN" ]; then
  echo "  ⚠ 没有引擎，跳过静默直跑"
else
  silent_zip="$(cygpath -m "$SCRATCH")/silent.zip"
  write_job silent.json "{\"mode\":\"direct\",\"title\":\"压缩为 ZIP\",\"page_id\":\"compress\",\"paths\":[\"C:/Windows/notepad.exe\",\"C:/Windows/win.ini\"],\"cli_args\":[\"compress\",\"C:/Windows/notepad.exe\",\"C:/Windows/win.ini\",\"--output\",\"$silent_zip\"]}"
  out="$(ZPACK_BIN="$(cygpath -w "$ENGINE_BIN")" ZPACK_EXPLORER_HOST_QUIET=1 timeout 120 "$HOST" --zpack-job-file "$SCRATCH/silent.json" 2>&1)"
  assert_equal "小输入静默直跑退出 0" "0" "$?"
  if [ -s "$SCRATCH/silent.zip" ]; then report_pass "静默直跑产物落地"; else report_fail "静默直跑产物落地" "非空文件" "缺失"; fi
  assert_equal "静默直跑不输出任何东西" "" "$out"
fi

echo
if [ "$FAIL_COUNT" -eq 0 ]; then
  echo "✓ verify-explorer-menu 全绿（$PASS_COUNT 项）"
  exit 0
else
  echo "✗ verify-explorer-menu：$FAIL_COUNT 项失败 / $PASS_COUNT 项通过"
  exit 1
fi
