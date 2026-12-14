# zpack 构建、验收与跨平台静态产线全记录

> 从根 `AGENTS.md` 无损拆出；改产线、调 ffmpeg / office_oxide / 7z 静态链或跨平台构建前必读。

## 构建与验收

```bash
go build -ldflags "-s -w -X main.version=$(git rev-parse --short HEAD)" -o bin/zpack ./cmd/zpack
CGO_ENABLED=0 GOOS=windows GOARCH=amd64 go build -ldflags "-s -w" -o bin/zpack.exe ./cmd/zpack   # 交叉编译

go test ./...          # 单测（表驱动；纯逻辑函数才测，run* 函数直接 os.Exit 不测）
go vet ./...           # + GOOS=windows / GOOS=linux go vet ./... 三平台编译验证
bash build_cli/mac/build.sh   # mac 完整版产线：自动触发 ffmpeg_static.sh（首次源码级全静态 ~25 分钟，prefix 幂等）→ 静态链接 go build（ffmpeg CLI 对象进程内直调，~48MB 单文件）→ 校验零 brew 动态依赖
go run ./scripts/genenv       # realEnvTest 真实体感数据一键生成（≈3.4GB 算法生成可复现；--fast/--full/--clean；见 scripts/genenv/README.md——门禁测确定性小样本，realEnvTest 测进度条/媒体/加密分卷的真实体感；目录 gitignore 不入库）
bash verify/verify.sh        # 行为门禁：只测 bin/zpack（纯 Go 产物），确定性输出全字节比对（预期 386/386，2026-12-10 实测：解压失败不留空目录 3 条、crypto 输出即输入 5 条）
bash verify/verify-media.sh  # 媒体门禁：需产线完整版 bin/zpack（327 用例：转码矩阵/压缩公式/源已达标与预设换码/无损音频压不动/几何变换/bake/剪辑类六命令/取消/HDR/EXIF/audio/ffmpeg 直调/HEIC/AVIF/JXL/图片长尾/office 转换与引擎优先级），夹具用系统 ffmpeg 生成。
                              # 2026-12-10 起字幕一节断言的是 Rust 的行为（文本字幕转 mov_text 保轨），剪辑类与 office 两节也是照 Rust 写的——
                              # 拿 Go 二进制跑是 227 / 327——挂的 100 条正是字幕、剪辑类、取消、图片长尾、office 与引擎小修三（源已达标 / 无损音频）这几节，属预期（媒体门禁以 ZPACK_BIN=target/debug/zpack ZPACK_GO_FALLBACK=bin/zpack 为准）
bash verify/verify-image.sh  # 图片门禁（124 用例：格式互转/物理尺寸/变换 ffmpeg 像素级交叉/merge/EXIF 定向/尺寸上限）。以 ZPACK_BIN 指向 Rust CLI 为准：尺寸上限一节的 11 条是 Rust 才有的行为，拿 Go 二进制跑会红
```

### 双层开发节奏（cgo 早已按 build tag 分层——纯功能开发用纯循环）

> **产物定案（2026-11-22 用户拍板：无「纯 Go 心结」，一切以功能好用为基础）**：
> `bin/zpack` 与装机产物**恒为完整版**（`build_cli` 产线 CGO 构建——media/audio/HDR/HEIC/ffmpeg 直调全可用）；
> 纯 Go 构建只是**开发期快速编译循环**的工具，不得作为交付/装机产物（纯 Go 下 media 族报「需完整版」——用户会当场撞墙）。
> 每轮改动收尾时若动过引擎代码：跑产线重铸 bin/zpack + 刷新两装机位——**用 `ui/right-click/macos/refresh-engine.sh`**（拷进 /Applications/zpack.app 与 zpack Finder Menu.app 各自 Resources/zpack 并重签）。**禁止手工 cp**：两个包都是已签名的，原地换文件封印即失效；Finder 宿主封印一坏系统就弃用真身、右键退回别处注册的旧副本（2026-11-23「右键图标又没了」即此因）。

**纯 Go 循环（开发期快速编译——pdf/hash/压缩/图片标准格式等纯功能的日常迭代）**：
```bash
CGO_ENABLED=0 go build -o bin/zpack-dev ./cmd/zpack   # 热缓存 ~1s / 冷 ~10s
CGO_ENABLED=0 go test ./...                            # ~4s
bin/zpack-dev <命令>                                   # media/HDR/HEIC/ffmpeg 走 stub 报「需完整版」
```
**完整循环（media/audio/HDR/ffmpeg 直调开发时）**：`export PKG_CONFIG_PATH=build_cli/mac/prefix/lib/pkgconfig` 后 cgo 构建即可（`internal/ffmpegcli/libs/` 已包内自含，无需产线环境变量）；发布产物走 `build_cli/mac/build.sh`。
**新功能家族的落位惯例**（如 pdf）：顶层包 `pdf/`（纯 Go，同 `image/` 惯例：引擎纯函数+文件，CLI 面 `cli/pdf.go`，**门禁进 `verify/verify.sh`**——纯构建可跑，反馈秒级）；仅当真的要碰 ffmpeg/libav 才进 cgo 层。**注意**：`build_cli/mac/build.sh` 会 `go clean -cache`——跑完产线后 cgo 冷构建要等一会，属预期。

