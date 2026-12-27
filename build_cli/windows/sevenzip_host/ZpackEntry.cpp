// ZpackEntry.cpp —— zpack 宿主进程内调用官方 7-Zip 引擎的干净 C 入口（Windows）。
// build_cli/windows/sevenzip_static.sh 把它拷进 Alone2 bundle 的对象清单（Console.mak 的 CONSOLE_OBJS）。
//
// 不直接用 7z 自带的 main()：它在 Windows 上读进程级的 GetCommandLineW()——宿主（zpack）的命令行
// 不是给 7z 的。这里把宿主传入的 UTF-8 参数逐个转成 UTF-16，经 Main.cpp 里的
// ZpackTakeHostCommandLine() 钩子原样交给引擎（路径、@listfile、-p 密码不经任何再切分）。
//
// CRT 与内存分配说明：
//   1. 静态初始化与 onexit 表：x86_64-pc-windows-msvc 宿主本身走标准 MSVC CRT 启动
//      （mainCRTStartup → __scrt_initialize_onexit_tables → _initterm(.CRT$XCA..$XCZ)），
//      只要 rust-core/build.rs 以 static:+whole-archive 链入 zpack_7zcli.lib，7-Zip 全部
//      格式/编码器的静态构造函数都会在 main() 前由 CRT 自动执行一次；切勿在此重复调用
//      __scrt_initialize_onexit_tables 或重跑 .CRT$XCU（否则二次析构/破坏 onexit 表触发 0xc0000374）。
//   2. 数组 new/delete：/MD 编出的对象用到它们，默认实现在 msvcprt.lib（→ MSVCP140.dll，非出厂 DLL）；
//      标量版 7z 自带（Z7_REDEFINE_OPERATOR_NEW），数组版这里补上 malloc 实现，产物不挂 VC 运行库。

#include "StdAfx.h"

#include <stdlib.h>

#include "../../../Common/NewHandler.h"
#include "../../../Common/StringConvert.h"
#include "../Common/ExitCode.h"

#ifdef _MSC_VER
#ifndef Z7_REDEFINE_OPERATOR_NEW
#error "zpack: MSVC 构建必须定义 Z7_REDEFINE_OPERATOR_NEW——否则标量 new 也走 msvcprt.lib（MSVCP140.dll）"
#endif
#endif

extern "C" int Z7_CDECL zpack_7z_main_impl(void);

extern "C" int zpack_7z_main(int argc, const char * const *argv);

#ifdef _MSC_VER
// 数组 new/delete 的 malloc 版（仅 MSVC /MD 需要，标量版见 NewHandler.cpp）：失败抛 CNewException——
// 7z 入口的 catch 按它报「内存不足」；MinGW/UCRT64 产线静态链入 libstdc++.a，直接复用标准 std::bad_alloc
void * __cdecl operator new[](size_t size)
{
  if (size == 0)
    size = 1;
  void *block = ::malloc(size);
  if (!block)
    throw CNewException();
  return block;
}

void __cdecl operator delete[](void *block) throw()
{
  ::free(block);
}

void __cdecl operator delete[](void *block, size_t) throw()
{
  ::free(block);
}
#endif

namespace {

// 宿主传入的参数（UTF-16，argv[0] = 程序名）；g_hostArgumentsReady 为真 = 这次调用由宿主发起
UStringVector g_hostArguments;
bool g_hostArgumentsReady = false;

}

// 供 Main.cpp 调用：宿主发起的调用把宿主的参数交给 7z；返回 false = 不是宿主发起（独立 7zz 形态，
// 让 7z 去读自己的 GetCommandLineW()）
bool ZpackTakeHostCommandLine(UStringVector &commandStrings)
{
  if (!g_hostArgumentsReady)
    return false;
  commandStrings = g_hostArguments;
  return true;
}

extern "C" int zpack_7z_main(int argc, const char * const *argv)
{
  if (argc < 1 || !argv)
    return NExitCode::kUserError;
  g_hostArguments.Clear();
  try
  {
    for (int idx = 0; idx < argc; idx++)
    {
      if (!argv[idx])
      {
        g_hostArgumentsReady = false;
        return NExitCode::kUserError;
      }
      g_hostArguments.Add(MultiByteToUnicodeString(argv[idx], CP_UTF8));
    }
  }
  catch (const CNewException &)
  {
    g_hostArgumentsReady = false;
    return NExitCode::kMemoryError;
  }
  g_hostArgumentsReady = true;
  const int exitCode = zpack_7z_main_impl();
  g_hostArgumentsReady = false;
  g_hostArguments.Clear();
  return exitCode;
}
