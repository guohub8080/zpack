#!/usr/bin/env bash
# 7z 官方 C++ 静态产线（Windows）：7-Zip 25.01（ip7z/7zip）Alone2 bundle 用 MSVC cl.exe 铸进程内直调库。
# 产出 zpack_7zcli.lib → build_cli/windows/prefix/lib/（rust-core/build.rs 以 whole-archive 链入）。
#   bash build_cli/windows/sevenzip_static.sh            # 库在则跳过
#   FORCE=1 bash build_cli/windows/sevenzip_static.sh    # 强制重建
#   KEEP_SRC=1 …                                        # 成功后保留源码树（默认删掉：零解压残留）
#
# 手法与坑（2026-12-16 首铸实录）：
#   1. 产线 = vcvars64.bat 环境 + Alone2 自带的 nmake makefile；必须 MY_DYNAMIC_LINK=1（/MD）——
#      7-Zip 默认 -MT（静态 CRT），与 Rust 的动态 UCRT 混链 = 两套 fd 表，stderr 捕获接管不到 7z 的输出
#   2. CRT：-DZ7_REDEFINE_OPERATOR_NEW 让 7z 用自带的 malloc 版标量 new（否则 std::bad_alloc 把
#      msvcprt.lib 拉进来 → MSVCP140.dll，非出厂 DLL）；数组 new[] 7z 没带，由 ZpackEntry.cpp 补 malloc 版
#   3. 入口：main 改名 zpack_7z_main_impl，ZpackEntry.cpp 给出 extern "C" zpack_7z_main(argc, argv)——
#      7z 在 Windows 上读进程级 GetCommandLineW()，宿主进程内改走 ZpackTakeHostCommandLine() 钩子；
#      同处去掉 SetFileApisToOEM / SetDefaultDllDirectories 两个进程级开关。
#      格式 / 编码器的 .CRT$XCU 静态构造函数由 MSVC CRT 启动代码（mainCRTStartup）配合
#      build.rs 的 static:+whole-archive 自动执行一次，切勿在入口手跑或重复初始化 onexit 表
#   4. 剥 RAR（unRAR 许可红线）：归档阶段排除 Rar*.obj（DISABLE_RAR 只被 Format7zF bundle 认，Alone2 无视）
#   5. main 改名后可执行文件链接必败（CRT 找不到 main）——预期，只要对象
#   6. 汇编：工具链里有 ml64.exe 就用官方同款（CRC / SHA / AES / Sort 的 x64 汇编路径）；没有就
#      USE_NO_ASM / USE_C_AES / USE_C_SHA 三个宏全退 C 实现
# 定位 MSVC：环境变量 ZPACK_VCVARS64 直接给 vcvars64.bat；否则 vswhere 找带 x64 工具链的最新 VS。
# 网络走 https_proxy 环境变量（本机代理）。
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
PREFIX="$HERE/prefix"
SRC="$HERE/src/7zip"
BUNDLE="$SRC/CPP/7zip/Bundles/Alone2"
OBJ_DIR="$BUNDLE/x64"
LIB="zpack_7zcli.lib"
DEST="$PREFIX/lib/$LIB"
SEVENZIP_TAG="25.01"
VSWHERE="/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe"

if [ -f "$DEST" ] && [ "${FORCE:-0}" != "1" ]; then
  echo "7z 直调库已就绪: $(du -h "$DEST" | cut -f1)（FORCE=1 重建）"
  exit 0
fi

if [ ! -f "$BUNDLE/makefile" ]; then
  rm -rf "$SRC"
  mkdir -p "$(dirname "$SRC")"
  # autocrlf 关掉：源码保持 LF，补丁按 LF 匹配
  git -c core.autocrlf=false clone --depth 1 --branch "$SEVENZIP_TAG" https://github.com/ip7z/7zip.git "$SRC"
fi

# vcvars64.bat：显式指定优先，否则 vswhere
VCVARS="${ZPACK_VCVARS64:-}"
if [ -z "$VCVARS" ]; then
  VS_INSTALL="$("$VSWHERE" -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath | tr -d '\r')"
  [ -n "$VS_INSTALL" ] || { echo "✗ 没找到 MSVC x64 工具链（vswhere 无结果）——可设 ZPACK_VCVARS64=<vcvars64.bat 路径>"; exit 1; }
  VCVARS="$(cygpath -u "$VS_INSTALL")/VC/Auxiliary/Build/vcvars64.bat"
fi
[ -f "$VCVARS" ] || { echo "✗ vcvars64.bat 不存在: $VCVARS"; exit 1; }
VCVARS_WIN="$(cygpath -w "$VCVARS")"
BUNDLE_WIN="$(cygpath -w "$BUNDLE")"
DEST_WIN="$(cygpath -w "$DEST")"

echo "── 源码补丁 ──"
perl "$HERE/sevenzip_patch.pl" "$SRC/CPP" "$HERE/sevenzip_host/ZpackEntry.cpp"

# 批处理一律 CRLF（cmd 对 LF 只有行的批处理偶有怪行为）；从源码树里按相对名起（路径带空格也不怕）
write_batch() {
  sed 's/$/\r/'
}