### mac 静态产线全记录（build_cli/mac，2026-11-08）

**流程**：`bash build_cli/mac/build.sh` → 缺产物自动触发 `ffmpeg_static.sh`（源码级全静态，首次 ~25 分钟，`prefix/` 幂等复用跳过）→ `go clean -cache` 后静态链接构建 → 断言 `otool -L` 零 brew 动态依赖。产物 `bin/zpack` ~48MB，动态依赖仅系统出厂库——**单文件裸机可跑**。`src/` 与 `prefix/` 不入 git（.gitignore），换机重跑产线即复现。

**配料表**（版本钉死）：libjxl v0.11.1（**SKCMS 后端**）/ libaom v3.11 / x264（videolan git）/ x265（**Bitbucket `multicoreware/x265_git`**——code.videolan.org 镜像要认证）/ lame 3.100（sourceforge tarball）/ opus v1.5.2 / libvpx v1.15 / FFmpeg **n9.0**（2026-11-09 用户定案 8.1.2→9.0 与 Windows 产线对齐；mac 侧脚本已改、**产线待复跑重验**）。ffmpeg configure 关键旗标：`--enable-gpl --enable-libx264 --enable-libx265 --enable-libmp3lame --enable-libopus --enable-libvpx --enable-libjxl --enable-libaom --enable-videotoolbox --disable-ffplay --disable-xlib --disable-libxcb`。GPL 库（x264/x265）入列=产物承担 GPL 义务；LGPL 退路=去掉二者（VideoToolbox 仍可 h264/hevc 硬编）。

**ffmpeg CLI 进程内直调（零释放定案原理，2026-11-09 用户定案记录）**：

- **旧方案为何退役（用户明确厌恶）**：把完整 ffmpeg.exe 二进制（35MB）嵌入 zpack，`zpack ffmpeg` 运行时先**释放成临时文件**再起子进程执行——四宗罪：污染磁盘（临时目录留垃圾、清理失败残留）、**杀毒软件高概率误报**（运行时释放可执行文件是病毒典型行为）、并发冲突（多实例抢同一释放路径要加锁）、慢（每写 35MB + 起进程开销）。go:embed 嵌入/尾注附二进制两版均已退役。
- **现方案原理**：编译期把 ffmpeg CLI 当普通库链入——`fftools/ffmpeg.c` 重编译后**符号改名**（mac：`-Dmain=zpack_ffmpeg_cli_main` 编译宏；Windows：`objcopy --redefine-sym` 目标文件层改名——`-Dmain` 被 ffmpeg 的 `_WIN32` 分支 `#undef main` 取消，见 Windows 陷阱 #15/#16），连同 fftools 全对象打包 `libzpack_ffmpeg_cli.a`（~0.5MB），与 libav 全家静态链进 zpack.exe 本体。**ffmpeg 的 main 就是我们进程里的一个普通 C 函数**。
- **运行时形态**：`zpack ffmpeg <参数>` = Go 侧构造 argc/argv → 调用 `C.zpack_ffmpeg_cli_main(argc, argv)`（`internal/ffmpegcli/cli_cgo.go`）——**零文件释放、零子进程、零缓存目录**；main 结尾 `exit()` 终结进程，退出码/stdio 全 ffmpeg 原生语义（契约唯一例外）。Windows 侧 argv 须堵 `prepare_app_arguments` 的 `GetCommandLineW()` 重取（陷阱 #17），否则 ffmpeg 拿到宿主命令行。
- **运行时零释放已实测验证**（2026-11-09 Windows）：x264/x265 转码 + media info + hash 全轮跑完，临时目录与 CWD 新增文件恰等于产出物本身；转码进行中系统无 ffmpeg 子进程。
- 产线拷入 `internal/ffmpegcli/libs/`（`#cgo LDFLAGS -L${SRCDIR}/libs`——**裸 `go test`/`go build` 不依赖产线环境变量**）。
- **ffprobe 对象库与 Rust 直链（2026-12-10）**：`ffmpeg_static.sh` 末尾调 `build_cli/mac/ffprobe_static.sh` 铸 `libzpack_ffprobe_cli.a`（ffprobe 自成一套的私有副本，见陷阱 #38；同一处原先把 ffmpeg CLI 归档拷到 `build_cli/mac/internal/…`、到不了包目录，已改成仓库路径）。Rust 版（`rust-core/build.rs`）直接链接这两份对象库与产线前缀里的静态 libav 家族（模块表与 go-astiav 的 `#cgo pkg-config` 同一份），动态依赖只剩系统框架与出厂 dylib。本机产线前缀仍是 n8.1.2（脚本 2026-11-09 已改 n9.0、**产线未复跑**），Go 完整版与 Rust 版链的是同一份库。

**陷阱清单（全部实际踩过；改产线/调 ffmpeg 集成前先读）**：

