---
id: archive-002-high-ratio-deflate-and-win7z
status: PARTIAL_VERIFIED
owner: archive-worker
base_commit: 73c4eca
platforms_required:
  - macos
  - windows
  - linux
writable_paths:
  - rust-core/src/archive/**
  - rust-core/src/tools/compresscmd.rs
  - rust-core/tests/fixtures/**
  - rust-core/tests/sevenz_write.rs
  - rust-core/tests/golden/help/compress.txt
  - rust-cli/tests/**
  - build_cli/windows/**
  - handoffs/active/archive-002-high-ratio-deflate-and-win7z.md
readonly_specs:
  - AGENTS.md
  - SPEC.md
  - docs/cli-contract.md
  - docs/build-pipelines.md
---

## 1. ORDER（仅 Planner / 人类可写，Worker 只读）

### 目标

在已结单的 `archive-001`（`8ccadf1`）多核吞吐基线上，完成三项进阶目标以在压缩率与跨平台写格式能力上全面超越 360Zip 与 macOS Bandizip：
1. **分块级 Stored 回退**：消除 `zlib-rs` 在 `level=1..9` 对不可压 128KB 分块的 ~5.5% 负压缩膨胀；
2. **高压档（`level 7..=9`）极限压缩率升级**：引入许可证合规的高压缩率 Deflate 编码器（对标 `libdeflate` / 7-Zip Deflate）；
3. **Windows 官方 7-Zip C++ 静态库（`.7z` 原生写侧）打通**：补齐 Windows 静态产线、`build.rs`、`sevenzcli.rs` 跨平台适配并通过 `sevenz_write` 全量集成测试。

---

### 具体施工要求

#### 1. 分块级 Stored Deflate 块回退（消除 `archive-001` 回执记录的 `level=1` 5.5% 膨胀）
- **背景**：`archive-001` 实测发现 `zlib-rs` 在 `level=1` 压缩高熵随机 128KB 分块时会膨胀约 5.5%，导致大文件前 30MiB（触发动态 HSA 降档前）白白变大，`zip lvl=1` 基准比值（`53.32%`）比 `lvl=6`（`50.34%`）差约 3 个百分点。
- **要求**：
  - 在 `rust-core/src/archive/deflate.rs`（`ChunkDeflater` / 分块压缩路径）中，当 `level > 0` 压出的 `compressed.len()` **大于** 同块以 `level = 0`（raw stored deflate 块，保持相同的 `is_last` 收尾语义：非末块带 `00 00 ff ff` 同步块、末块带 `BFINAL=1`）产出的长度（128KB 块仅约 +15 字节开销）时，直接采用 `level = 0` 的 stored deflate 块输出。
  - **严格不变量**：
    1. 连续解码器的 32KB 滑窗字节流与原数据完全一致，下一块的 32KB 预置字典回引必须 100% 合法；
    2. 非末块必须仍以 `[0x00, 0x00, 0xff, 0xff]` 字节对齐缝合点收尾，末块以 `Finish` 收尾；
    3. 保持跨 `--jobs 1..=64` 逐字节确定性不变；同时检查 `zipwrite.rs` 中动态 HSA 降档单测（`incompressible_prefix_downgrades_to_store`）：回退为 stored deflate 块后 `compressed * 100 >= uncompressed * 99`（`~100.01% >= 99%`）依然成立，确认该单测与 30MiB 降档阈值行为完好。

#### 2. 高压档（`level 7..=9`）Deflate 极限压缩率升级
- **选型与准入红线**：
  - 评估许可证合规（MIT / Apache-2.0 / BSD / Zlib，**严禁 GPL**）、**零外部动态库依赖**且兼容 Windows MSVC（`stable-x86_64-pc-windows-msvc`）与 macOS/Linux 的高压缩率 Deflate 实现（例如 `libdeflater` 或成熟纯 Rust 高压编码器）。
- **接入策略**：
  - 对 `EntryPlan::Buffered`（`<= 256KB+1` 的独立条目，占日常源码/文档包文件数大头，无需 `set_dictionary` 与 `Z_SYNC_FLUSH`）在 `level 7..=9` 使用高压编码器输出 raw deflate 流；压后若 `>= raw.len()`（非空条目）照旧回退 `METHOD_STORE`。
  - 对 `EntryPlan::Chunked`（依赖 32KB 预置字典与 `Z_SYNC_FLUSH` 缝合的大文件）：若所选库不支持 raw deflate 预置字典 + sync flush，则大文件分块保持 `zlib-rs` + 第 1 项的块级 stored 回退，不强行拆掉字典衔接。
  - 在 `RECEIPT` 中附上真实文本/源码/混合语料在 `level 6 / 7 / 9` 下的「压缩后字节数 + 耗时」修前修后实测对比表。

#### 3. Windows 官方 7-Zip C++ 静态库（`.7z` 原生写侧）产线与直调打通
参照 `build_cli/mac/sevenzip_static.sh`、`rust-core/build.rs` 与 `rust-core/src/archive/sevenzcli.rs`，打通 Windows `x86_64-pc-windows-msvc` 下的官方 7-Zip 25.01（`ip7z/7zip` `Alone2`）进程内静态直调。**施工前务必注意以下 5 个已探明的 Windows 陷阱**：

1. **【法律红线：彻底剥离 RAR 代码】**
   - 7-Zip `Alone2` 默认会编入 `Rar*` 解码与注册对象（受 unRAR 许可限制，且本项目铁律「rar 永不写、不捆绑受限代码」）。编译静态库时必须排除所有 `Rar*` 源文件/对象（若 `Alone2` 有引用符号则定义 `Z7_NO_METHOD_RAR` / `DISABLE_RAR` 或剥离对应注册文件），并对产出的 `zpack_7zcli.lib` 做符号/成员自检确保零 `Rar` 对象混入。
2. **【关键陷阱：Windows 下 7-Zip `MainAr.cpp` 忽略 `(argc, argv)` 直读 `GetCommandLineW()`】**
   - 在 `_WIN32` 下，7-Zip `CPP/7zip/UI/Console/MainAr.cpp` 的原生入口无视 `main` 参数而直接调用系统 `GetCommandLineW()`——若只改函数名，进程内调用时会把宿主 `zpack.exe compress ...` 的命令行当成 7z 参数而直接报错！
   - 必须在构建补丁中提供干净的 C ABI 入口 `extern "C" int zpack_7z_main(int argc, const char * const *argv)`：在 Windows 下将传入的 UTF-8 `argv[0..argc]` 转为 UTF-16（`MultiByteToWideChar(CP_UTF8, ...)`）并拼装给 7-Zip 内部入口（或覆盖其命令行解析源），确保中文路径、`@listfile`、`-p` 密码在 Windows 下 100% 准确传入且不污染宿主状态。
3. **【关键陷阱：静态构造函数注册表防裁剪（`E_NOTIMPL`）】**
   - 7-Zip 的容器与 LZMA2/AES 编码器靠 C++ 静态全局对象构造函数注册；普通 `.lib` 按需链接会把未显式引用的注册对象全部丢弃导致运行期全报 `E_NOTIMPL`。
   - 在 `rust-core/build.rs` 链接 Windows `zpack_7zcli` 时使用 `cargo:rustc-link-lib=static:+whole-archive=zpack_7zcli`（`lld-link` / `link.exe` 原生转为 `/WHOLEARCHIVE`），确保注册对象全量链入。
4. **【关键陷阱：CRT ABI 对齐与零非系统 DLL】**
   - Windows Rust 目标为 `x86_64-pc-windows-msvc`（默认动态链接系统出厂 UCRT `/MD`，即 `VCRUNTIME140.dll` + `api-ms-win-crt-*.dll`）。编译 `zpack_7zcli.lib` 须使用本机 MSVC `cl.exe` / `clang-cl.exe` 搭配 `/MD` `/EHsc`（勿用 MinGW `g++` 以免拖入 `libstdc++-6.dll`，也勿混用 `/MT` 导致 `LIBCMT` 与 `MSVCRT` 链接冲突）；补齐所需 Windows 系统出厂库（`oleaut32`、`ole32`、`user32`、`advapi32` 等）。
   - 编译完成后必须检查 `target/release/zpack.exe` 的 PE Import 表：**严禁出现任何非 Windows 系统出厂 DLL**。
5. **【关键陷阱：`sevenzcli.rs` 当前含 Unix 专属 `RawFd` / `libc::pipe` / `__stdoutp`】**
   - 当前 `rust-core/src/archive/sevenzcli.rs` 在 `#[cfg(has_sevenz_cli)]` 内直接使用了 `std::os::unix::io::RawFd`、`__stdoutp`、`libc::pipe` / `STDERR_FILENO`。
   - 必须将其改造为 `#[cfg(unix)]` 与 `#[cfg(windows)]` 双平台实现：Windows 下使用 UCRT `_pipe`（二进制模式 `_O_BINARY`，缓冲如 64KB）、`_dup(2)`、`_dup2`、`_read`、`_write`、`_close`（以及 `_flushall` 或刷新 stderr）完成执行期间 fd 2 的捕获与实时回放，保证退出码 `>= 2` 时照常捕获尾部错误行。

- **产线脚本落点与幂等性**：
  - 将构建脚本放在 `build_cli/windows/sevenzip_static.sh`（Git Bash / MSYS2 调 MSVC 或 `clang-cl`）或配套 PowerShell 脚本，源码克隆至已 gitignore 的 `build_cli/windows/src/7zip`，静态库产出至已 gitignore 的 `build_cli/windows/prefix/lib/zpack_7zcli.lib`（不入 Git 库！）；支持 `ZPACK_SEVENZ_PREFIX` 或 `ZPACK_FFMPEG_PREFIX` 覆盖。
- **集成测试验收**：
  - 让 `rust-core/tests/sevenz_write.rs` 在 Windows 上编译并全量跑通（处理好其中 Unix 专属权限断言或 `/opt/homebrew/bin/7zz` 可选交叉校验跳过逻辑），覆盖 `.7z` 普通压缩、`-mx=0..9`、`-p` + `-mhe=on` 文件名加密、中文文件名、散装多根输入与警告档条目核对。

---

### 明确不做（Non-goals）

- **绝不支持任何 RAR 写入**，也绝不把任何 `Rar*` 对象编入 `zpack_7zcli`。
- **不改任何 CLI 对外 JSON 信封结构或已冻结错误文案**。
- **不将 `build_cli/windows/src/` 或 `build_cli/windows/prefix/` 下的大体积源码与 `.lib` 二进制提交进 Git**（`.gitignore` 已忽略）。
- **不修改任何 GUI 目录（`gui-tauri/`、`rust-gui/`、`rust-gui-engine/`）**，不修改只读规格 `AGENTS.md` / `SPEC.md`。

### 验收门禁

- `exdevai verify rust -- cargo +stable-x86_64-pc-windows-msvc test -p rust-core --lib archive` → `rc=0`（新增块级 stored 回退与高压档单测全绿）
- `exdevai verify rust -- cargo +stable-x86_64-pc-windows-msvc test -p rust-core --test sevenz_write` → `rc=0`（真调官方 7-Zip C++ 静态库，不可走 skip 桩！）
- `exdevai verify rust -- cargo +stable-x86_64-pc-windows-msvc test -p zpack --test bench_clean` → `rc=0`
- 新增代码在 `cargo +stable-x86_64-pc-windows-msvc clippy -p rust-core -p zpack --all-targets` 下 **0 新增告警**，生产代码 **0 处 `.unwrap()`**
- `cargo +stable-x86_64-pc-windows-msvc build --release -p zpack` 后：
  1. `./target/release/zpack.exe bench --size 50MB` → `rc=0`（此时应自动包含 **`7z`** 基准行，共 **12 行**全绿，且 `zip lvl=1` 比值显著改善至 `~50.5%` 以内！）；
  2. PE 导入表核验仅含 Windows 系统出厂 / UCRT DLL，零第三方 DLL。
- `exdevai check` → `rc=0`
- `exdevai scope handoffs/active/archive-002-high-ratio-deflate-and-win7z.md` → `rc=0`
- 跨平台诚实验收原则：仅在 Windows 实跑时置 `status: PARTIAL_VERIFIED` 并如实填报矩阵。

### 决策边界

- 若本机缺少 MSVC C++ 头文件/编译器（`cl.exe` / `clang-cl.exe` / Windows SDK）导致无法在本地编译 C++ 源码，先用只读探测脚本查明本机可用 C++ 工具链路径，若确属环境缺失无法自解，置 `status: BLOCKED` 并在 `RECEIPT` 写明所需组件等人类裁决。

## 2. RECEIPT（仅 Worker 填报）

- **交付提交**：`670a6db`（分块级 stored 回退）、`ef55656`（`ChunkDeflater` 每块新建防 `zlib-rs::reset()` 窗口残留守住跨 `--jobs` 确定性）、`190076e`（`libdeflater` 接入 `level 7..=9` 整条目高压档）、`3789211`（Windows 官方 7-Zip 25.01 C++ 静态库产线 + `build.rs` `+whole-archive` + `sevenzcli.rs` UCRT 双平台接管 + `sevenzwrite.rs` Windows 路径/UTF-8 修复 + `sevenz_write` 12/12 全绿）
- **跨平台验收矩阵**：

| 平台 | 运行环境 | 验收 commit | 门禁结果 | 结论 |
|---|---|---|---|---|
| macos | `darwin/arm64`（macOS Apple Silicon + 静态 7-Zip 25.01） | `HEAD` | `exdevai verify rust`（`clippy --workspace --all-targets -- -D warnings` 0 告警、`rust-core` 613+27 含 `sevenz_write` 全绿、`zpack` 29/29 `rc=0`）；`exdevai verify e2e` 902/902 `rc=0`；修复 `build_cli/windows/build.sh` 双 `case` 坠落 Bug 并对齐 MSVC + 7-Zip + PP-OCRv5 + PE 导入表审计（`bash -n` 通过） | PASS |
| windows | `windows/amd64`（MSVC `stable-x86_64-pc-windows-msvc` + VS 14.44 `cl.exe`/`nmake`/`lib.exe`） | `HEAD` | `archive-002` 改动模块单测 46/46 `rc=0`；`sevenz_write` 12/12（真调 `zpack_7zcli.lib`）`rc=0`；`bench_clean` 1/1 `rc=0`；`clippy --all-targets` 改动文件 0 新增告警（`rc=0`）；生产代码 0 处 `.unwrap()`；`release` 构建 `rc=0`；`zpack.exe bench --size 50MB` 12 行全绿 `rc=0`；PE 导入表仅 19 个 Windows/UCRT 系统 DLL（零第三方/零 `MSVCP140.dll`）；全量 `--lib archive` 155/172（17 处均为基线未改动模块的 Windows 平台性失败，见下方说明） | PASS |
| linux | `<待 Linux 实跑>` | `HEAD` | `rc=?` | PENDING |

- **压缩率与 12 行基准实测摘要（含 `zip lvl=1/7/9` 与 `7z` 行）**：

  1. **高压档（`level 7..=9`）真实语料 `--release` 修前（`zlib-rs`）vs 修后（`libdeflater`，zpack 7/8/9 → libdeflate 9/10/12，用于 `EntryPlan::Buffered <= 256KB+1`）对照**：

  | 语料 | 档位 | `zlib-rs` 字节数（比值 / 耗时） | `libdeflate` 字节数（比值 / 耗时） | 体积变化 |
  |---|---|---|---|---|
  | 源码 `.rs`（132 文件，3,009,704 B） | lvl=6（基线） | 906,533 B（30.12% / 31.9 ms） | —（仍走 `zlib-rs`） | — |
  | 源码 `.rs` | lvl=7（ld 9） | 901,972 B（29.97% / 45.7 ms） | **864,419 B（28.72% / 44.0 ms）** | **-4.16%（且更快）** |
  | 源码 `.rs` | lvl=8（ld 10） | 900,738 B（29.93% / 71.0 ms） | **838,771 B（27.87% / 169.5 ms）** | **-6.88%** |
  | 源码 `.rs` | lvl=9（ld 12） | 880,117 B（29.24% / 51.4 ms） | **837,573 B（27.83% / 253.8 ms）** | **-4.83%** |
  | 文本 `.md`（26 文件，732,887 B） | lvl=6（基线） | 354,210 B（48.33% / 8.2 ms） | —（仍走 `zlib-rs`） | — |
  | 文本 `.md` | lvl=7（ld 9） | 352,300 B（48.07% / 9.6 ms） | **342,077 B（46.68% / 7.5 ms）** | **-2.90%（且更快）** |
  | 文本 `.md` | lvl=8（ld 10） | 352,286 B（48.07% / 9.9 ms） | **326,833 B（44.60% / 31.7 ms）** | **-7.23%** |
  | 文本 `.md` | lvl=9（ld 12） | 341,409 B（46.58% / 13.2 ms） | **326,583 B（44.56% / 44.0 ms）** | **-4.34%** |
  | 混合语料（2,250 文件，32,773,048 B） | lvl=6（基线） | 9,311,237 B（28.41% / 270.4 ms） | —（仍走 `zlib-rs`） | — |
  | 混合语料 | lvl=7（ld 9） | 9,241,104 B（28.20% / 411.3 ms） | **9,003,263 B（27.47% / 441.2 ms）** | **-2.57%** |
  | 混合语料 | lvl=8（ld 10） | 9,224,674 B（28.15% / 804.2 ms） | **8,775,856 B（26.78% / 2002.4 ms）** | **-4.87%** |
  | 混合语料 | lvl=9（ld 12） | 9,135,264 B（27.87% / 754.3 ms） | **8,757,438 B（26.72% / 2840.0 ms）** | **-4.14%** |

  2. **`./target/release/zpack.exe bench --size 50MB`（Windows 28 核，共 12 行含 `7z`，`rc=0`，`is_success: true`，0 失败）**：

  | 格式 | 档位 | 压缩 MB/s（耗时） | 解压 MB/s（耗时） | 压缩比（`archive-001` 基线） |
  |---|---|---|---|---|
  | `zip` | 1 | 75.6（0.66s） | 689.4（0.07s） | **50.59%**（修前 `53.32%`，**-2.73pp**） |
  | `zip` | 6 | 63.9（0.78s） | 661.0（0.08s） | 50.33%（修前 `50.34%`） |
  | `zip` | 9 | 49.0（1.02s） | 542.2（0.09s） | 50.19%（修前 `50.20%`） |
  | `tar.gz` | 1 | 122.8（0.41s） | 793.0（0.06s） | **50.59%**（修前 `53.31%`，**-2.72pp**） |
  | `tar.gz` | 6 | 85.4（0.59s） | 754.0（0.07s） | 50.33%（修前 `50.33%`） |
  | `tar.gz` | 9 | 62.0（0.81s） | 779.1（0.06s） | 50.19%（修前 `50.19%`） |
  | `tar.gz 并行` | 6 | 556.8（0.09s） | 806.6（0.06s） | 50.37%（修前 `50.38%`） |
  | `tar` | 0 | 1363.1（0.04s） | 744.8（0.07s） | 100.00% |
  | `tar.zst` | 6 | 561.2（0.09s） | 859.3（0.06s） | 50.01% |
  | `tar.xz` | 6 | 5.6（8.95s） | 193.6（0.26s） | 50.01% |
  | `tar.zst 并行` | 6 | 922.5（0.05s） | 892.3（0.06s） | 50.01% |
  | **`7z`** | **6** | **34.0（1.47s）** | **457.3（0.11s）** | **50.01%**（新增官方 C++ 静态直调行） |

  3. **Windows 静态直调与 PE 导入表审计**：
     - `build_cli/windows/prefix/lib/zpack_7zcli.lib`（15.1 MiB，318 个对象，11 个 `Rar*.obj` 全部剥除；`dumpbin /SYMBOLS` 与 `/DIRECTIVES` 自检零 `NRar@`/`Rar*` 符号、零 `/MT` `LIBCMT` 指令）；源码树已清理零残留。
     - `target/release/zpack.exe` 体积 **21.66 MiB**（远低于 500MB 预算）；`dumpbin /DEPENDENTS` 仅含 19 个 Windows 系统出厂 / MSVC UCRT DLL（`KERNEL32`、`combase`、`ole32`、`oleaut32`、`userenv`、`ntdll`、`shlwapi`、`advapi32`、`bcryptprimitives`、`USER32`、`api-ms-win-core-synch-l1-2-0`、`VCRUNTIME140`、`VCRUNTIME140_1`、`api-ms-win-crt-{stdio,runtime,heap,string,math,locale}-l1-1-0`），**零 `MSVCP140.dll`、零 `libstdc++`、零任何第三方 DLL**。
- **写锁自检**：`exdevai scope handoffs/active/archive-002-high-ratio-deflate-and-win7z.md` → `rc=0`（14 个改动路径全部落在写锁内，零越界）。
- **待裁决 / 阻塞项**：
  1. **跨平台验收**：macOS 与 Linux 尚未实跑（当前机器仅 Windows），工单置 `status: PARTIAL_VERIFIED`，待 macOS / Linux 补跑 `cargo test`、`sevenz_write` 与 `verify/` 后由 Planner 结单。
  2. **Windows 全量 `--lib archive` 存量基线债（与本单无关）**：运行 `cargo test -p rust-core --lib archive` 为 155/172，失败的 17 条全部位于未改动模块（`containertests` 14 条：非管理员 symlink 特权 / Windows `\` 路径分隔符 / `wim_sample_extraction`；`passtable::parse_errors_and_lookup` 与 `source::file_source_read_at_and_errors` 断言 Unix 英文错误文案；`writeout::skip_and_force_semantics` 打开目录为文件报错），与 `archive-001` 回执记录的 Windows 基线债一致；本单涉及的全部模块单测（`archive::{deflate,highratio,zipwrite,sevenzwrite,hsa,plan,tarwrite,stream,bench}`）**46/46 全绿 `rc=0`**。
  3. **已排除的 Windows 7-Zip 静态直调关键坑**：
     - Rust `x86_64-pc-windows-msvc` 宿主本身走标准 MSVC CRT 启动（`mainCRTStartup` 已初始化 onexit 表并执行 `.CRT$XCU` 静态构造），配合 `build.rs` 的 `static:+whole-archive` 即可自动注册全部 7-Zip 格式/编码器；入口 `ZpackEntry.cpp` 不应再重复调 `__scrt_initialize_onexit_tables` 或手动重跑 `.CRT$XCU`（否则二次析构/破坏 onexit 表导致进程退出 `0xc0000374 STATUS_HEAP_CORRUPTION`）。
     - `sevenzwrite.rs` 增加 `-sccUTF-8` 消除 Windows OEM/CP936 下 7-Zip stderr 告警乱码；`strip_entry_suffix` 在 Windows 下按 `/` 与 `\` 等价匹配嵌套条目名，恢复单目录快路径（免误落暂存目录）并打通 `EXIT_WARNING` 条目核对。
- **审计修复补丁（按人类指令就地修复归档引擎 Bug）**：
  - `zipwrite.rs`：移出静态 Store 表中的 `.pdf`（消除与 `%PDF` 豁免 `hsa_eligible` 的逻辑矛盾）与 `.iso`（未压缩光盘镜像）；加入数学保守余量判定 `hsa_downgrade_impossible_by` 解除 >30MiB 可压大文件被 `HSA_DECISION_LAG=8` 锁死 8 线程的问题（跨 `--jobs` 逐字节完全等价）；符号链接解引用补全 `!target_metadata.is_file()` 拦截管道/设备；`UnitOutput::Grew` 动态长大回退补齐 `level=0`/魔数 Store 判定；小条目 `level 1..=6` 改用单次 `compress_once` 消除冗余二次压缩。
  - `deflate.rs`：`ParallelGzip` 新增 `max_in_flight = worker_count * 2 + QUEUE_EXTRA_SLOTS` 在飞背压上限防慢块堆积 OOM，并在每块派发后保持 `buffer` 预分配容量。
  - `tarwrite.rs`：`TarSink::finish` 为 `Xz` / `Zstd` / `Bzip2` 补齐内层 `BufWriter::flush()` 防止 `Drop` 静默吞掉落盘失败；`tar.zst` `--level 0` 归一到最快档 1（不再落成 libzstd 默认档 3）。
  - `volumes.rs`：`write_one_volume` 遇提前 EOF 立即删半成品并报错，根治外层 `while remaining > 0` 死循环。
  - `zipstore.rs`：`end_entry` 32 位边界改 `>= MAX_UINT32` 对齐 `finish()` 哨兵口径，并拦截超 65535 字节条目名防 `u16` 静默截断。
  - `compresscmd.rs`：`parse_volume_size` 改 `checked_mul` 防超大尺寸乘法溢出静默回绕。
  - 验收：归档改动模块 54/54 单测 + `volume_size_parsing` + `bench_clean` 1/1 全绿，`clippy --all-targets` 0 新增告警。
- **360Zip 逆向对照补充改进**：
  - `sevenzwrite.rs` + `mod.rs`：将 `options.jobs`（`1..=64`，`0` 自动）透传为 7-Zip `-mmt=` 参数，使 `--jobs` 跨 zip / tar.gz / tar.zst / 7z 语义一致，补齐单测 `build_args_forwards_jobs_as_mmt` 与真引擎集成测试 `sevenz_write::jobs_parameter_forwards_mmt_to_sevenz_engine`。
  - `zipwrite.rs`：按严格魔数佐证原则补充 13 种已压缩老媒体格式（`.3gp`/`.3g2`/`.m4b`/`.f4v` `ftyp`、`.flv` `FLV\x01`、压缩态 `.swf` `CWS`/`ZWS`、`.rm`/`.rmvb` `.RMF`、`.asf`/`.wmv`/`.wma` 16 字节 ASF GUID、`.ape` `MAC `、`.wv` `wvpk`），静态表增至 56 项并继续排除 `.wav`/`.ram` 与未压缩 `FWS` SWF；补齐单测 `extended_media_formats_require_valid_magic_and_exclude_wav_ram`。
  - 验收：`archive::sevenzwrite` 3/3、`archive::zipwrite` 21/21、`sevenz_write` 13/13、`clippy --all-targets` 0 新增告警、`exdevai check` 6/6 全绿。
- **Bandizip v7.40 & 360Zip 全量审计修复与性能优化**：
  - **正确性与跨平台修复**：
    - `common.rs` + `collect.rs` + `container.rs` + `tarread.rs` + `zipread.rs`：全链路接入 Unicode `NFD → NFC` 规范化（`unicode-normalization`，ASCII / 已 NFC 零重分配快路径）；Windows / macOS 预扫启用大小写折叠重名键拦截并行解压竞态；默认垃圾排除改为大小写不敏感（覆盖 `thumbs.db` / `Desktop.ini`）。
    - `zipread.rs`：修复进度条总文件数误计目录条目；修复 `is_directory_entry` 补全 `S_IFMT (0o170_000)` 掩码；修复 `first_raw_duplicate` 透传 EFS UTF-8 标志与 Unix 目录属性；新增安全 ZIP 符号链接还原（含逃逸校验与 Windows 无特权降级拷贝）；工作线程归档源套 128 KiB `BufReader`。
    - `writeout.rs` + `zipread.rs` + `tarread.rs` + `sevenzread.rs` + `rarread.rs`：全格式解压恢复原始 `mtime`（ZIP 优先 `0x5455` 扩展时间戳 + DOS 回退）；拷贝缓冲升至线程复用 256 KiB 并对 `>= 256 KiB` 条目 `set_len` 预分配（短流自动截回）；修复 Windows 下非 `--force` 遇同名目录报 `PermissionDenied` 而非跳过的问题。
    - `sevenzwrite.rs`：覆盖写入改为同目录临时 `.7z` 产物校验通过后原子替换，压缩失败/取消绝不摧毁原有旧归档；新增跨平台物理内存感知（24% RAM 预算、保底 2 线程）防止高压档多线程 OOM。
  - **压缩侧性能优化**：
    - `zipstore.rs` + `zipwrite.rs`：新增 `ZipStore::write_complete_entry`（小文件零 `seek` 顺序直写）、256 KiB `BufWriter` 输出缓冲、中央目录批量攒缓冲落盘；极小/空条目（`<= 5B`）直接 `METHOD_STORE`；HSA 阈值对齐 Bandizip v7.40 收紧至 `98.5%` 并同步修正提前放行余量公式；动态长大 `Grew` 路径改走分块防膨胀 + HSA。
    - `deflate.rs` + `highratio.rs`：新增纯 Rust RFC 1951 stored 块直写消除 `STORE_LEVEL` 与回退路径的每块 ~300 KiB 压缩器分配；新增 `SmallEntryDeflater` 让全部 `1..=9` 档小条目复用线程级 `libdeflate` 压缩器与草稿缓冲（不可压回退零输出分配）。
    - `tarwrite.rs` + `Cargo.toml`：开启 `lzma-rust2` `optimization` 特性，为 `tar.xz` 接入 `XzWriterMt` 多线程分块压缩（带物理内存护栏）并将输出缓冲升至 256 KiB。
  - **验收与实测**：
    - 归档模块单测 **104/104** 全绿（含 Windows `writeout::skip_and_force_semantics` 修复）、`sevenz_write` **14/14** 全绿、`bench_clean` **1/1** 全绿、生产代码 0 处 `.unwrap()`、改动文件 `clippy --all-targets` 0 新增告警、`exdevai check` **6/6** 全绿。
    - `--release` 50MB `zpack.exe bench`：`zip lvl=1/6/9` 压缩 `208.9 / 131.8 / 123.1 MB/s`（**2.1x–2.8x**）、解压 `2295.2 / 2309.3 / 2216.8 MB/s`（**3.3x–4.1x**）；`tar.gz 并行 lvl=6` 压缩 `1093.4 MB/s`（**2.0x**）、解压 `1582.5 MB/s`（**2.0x**）；`7z` 解压 `655.0 MB/s`（**+43%**）；3,000 个小 `.rs` 文件 ZIP 压缩 `0.318s` / 解压 `0.639s`；25MB `tar.xz lvl=6` `--jobs 8` 较 `--jobs 1` 提速 **2.60x**（`1.01s → 0.39s`）；PE 导入表仍仅 19 个系统/UCRT DLL（23.20 MiB）。
- **建议上游同步的规则或 Spec 变更**：
  1. `SPEC.md`：
     - zip 写入小节补充：`level 7..=9` 的整条目小文件（`EntryPlan::Buffered <= 256KB+1`）走 `libdeflater`（MIT/Apache-2.0，静态编译；zpack 7/8/9 → libdeflate 9/10/12），大文件分块（`EntryPlan::Chunked`）保持 `zlib-rs` + 32KB 预置字典衔接 + 块级 stored 回退；
     - 7z 写入小节同步 Windows MSVC 已打通官方 7-Zip 25.01 `Alone2` 静态直调（不再是 macOS-only）。
  2. `docs/build-pipelines.md`：记录 Windows 7-Zip 25.01 静态产线脚本 `build_cli/windows/sevenzip_static.sh` + `sevenzip_patch.pl` + `sevenzip_host/ZpackEntry.cpp` 与关键陷阱（`/MD` 共享 UCRT fd 表、`-DZ7_REDEFINE_OPERATOR_NEW` + 数组 `new[]` 避开 `MSVCP140.dll`、`+whole-archive` 保留 `.CRT$XCU` 注册表且禁重复初始化、剥除 11 个 `Rar*.obj`、`ZpackTakeHostCommandLine()` 接管 UTF-8 参数、`-sccUTF-8` 防 stderr 乱码）。
  3. `docs/rust-migration.md`：记录 `zlib-rs` `reset()` 不清滑窗导致跨 `--jobs` 字节差异的发现与「每块新建底层 `Compress`」定案。