# 编译：对象落在 BUNDLE/x64；可执行文件链接必败（入口已改名）——预期，退出码不看，只看对象
BUILD_CMD="$SRC/zpack-build.cmd"
write_batch > "$BUILD_CMD" <<EOF
@echo off
call "$VCVARS_WIN" >nul
if errorlevel 1 exit /b 2
cd /d "$BUNDLE_WIN"
set ZPACK_ASM_MACROS=
where ml64.exe >nul 2>&1 || set ZPACK_ASM_MACROS=USE_NO_ASM=1 USE_C_AES=1 USE_C_SHA=1
nmake /nologo PLATFORM=x64 MY_DYNAMIC_LINK=1 CFLAGS_COMMON=-DZ7_REDEFINE_OPERATOR_NEW %ZPACK_ASM_MACROS%
exit /b 0
EOF
echo "── nmake 编译（Alone2 bundle，/MD）──"
(cd "$SRC" && cmd.exe //c "$(basename "$BUILD_CMD")") || { echo "✗ nmake 调用失败"; exit 1; }
OBJ_COUNT=$(find "$OBJ_DIR" -maxdepth 1 -name '*.obj' | wc -l)
[ "$OBJ_COUNT" -gt 200 ] && [ -f "$OBJ_DIR/ZpackEntry.obj" ] && [ -f "$OBJ_DIR/MainAr.obj" ] || {
  echo "✗ 对象未产出（$OBJ_COUNT 个）"; exit 1
}
NON_RAR_OBJS=$(cd "$OBJ_DIR" && ls *.obj | grep -v '^Rar' || true)
RAR_COUNT=$((OBJ_COUNT - $(echo "$NON_RAR_OBJS" | wc -l)))
echo "对象 $OBJ_COUNT 个，其中 Rar* 剥除 $RAR_COUNT 个"

# 归档（响应文件：对象数多，命令行放不下）+ 三份清单供自检
printf '%s\n' "$NON_RAR_OBJS" | sed 's#^#x64\\#' > "$BUNDLE/zpack-objs.rsp"
ARCHIVE_CMD="$SRC/zpack-archive.cmd"
write_batch > "$ARCHIVE_CMD" <<EOF
@echo off
call "$VCVARS_WIN" >nul
if errorlevel 1 exit /b 2
cd /d "$BUNDLE_WIN"
if exist "$DEST_WIN" del /q "$DEST_WIN"
lib.exe /NOLOGO /OUT:"$DEST_WIN" @zpack-objs.rsp
if errorlevel 1 exit /b 4
lib.exe /NOLOGO /LIST "$DEST_WIN" > zpack-members.txt
dumpbin /NOLOGO /SYMBOLS "$DEST_WIN" > zpack-symbols.txt
dumpbin /NOLOGO /DIRECTIVES "$DEST_WIN" > zpack-directives.txt
exit /b 0
EOF
mkdir -p "$PREFIX/lib"
rm -f "$DEST"
echo "── lib.exe 归档 ──"
(cd "$SRC" && cmd.exe //c "$(basename "$ARCHIVE_CMD")") || { echo "✗ 归档失败"; exit 1; }
[ -f "$DEST" ] || { echo "✗ 归档没产出"; exit 1; }

# 自检：入口符号在、RAR 一个不剩、没有静态 CRT 混入
MEMBERS="$BUNDLE/zpack-members.txt"
SYMBOLS="$BUNDLE/zpack-symbols.txt"
DIRECTIVES="$BUNDLE/zpack-directives.txt"
sed -i 's/\r$//' "$MEMBERS" "$SYMBOLS" "$DIRECTIVES"    # dumpbin 写的是 CRLF
grep -q "zpack_7z_main_impl" "$SYMBOLS" || { echo "✗ zpack_7z_main_impl 符号缺失"; exit 1; }
grep -q "| zpack_7z_main\$" "$SYMBOLS" || { echo "✗ zpack_7z_main 符号缺失"; exit 1; }
if grep -qi "rar" "$MEMBERS"; then
  echo "✗ RAR 对象混入:"; grep -i "rar" "$MEMBERS"; exit 1
fi
# RAR 相关符号：C++ 修饰名里是 NRar@，C 符号是 Rar 开头（PPMd 的 AllocUnitsRare、各格式的 CRegisterArc 是同形的别的东西）
if grep -qE "NRar@|\| Rar[A-Za-z0-9_]* *\$" "$SYMBOLS"; then
  echo "✗ 库里还有 RAR 相关符号:"; grep -E "NRar@|\| Rar[A-Za-z0-9_]* *\$" "$SYMBOLS" | head -20; exit 1
fi
if grep -qiE 'DEFAULTLIB:"(LIBCMT|LIBCPMT)' "$DIRECTIVES"; then
  echo "✗ 有对象链的是静态 CRT（/MT）:"; grep -i "DEFAULTLIB" "$DIRECTIVES" | sort | uniq -c; exit 1
fi

echo "7z 直调库就绪: $(du -h "$DEST" | cut -f1)（$(echo "$NON_RAR_OBJS" | wc -l) 个对象归档，RAR 已剥除）"

# 零解压残留：成功后删源码树；KEEP_SRC=1 保留（对象清单与符号表留在 BUNDLE 里备查）
if [ "${KEEP_SRC:-0}" != "1" ]; then
  rm -rf "$SRC"
  echo "源码树已清理（KEEP_SRC=1 可保留）"
fi