1. **configure 找不到自建库**：ffmpeg 探测第三方全靠 pkg-config——`export PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig"` 必须在 `./configure` 前设置
2. **libjxl 0.11.1 .pc 静态闭包缺陷**：`libjxl.pc` 缺 `-lbrotlicommon`（brotlidec 依赖它）、`libjxl_threads.pc` 闭包全缺——产线 sed 补齐，否则 configure 探测必挂
3. **libjxl 默认 lcms 后端是坑**：lcms submodule 编了不装静态库 → `libjxl_cms.a` 悬 lcms 符号链接失败；`-DJPEGXL_ENABLE_SKCMS=ON` 换自含后端
4. **x265 cmake 不装 pc 文件**（模板 `x265.pc.in` 未处理）：手写一份，依赖闭包（`-lc++ -lpthread -lm`）必须写进 `Libs:` 行——configure 探测期**不读** `Libs.private`
5. **空文件陷阱**：`set -u` 中断的 heredoc 会留下 0 字节 pc 文件，幂等守卫用 `-s`（非空）而非 `-f`（存在），否则永久跳过重写
6. **X11/xcb 自动探测**：ffmpeg configure 在 mac 上会探测到 brew 的 X11 把动态依赖带进静态链接——`--disable-xlib --disable-libxcb`；ffplay 依赖 SDL2（静态不可得）`--disable-ffplay`
7. **cgo 构建缓存吃掉环境切换**：pkg-config 结果进 Go 构建缓存且不随环境变量失效——切换静态前缀后必须 `go clean -cache`，否则仍链 brew dylib
8. **fftools 8.x 对象散布子目录**（`graph/`、`textformat/`）：ar 清单用 `fftools/*.o fftools/*/*.o` glob + 排除法；排除模式必须锚定 `/(ffmpeg|ffprobe|ffplay)\.o$`——`grep -v "ffmpeg.o"` 的正则点号会误吞 `ffmpeg_opt.o`
9. **C argv 惯例**：argv[0]=程序名占位（ffmpeg 的 usage/报错引用它）、argc 含程序名、末位 NULL——传错 ffmpeg 视为零参数只打 usage
10. **cgo 下 C `exit()` 不 flush stdio**：终端正常、管道/重定向丢输出——调用 main 前 `setvbuf(stdout, NULL, _IOLBF, 0)` 钉行缓冲
11. **ffmpeg main 失败路径会返回负值**（非 exit）：与 stub 语义冲突过——`ffmpegcli.Available()` 探针分流；负值=真实失败码照传 `os.Exit`
12. **astiav `ImageBufferSize/ImageCopyToBuffer` align 必须 ≥1**：传 0 → EINVAL → size 0 → 空切片 panic（`b[0]` 越界）
13. **sws 像素比对的参照选择**：sws 缺省 FAST_BILINEAR、ffmpeg CLI 缺省 Bicubic（色度边缘分歧）；rgb24 CLI 路径自带 dithering——逐位等价的正确参照是 `rgba64le` 低字节
14. **解码循环**：单包直收对 libjxl 不够（首包不吐帧 EAGAIN）——收帧-读包循环 + `SendPacket(nil)` EOF 冲洗；帧跨函数传递用 `Ref()` 克隆（内部帧 free 后调用方仍有效）
15–36 在下面的 Windows 清单里（编号全局连续）；下面四条是 2026-12-10 Rust 直链两份 CLI 对象库时踩到的，记在 mac 清单末尾、编号续 #36：
37. **Rust 直链静态库族漏了 libavdevice**：ffmpeg CLI 引用它（`-devices` / `-sources` / `-sinks`），而 `pkg-config --libs libavfilter` 的闭包不带它——Go 侧没暴露是因为 go-astiav 的 `#cgo pkg-config` 模块表里写了 `libavdevice`。链接报一串 `avdevice_*` 未定义；补上它还要补 AVFoundation / Foundation / CoreAudio / CoreGraphics 四个框架（各包 .pc 的 Requires 链取并集，别只看 libavcodec 那一份）。
38. **两个 CLI 对象库同进一个二进制 = 同名定义，且 Rust 链接静默放过**：fftools 的每个工具自带一份 `program_name` / `program_birth_year` / `show_help_default`（各自的 main 文件定义、共享的 opt_common.c 引用）。**rustc 在 mac 上恒带 `-Wl,-dead_strip`，Apple ld 在这个旗标下把归档成员间的重复定义降级成「警告 + 退出码 0」**（不带它是硬错误）——链接「成功」，`ffprobe -version` 打出的却是「ffmpeg version」。治本：ffprobe 自成一套（`build_cli/mac/ffprobe_static.sh`，`ffmpeg_static.sh` 末尾自动调）——它引用到的 fftools 对象按依赖闭包各编一份私有副本、外部符号全部加前缀；mac 没有 objcopy（Xcode 工具链不带），改名走 `-include` 一个生成的宏头（与 `-Dmain=` 同一个手法）。闭包是算出来的（n8.1.2 = ffprobe + cmdutils + opt_common + textformat 的 11 个，与 n9.0 的 fftools Makefile 给 ffprobe 列的对象一致——只看 `fftools/*.o` 会漏子目录）；走查规则是「私有集合里已有定义者就算解析掉」，否则会顺着 `show_help_default` 把 ffmpeg 整套转码引擎拉进来。收尾三条自检，不过就退出非 0：nm 比两份归档没有同名外部定义 / ffprobe 这一套不欠 ffmpeg 归档的符号 / 一个 C 程序交替直调两个 main，看横幅年份（ffmpeg 2000 / ffprobe 2007）与用法文本。
39. **官方 CLI 的 main 一个进程只能调一次**（2026-12-10 实测，n8.1.2，独立的 C 程序复现；读了 n9.0 的上游源码——清理函数同样不归零计数、`do_show_*` 仍是文件级静态量，未实跑）：`ffmpeg_cleanup` 释放 output_files / input_files / filtergraphs / decoders 这几个全局数组但不把计数归零——真转码之后再调一次（哪怕只是 `-version`），清理里 `of_free(&output_files[i])` 解引用空指针（SIGSEGV）；ffprobe 的 `do_show_*` 是静态全局量，第二次调用会带上第一次的 `-show_entries` 选项。所以进程内直调只给 `zpack ffmpeg` 透传用（调完进程即退，Go 与 Rust 都是）；Rust 媒体引擎每次调用起一个子进程（本可执行文件 + 内部命令 `zpack __ffmpeg` / `__ffprobe`：不在帮助里、不打开始日志、原生语义照旧；Windows 没有 fork，「拉起自己」两个平台同一个机制；单文件不变，不释放任何文件）。另：libavutil 的日志回调 / 级别 / 标志是进程级全局量——`-version` / `-h` 把回调换成只写 stdout 的 `log_callback_help` 且不还原，之后另一个工具的日志（连 debug 级）全从 stdout 漏出来，调用前要复位。
40. **产线脚本的两个 shell 坑**：①mac 的 `bash` 是 3.2——C.UTF-8 下 `$var` 后面紧跟全角标点会把多字节字符吞进变量名（报 `unbound variable`），变量名后面紧跟非 ASCII 一律写 `${var}`；②`set -o pipefail` 下管道下游的 `grep -q` / `head` 找到就退，上游 awk 吃 SIGPIPE 被记成失败（自检脚本因此误报）——先落文件再查。
41. **FFmpeg 9.0 `-noautorotate` 重编码会透传输入 `Display Matrix`（2026-12-14 升 `n9.0` 实测踩坑）**：mac 产线已正式切至 `n9.0`（`ffprobe_static.sh` 私有闭包自动扩为 13 个对象、三条自检全过）。FFmpeg 9.0 改进了帧侧数据传播——当手动传 `-noautorotate` 并用 `transpose` 烤实旋转时，FFmpeg 9.0 会把输入流的 `Display Matrix` 侧数据原样带到输出流与每一帧上，导致烤实后的视频被播放器二次旋转、`verify-media.sh` 8 条矩阵/宽高断言全部失败。治本：在 `rust-core/src/media/ffmpeg.rs` 的 `build_args` 中，当源带非零旋转且视频走重编码（`StreamAction::Encode`）且未显式写新矩阵时，在 `-i` 前补 `-display_rotation 0` 清除输入矩阵（直拷 `remux` 不加，原样保矩阵）；修复后媒体门禁 327/327 全绿。

**office_oxide 静态产线（2026-11-08）**：`build_cli/mac/office_static.sh`——v0.1.16 @ cargo（需 brew rust），crate-type 自带 staticlib → `office/libs/liboffice_oxide.a`（44MB，链接按需取件实际增重 ~12MB）+ 头文件；**克隆后必须清除 examples/cmd 与游离 *.go**（污染宿主模块 `go build ./...` 包图——踩过）。作者 Yury F.（pdf_oxide 1179⭐ 同作者）；许可 MIT/Apache-2.0。手搓 cgo 薄壳（SRCDIR libs 模式，同 ffmpegcli），不用其官方 Go 包（env-var 链接不满足裸构建自含）。构建产线入口 `build.sh` 已串接（office/libs 缺失自动触发）。

**7z 写入直调引擎（2026-11-22 用户拍板「全量接入官方 C」）**：`build_cli/mac/sevenzip_static.sh`——ip7z/7zip tag 25.01 Alone2 bundle（全格式读+写引擎）铸 `internal/sevenzipcli/libs/libzpack_7zcli.a`（~3.7MB，311 对象）；许可=7-Zip LGPL + unRAR 特许（**Rar*.o 归档阶段剥除，unRAR 限制代码不入产物**）。直调形态同 ffmpeg（main 改名 `extern "C" zpack_7z_main` 进程内调用），差异=**7z 不 exit 正常返回退出码**。接线：`core/sevenz.go` sevenzCompress（@listfile+`-scsUTF-8 -spd` 清单进名、快路径 chdir 基目录保树/staging 硬链接克隆兜底、chdir 全程 mutex、已存在先删、退出码 ≥2=错误 1=警告容忍、分卷走通用切分器）；`.7z` 经 DetectWriteFormat 进 compress。**产线四坑**：①注册靠静态 ctor——普通 .a 按需拉取拉不到注册对象（E_NOTIMPL），`ld -r` 全对象合并单一可重定位对象再 ar 单成员归档（=whole-archive 语义；cgo 拒绝带路径的 -Wl,-force_load）；②DISABLE_RAR 只被 Format7zF 的 Arc_gcc.mak 认，Alone2+cmpl_*.mak 无视；③USE_ASM=1 撞 `and` 宏 × -Wc++-keyword（clang 把 .S 当 C++）+ var_*.mak 的 -Weverything 撞 C 代码——`USE_ASM= CFLAGS_WARN="-Wno-everything"` 双覆盖；④main 改名后可执行链接必败（预期，只要 .o）。已知限制：`--jobs`/`--password-table`/注释对 7z 忽略（logf 提示）；Windows 产线待铺（M2）。互操作：homebrew 7zz 26.05 交叉读 ✓；自家 extract（bodgit）连 mhe 加密头都解 ✓。

**✅ Windows 首实测（2026-11-08，Win11 26200 x64 + Git Bash + Go 1.27.3 windows/amd64）**：纯 Go 构建通过（`CGO_ENABLED=0 go build` → 16.99MB/-s -w）；`go vet` 三平台（windows/linux/darwin）全过；`go test ./...` 全绿。**修复 7 个 Windows 特有潜伏 bug（mac 上全部无症状）**：
1. **tar 读侧句柄泄漏**（`core/tar.go` openTarStream）：底层流开了只关解压层不关本体——Windows 删被占文件失败暴露（TempDir 清理报「being used by another process」）；closeChain 链式关闭（解压层→底层流）。
2. **分卷创建「先删后关」**（`core/core.go` splitArchiveIntoVolumes）：`defer Close` 要到 return 后才执行，删原档时句柄还开着 → Windows 拒删；显式先 Close 再 Remove。教训同上——**Windows 上「关闭先于删除」是硬约束，defer 顺序不算数**。
3. **cli 手拼绝对路径**（`cli/list.go` absPath）：手写 `cwd+"/"+p` 且以「`/` 开头」判绝对——Windows 上 `C:/...` 盘符路径被当相对拼到 CWD 后；改用 `filepath.Abs`。教训：**Go 的 `path/filepath` 就是 os.path 等价物，手拼路径 = 平台 bug 温床**；条目名/glob 匹配这类「逻辑路径」场景用 `path`（恒 `/`），文件系统场景用 `filepath`。
4. **office COM 未钉线程**（`office/engine_windows.go`）：COM apartment 初始化是每 OS 线程的，goroutine 被调度器迁线程后报「尚未调用 CoInitialize」；withCOMSession：LockOSThread + CoInitializeEx + 配对 CoUninitialize（三路 COM 全包）。
5. **LibreOffice 隔离 profile 畸形 URI**（`office/engines.go`）：手拼 `file://C:\...`（反斜杠）→ profile 初始化失败（libpng Write Error / 弹「bootstrap.ini 已损坏」窗）；经 `url.URL{Scheme:"file", Path:...}` 构造（卷符路径补前导 `/` 成 `file:///C:/...`，自动转义）。
6. **glob 语义跨平台漂移**（`internal/cmdutil/glob.go` + `core/zpackignore.go`）：`filepath.Match` 的 `*` 按平台分隔符避让——Windows 上避开 `\` 不避开 `/`，`dist/*` 误匹配 `dist/sub/output.js`（.zpackignore/--exclude 语义漂移）；统一 `path.Match` + 入参 ToSlash。
7. **tar 符号链接无特权整体失败**：Windows 未开开发者模式时 `os.Symlink` 返回 ERROR_PRIVILEGE_NOT_HELD(1314) → 整包解压失败；降级为拷贝归档内目标成员（bsdtar 同款）+ 前向引用待办补拷 + stderr 日志；附带 `entryName` 收集时 ToSlash 归一（条目名恒 `/` 风格不变量，`core/common.go`）。

**office 三引擎 Windows 全通**（此前②全部盲写）：`--try-msoffice`（Word.Application COM）✓ / `--try-wps`（KWPS.Application，**首启冷启动 >180s 属预期，二次秒级**）✓ / `--try-libreoffice`（隔离 profile 修复后）✓——.doc→.docx 三引擎产物均正常；**Excel 族也已实测**（Excel.Application + KET.Application，.xls→.xlsx ✓，产物经 soffice 回读 csv 数据完整；顺手修复第 8 个 bug：外部引擎层 `target_format` 写死 "docx"——改按输出扩展名推导）。**门禁**：verify.sh 在 Git Bash 可跑（需 stat shim：`stat -f%z`→`stat -c%s` 转发脚本置 PATH 前；shasum/unzip Git Bash 自带）；修复后剩余 6 具名失败均为**脚本坐标系噪音**（python3/perl 以 `/tmp` 坐标写文件 vs MSYS 给 exe 的参数转成 `C:/Users/.../Temp`——两套坐标系错位；crypto 全链路与 hash --check 在 Windows 坐标下手动验证全正常），非产品 bug。verify-image.sh 需系统 ffmpeg 造夹具（实测机未装 → 不可跑；image 家族 convert/rotate/compress/merge/info 用 Go 标准库造夹具手动冒烟全过）。**平台差异备忘**：Git Bash 的 MSYS 参数路径自动转换（`/tmp/x`→`C:/Users/.../Temp/x`，`MSYS_NO_PATHCONV=1` 关闭）；`gofmt -l` 在 autocrlf checkout 下全量误报 CRLF；win exe 依赖仍仅系统出厂 DLL。

**仍未实测**：①office COM 的 PowerPoint.Application/KWPP.Application 路径（与 Word/Excel 同构、共用钉线程修复，逻辑未跑——实测机无 .ppt 夹具来源）；②macOS --try-msoffice AppleScript 路径（开发机无 Word）。

### Windows 完整版产线全记录（build_cli/windows，2026-11-09 首跑贯通；同日配料对齐 mac 定案）

**✅ 已全线跑通且与 mac 配料对齐（2026-11-22 实测机三跑真贯通）**（编码器全家完整版 **82MB**：x264/x265/vpx8/9/aom/jxl/mp3lame/opus + ffmpeg 直调/media/audio/HDR/office 内置全开；import 表仅系统出厂 DLL；实机冒烟：x264 实转码、media info 探测+建议、media compress 公式压缩、libjxl 编码、ffmpeg 直调 -version、crypto password 全过）。**架构定案：Windows 走本机原生 MinGW 产线（MSYS2/UCRT64 gcc），zig cc 交叉路线退役**。**零解压残留（2026-11-09 用户定案）**：与 mac 的常驻 `src/` 源码树不同——所有 clone/解压/构建树在 `mktemp` 临时目录、`trap` 退出即清（`KEEP_WORK=1` 保留调试现场）；仓库常驻仅三脚本 + prefix 缓存（.gitignore）；prefix 幂等（产物在则整块跳过，重跑零下载零解压）。

**脚本三件**（`bash build_cli/windows/build.sh` 一条命令全流程，对齐 mac/build.sh 形态；子命令 `deps`/`build` 可单跑）：`build.sh`（总入口：工具链环境→deps→office→cgo 组装→DLL 白名单校验）/ `deps_static.sh`（编码器全家 + FFmpeg n9.0 + fftools 直调库 → prefix，`FORCE=1` 全量重建）/ `office_static.sh`（office_oxide v0.1.16，MSYS2 rust windows-gnu staticlib）。云端同构产线 `.github/workflows/build-windows.yml`（windows runner + msys2 action + prefix 缓存 + artifact——**用户 push 后生效**）。前置一次性：`pacman -S --needed git make perl diffutils mingw-w64-ucrt-x86_64-{toolchain,cmake,nasm,pkgconf,libiconv,rust}`。

**配料表（对齐 mac，版本钉死）**：libjxl v0.11.1（SKCMS）/ libaom v3.11.0 / x264（videolan git master）/ x265（**Bitbucket master + x265Version.txt 版本文件法**，4.1 线）/ lame 3.100（--disable-frontend）/ opus v1.5.2 / libvpx v1.15.0（x86_64-win64-gcc target）/ FFmpeg **n9.0** 官方 tarball + office_oxide v0.1.16。ffmpeg configure 关键旗标：`--target-os=mingw32 --disable-shared --enable-static --disable-ffplay --disable-xlib --disable-libxcb --enable-libjxl --enable-libaom --enable-gpl --enable-libx264 --enable-libx265 --enable-libmp3lame --enable-libopus --enable-libvpx --enable-iconv --extra-libs=-liconv`。VideoToolbox 是 mac 专属硬编（Windows 对应 d3d11va/dxva2 硬解默认内置，无对应旗标）。GPL 义务同 mac。

**陷阱清单（全部实际踩过；改产线/调 Windows 集成前先读，编号接 mac 清单）**：
15. **`-Dmain=` 改名在 Windows 失效**：fftools/cmdutils.h 在 `_WIN32` 分支 `#undef main`（防 SDL 覆盖的历史代码）把宏取消——mac 产线手法失效。
16. **C main 符号入链 = `fatal error: randinit twice` + 段错误**：曾试「原名 main 编入 + 转发包装」——MinGW CRT（crt2.o）捕获 main 在初始化路径调用，与 Go runtime 再入冲突。**治本：`objcopy --redefine-sym main=zpack_ffmpeg_cli_main` 目标文件层改名**（既绕 #undef 又消除 C main）。
17. **ffmpeg 在 _WIN32 无视传入 argv**：cmdutils.c 的 `prepare_app_arguments` 用 `GetCommandLineW()` 重取——直调拿到的是**宿主 zpack.exe 的命令行**，`zpack ffmpeg` 的 "ffmpeg" 子命令名被当位置参数（输出名变 "ffmpeg"）。产线 sed 删除两处调用（补丁幂等放 prepare 主体，勿放解压分支——嵌套事故时会被跳过）。
18. **GNU ld 静态库严格按序**：libavcodec 引用 libiconv 须在其后（mac ld64 两遍扫描无此问题）——`-liconv` 注入 libavcodec.pc 的 Libs 行；configure `--extra-libs` 只进 Libs.private 不生效。
19. **pkg-config 把 `-Wl,*` 重排到行尾**：Bstatic 包裹手法对 .pc 无效——MSYS2 运行库（z/bz2/lzma/iconv/stdc++/pthread）一律替换为 **.a 绝对路径**（`gcc -print-file-name=libXXX.a` 给路径；勿用 `-print-libgcc-file-name`——那是 gcc 私有目录）。winpthread 特殊：静态 libstdc++.a 自身引用 pthread_*，解铃须在其后——各包 #cgo 段顺序无法保证，用 `go build -ldflags '-extldflags "-Wl,-Bstatic -lpthread -Wl,-Bdynamic"'` 钉到链接行末尾。
20. **Rust staticlib 不自带链接指令**：liboffice_oxide.a 的 Rust std 要消费者补 `-lntdll -luserenv -lws2_32 -lbcrypt -lcrypt32`（Nt*/GetUserProfileDirectoryW 等）；`-ldl` 是 unix 概念，MinGW 无此库——office 链接旗标拆 `linkflags_windows.go`/`linkflags_other.go`。
21. **GNU sed BRE 的 `\(..\|..\)` 组合在 MSYS2 失配**：`\([ "]\|$\)` 写法静默不替换——拆成朴素两条（`s| -lz | path |g` + `s| -lz$| path|`）。
22. **MSYS2 产线环境变量全靠手工**：`bash -lc` 不继承 LocalAppData/APPDATA（go 找不到 GOCACHE/GOENV）——显式 export；GOPROXY 同理（proxy.golang.org 不可达）。
23. **网络**：ffmpeg.org/GitHub 直连龟速（~60KB/s），走本机代理 16s 下完 12MB tarball；tuna/ustc 无 ffmpeg releases 镜像。**代理按机器区分（2026-11-22 实测）**：mac 开发机=`http://127.0.0.1:7890`（7897 不通），Windows 实测机=`http://127.0.0.1:7897`——git 网络操作失败重试时先挂对端口号再裸连。
24. **目录被残留进程 CWD 占住删不掉**（Windows 特有，`Device or resource busy`）：rm 前确认无 shell 驻留；脚本兜底「内容并入 + dotfiles 单独 mv」（glob `*` 不含 dotfiles，rmdir 会因残留物失败）。
25. **pacman -Syu 会自杀**：升级 msys2-runtime/bash 时杀掉自身终端，后续安装静默丢失——先跑 -Syu（等它自杀）再单独跑 -S 包列表。
26. **prefix 缓存与补丁的耦合**：pc 后处理只在 make install 分支跑——补丁/后处理更新时 prefix 命中会跳过，须手动重放或清 prefix；cgo 侧 `-L` 目录里库文件内容变化不触发 go 重链（mac #7 同款），build 脚本恒 `go clean -cache`。
27. **x265 三连坑**（Windows 专属）：a) Git Bash 的 git 走 schannel 对 Bitbucket 握手失败——`git -c http.sslBackend=openssl`；b) Version.cmake 用 `git describe` 推版本 + MinGW 有 windres 才走 RC 版本块——depth-1 无 tag 推出空串 cmake 崩（`-D` 传值会被 git 推导覆盖）——**治本：clone 后 `rm -rf .git` + 手写 `x265Version.txt`**（Version.cmake 的 tarball 路径读显式版本）；c) 稳定 tag 3.6 的 `cmake_policy(SET CMP0054 OLD)` 被 MSYS2 cmake 4.x 拒（policy 已删除，`CMAKE_POLICY_VERSION_MINIMUM` 逃生阀管不到 SET）——用 master（已适配）。另：GitHub 的 videolan/x265 镜像停更 2020 不可用。
28. **lame 3.100 frontend 撞 gcc 14+**：隐式函数声明默认错误化——`--disable-frontend`（只要 libmp3lame，同 x264 --disable-cli 哲学）。
29. **libjxl 静态闭包**（mac #2 的 Windows 加重版）：brotli/hwy 互引顺序在多 pc 展开下失控——libjxl.pc 去 Requires、Libs 全闭包按依赖序重写；cmake 系对象后缀是 `.obj`（非 .o）。
30. **libjxl dllimport**（Windows 专属）：头文件默认 dllimport 声明 → 链接器找 `__imp_` 符号必挂——静态链须 `-DJXL_STATIC_DEFINE`，注入全部 jxl pc 的 Cflags（mac 无 dllimport 机制故未踩）。
31. **x265 新版 pc 闭包**：新版 cmake 已自装 x265.pc，但 C++ 运行时在 Libs.private 不被 `pkg-config --libs` 带出——无条件 sed 确保 Libs 行含 `-lstdc++ -lpthread`（mac 手写 pc 块已过时；mac clang 驱动自动链 C++ 故未踩）。
32. **jxl 全家物理合并**：GNU ld 按序 + pkg-config 展开顺序不可控 → jxl↔jxl_cms 跨库互引在 cgo 终链必挂——`ar x` 解包六个 .a（jxl/jxl_cms/hwy/brotli×3）合并为单一 `libjxl_merged.a`（nullglob：空 glob 会把字面 `*.o` 传给 ar）。
33. **ffmpeg 9 的 pc 生成器变化**：依赖闭包散装直写 Libs（8.x 走 Requires.private）+ cgo 展开重排——jxl 符号由 merged 兜底库紧跟 `-lav*` 注入三个 av pc（散装残留无害）。
34. **MSYS2 nasm 3.02 无 `-Ox` 旗标 → libaom 配置中止**（2026-11-22 实测机首跑踩坑）：MSYS2 当前 `mingw-w64-ucrt-x86_64-nasm 3.02-1`（2026-07 构建）在 `nasm -h`/`-hf` 帮助文本里不再出现 `-Ox` 字样（优化改为 `-Oflags...` 形态），而 libaom `build/cmake/aom_optimization.cmake` 的 `test_nasm()` 以 `if(NOT "${nasm_helptext}" MATCHES "-Ox") FATAL_ERROR "Unsupported nasm: multipass optimization not supported."` 探测——字符串匹配必失败，cmake configure 在 libaom（deps 第 2/8 步）直接中止。libjxl（第 1/8 步）不受影响已编译通过。修法三选一：①装旧版 nasm 2.16.x 置 PATH 前；②给 aom_optimization.cmake 打补丁放宽该检查；③`-DAOM_TARGET_CPU=generic` 关汇编（性能损失，不推荐）。**产线复跑前先解决此坑**，否则 prefix 永远缺 libaom。
**已修复（提交 a1c91e1）**：`build_cli/windows/deps_static.sh` fetch aom 后补丁块——行号守卫（218/221 行原文比对，tr -d 容 CRLF）+ heredoc 写 11 行 cmake（`file(WRITE nasm_probe.asm ...)` + `execute_process(nasm -Ox -f win64 ...)` 真实汇编探测，失败仍 FATAL_ERROR 原文案）+ sed 前后段拼接回写；LF/CRLF 两形态模拟验证过。libaom 已实测编译安装成功（log:741 Found assembler）。


35. **ffmpeg tarball 下载通道堵死（代理环境）**（2026-11-22 实测机二跑踩坑）：ffmpeg.org 经本机代理 TLS 中断（curl exit 35），GitHub codeload 归档通道 body 传输停滞（HEAD 通、下载 0B/s）——但 **git 协议通道全程畅通**（同 run 的 jxl/aom/x264/x265/vpx 都是 git clone 成功）。对策三层：①`deps_static.sh` ffmpeg 段改多源回退（FFMPEG_TARBALLS 数组逐源尝试 + `tar -tzf` 完整性校验 + `--max-time 600` 有界）；②`ZPACK_FFMPEG_SEED` 本地种子旁路——`git clone --depth 1 --branch n9.0` 后 tar 打包（排除 .git，RELEASE 文件在=版本检测无忧），经 cygpath 转 /c/ 形态喂 tar（**MSYS tar 把 `C:/` 当远程主机名**，`tar: Cannot connect to C: resolve failed`）；③get 不到时明确报错退出。另：**DSH 后台包装器 fd 跨 runtime 交接会坏**（niubash 包装 → MSYS2 bash 的 stdio 重定向 EBADF，`echo: write error: Bad file descriptor` 秒退；内外层重定向都救不了）——绕法=Node child_process.spawn(detached) 直接拉 MSYS2 bash，stdio 挂 Node 原生 fd，环境变量显式传（PATH/HOME/proxy）。

36. **office_oxide git clone 代理 SSL 中断**（2026-11-22 实测机三跑踩坑）：deps 8/8 全过后的最后一关——office_oxide clone 半途 `SSL_read: unexpected eof`（代理链路抖动，与 #35 同族）。修法（提交 8aa0c61）：office_static.sh 克隆三次退避重试（失败 rm -rf 残树 + sleep 8 再试）；复跑即过。**git 网络操作一律假设可能中断，脚本内克隆/下载必须带重试**。

**已知缺口**（vs brew 版，配料待补）：`drawtext` 滤镜（freetype+fribidi+harfbuzz）、`subtitles` 滤镜（libass，mac 走 CoreText 免 fontconfig）、`zscale` 滤镜（zimg）、`libsvtav1`（AV1 快编）。encoders 202 个已反超 brew（195）。


## 环境事实

- 开发机（mac）：Go 1.27.3（brew，/opt/homebrew）
- Windows 实测机（2026-11-08 首测）：Win11 26200 x64，Git Bash（MSYS 路径自动转换需留意），Go 1.27.3（C:\Program Files\Go，PATH 不含——先 `export PATH="/c/Program Files/Go/bin:$PATH"`）；本机装齐 MS Office + WPS + LibreOffice（三引擎实测条件）；MSYS2/UCRT64 工具链（C:\msys64，产线用——gcc 16.2/rust/make/nasm/pkgconf，`/c/msys64/usr/bin/bash -lc` 进产线 shell 时需显式 export LOCALAPPDATA/APPDATA/GOPROXY）；系统代理 127.0.0.1:7897（Git Bash 的 curl/git 不自动走——外网下载手动 export）
- 依赖（go.mod，全纯 Go）：cobra（路由）、klauspost/compress（flate/gzip/zstd）、golang.org/x/text（GBK 解码）、ulikunitz/xz + pierrec/lz4/v4 + andybalholm/brotli（批次 B，+1.78MB mac/+2.46MB win）、bodgit/sevenzip + nwaples/rardecode（批次 C，+0.80MB mac/+0.83MB win）、kdomanski/iso9660（批次 D）、sorairolake/lzip-go + nradchenko/go-wim（批次 E-1）、kentalee/go-lzx（批次 E-2 cab）；win exe 始终仅 kernel32.dll
