# SPEC：zpack 换栈到 Rust

> 2026-12-08 起草，同日修订。本文是迁移期的总设计：目标架构、契约、替换清单、阶段与验收。
> 验收总纲不变：**门禁全绿才算实现完**。
> 2026-12-08 修订（用户定案「能替换成 Rust 核心或 Rust 库的都替换」）：Go 引擎不再长期保留，
改为**参照实现**——按家族逐个被 Rust 取代，最终清零（§3.4、§3.5）。
> 2026-12-10 修订（用户定案）：GUI 从 Tauri + React 改为 **NSH**（Native Shell 0.9，Rust 模式）+ `nsh-longbridge`
> 组件库——壳与页面都是 Rust，不带 WebView 与 Node 工具链（§3.6）。Tauri 壳与 webview 退役，样张留在分支
> `archive/tauri-webview-sample`。

## 1. 结论

zpack 仍然是三个 app——CLI、GUI、右键支持——全部是薄薄的调用方。core 只有一个：

- **rust-core**：Rust 库。能成熟的库就用库（zip / tar / sevenz-rust2 / rars / flate2 / lzma-rust2 …），
  库覆盖不到的自写（CLI 契约层、压缩管线、解压安全层、媒体决策逻辑、PDF 命令）。
- **Go 引擎**（现有约 2 万行）：迁移期是 Rust 实现的**参照与对等基线**，按家族退役。

引擎在进程内被调用：没有临时文件，没有子进程。唯一的例外是媒体家族给内置 ffmpeg / ffprobe 起的短命子进程
——它就是 zpack 自己，不释放任何文件（见 §3.5「媒体引擎的调用方式」）。CLI 仍是单文件。GUI 换成 NSH（Rust 模式）+ `nsh-longbridge`，壳与页面都是 Rust（§3.6）。

## 2. 目标与非目标

目标

1. GUI 用 NSH 重写，视觉与版式照 `ui/gui/DESIGN.md`：壳与页面都是 Rust，字体全平台内嵌，不带 WebView 与 Node 工具链
   （Windows 上 WebView 字体发虚的老问题从根上避开——待上机验证）。
2. CLI 与 GUI 走同一套命令：GUI 起的是同一个 CLI 二进制（§4.3），读到的是同一份 stdout 文本。
3. 引擎进程内调用，并保留「单文件 CLI」。
4. 现有 836 个门禁用例（verify 386 + image 124 + media 327——2026-12-10 六次扩容：剪辑类与取消两节随媒体引擎补、HEIC / 透明通道 / 图片长尾一节随图片引擎补、office 的优先级 / detect 随 office 家族补、verify 随两条引擎小修补、图片尺寸上限随引擎小修二补、源已达标与无损音频两节随引擎小修三补；此前 547 / 647 / 681 / 731 / 737 / 798 / 806 / 817）是 Rust CLI 的对等线。
5. Go 清零：最终仓库里没有 Go 代码。

非目标

- 不改 CLI 输出契约（agent、skill、门禁都依赖它）。
- 不改右键扩展（Swift appex 与宿主）。宿主继续拉起 CLI 子进程：它需要进程隔离。
- 不做私有格式；rar 永不写。

## 3. 目标架构

### 3.1 目录

最终形态：

```
rust-gui/     NSH 壳（Rust）：页面 + 接线——起 zpack 子进程，把输出契约转成事件与结果（不链接引擎库）
rust-core/    Rust 库：契约层 + 引擎（归档 / 图片 / PDF / 媒体 / office / 工具）
cli/          Rust CLI：解析旗标 → rust_core → 原样打印 stdout → 退出码
```

其余不变：`verify/`（门禁）、`build_cli/`（产线）、`assets/`、`ui/right-click/`（Swift）。

过渡期（对等之前）：

```
rust-core/ rust-cli/ rust-gui/            新增
rust-cli/                                Rust CLI 先放这里
Cargo.toml                               根工作区（rust-core / rust-cli / rust-gui）
core/ media/ image/ pdf/ office/ internal/ cli/ cmd/ golang-core/    Go，原位不动，逐家族退役
```

`cli/` 现在是 Go CLI 的包目录，Rust CLI 对等之前不能占这个名字。切换时一次性完成：删除全部 Go 代码，`rust-cli/` 改名 `cli/`，下线 `ui/`（MyGo GUI）与 `golang-core/`。

GUI 的 crate 叫 `rust-gui`：`ui/gui/` 是 MyGo GUI 的目录，退役前不能占这个名字。

### 3.2 三条调用链

CLI：

```
argv → rust_core::args（旗标解析）→ rust_core::commands::<命令> → 结果（stdout 字节 + 退出码）
```

GUI（NSH，同一个进程里的壳与页面）：

```
页面 → tasks::launch(TaskSpec) → rust-gui/src/engine（薄）→ 起 zpack 子进程
     → 引擎按输出契约回来（stdout 信封 + stderr 日志）→ 经通道交给界面线程，落到处理台的看板

壳不链接引擎库，调的是同一个 CLI 二进制——与右键菜单、Agent 调用方一条链（为什么不在进程内直调，见 §4.3）。
```

右键：不变。

### 3.3 rust-core 的分层

| 模块 | 内容 | 纪律 |
|---|---|---|
| `contract` | 信封编码、旗标解析语义、帮助渲染、过程日志行、人读格式 | 输出字节与 Go CLI 逐字节一致；不碰文件 |
| `archive` | 魔数嗅探、zip/tar 写入管线、各格式读取、解压安全层、分卷、忽略规则 | 引擎错误文案即对外 `error_info`，改动必须同步 verify.sh |
| `image` `pdf` `media` `office` `tools`（hash/base64/crypto/json/skill）`burn` | 各家族 | 同上 |
| `ffi` | 现有 C/C++ 静态库的 Rust 绑定（7-Zip、ffmpeg / ffprobe CLI、office-oxide） | 这些库不是 Go，直接从 Rust 链接；不给 libav 的库 API 写绑定（§6 第 5 条） |

分层铁律继承 Go 版：`rust-core` 不写 stdout、不退出进程、不依赖 CLI 框架；结果一律返回。

壳自己只有一层接线代码（`rust-gui/src/engine`），不含业务规则：定位引擎、起子进程、把 stderr 行与 stdout 信封转成事件与结果。

### 3.4 Go 引擎的去留规则

1. **Rust 优先。** 每个家族先找 Rust 库；没有成熟库就自写。只有两者都不成立才留在 Go。
2. **Go 保留清单默认为空。** 要往里加一项，必须附证据：哪条门禁、哪个夹具、Rust 侧失败在哪。
   清单里的每一项都是待办，不是定论。
3. **Go 是参照，不是被调用方。** Rust 不经 C 接口长期依赖 Go（该方案已实测可行，留作 §4.4 的备用）。
   开发期为了随时量进度，Rust CLI 曾经把尚未迁移的命令转给 Go 二进制；命令全部迁完之后
   （2026-12-10，刻录家族是最后一个）这条路只剩一种情形：这一调用依赖的引擎库本平台还没接
   （写 `.7z` 要官方 7-Zip 静态库，HEIC / HDR 像素解码与媒体引擎要 libav）。只在环境变量
   `ZPACK_GO_FALLBACK` 指向 Go CLI 时生效，产物里没有这条路径（§6 第 2 条）。
4. **动 Go 代码只允许两种情形：** 修 bug（带门禁用例），或该家族已被 Rust 取代后的删除。
5. **不求与 Go 一致**（2026-12-08 用户定案「Rust 也不需要做到一致，只需要功能全覆盖就行，
   甚至 Rust 可能做的比 Go 还好」）。对等看的是成功输出契约与功能覆盖。执行口径：失败路径的文案用中文要点，
   不照抄 Go 库的英文原话；发现 Go 的缺陷就在 Rust 侧做对并记入 AGENTS.md（Go 代码按第 4 条处理：只许修 bug 或退役后删除）；
   每一处有意不同都在差分用例里写明 `# skip Rust 侧有意不同：<原因>`。
6. **Go 版只是想法和逻辑，不是正确性标准**（2026-12-09 用户定案「Golang那个只是一个想法和逻辑，很多细节
   可能没有Rust的库成熟，所以当Rust功能更强的时候你要毫不犹豫相信Rust，我要把这个项目越做越好而不是迁就旧的」）。
   成熟 crate 与 Go 的结果不一致时，拿独立参照判谁对——libtiff / ffmpeg / ImageMagick / 7zz 这类真实工具，或规格原文；
   crate 对就采信它，不为「Go 为什么不同」反复查证，也不为了对齐 Go 去绕开 crate（库已经做对的东西再手写一遍是倒退）。
   差异在差分用例里留一行 skip 备查。参照自己也可能有坑，参照之间的分歧要先排掉再下结论（§3.5 图片一节有清单）。

### 3.5 替换清单

证据栏的「夹具一致」= 2026-12-08 用 Rust crate 对 `core/testdata/` 夹具解出的文件做 sha256，
与 Go 引擎、（可行时）7-Zip 逐字节一致。

| 家族 | Go 现状 | Rust 替代 | 许可 | 证据 / 备注 |
|---|---|---|---|---|
| zip 读（zip64 / SFX / AES / ZipCrypto / GBK 名） | `core/zip.go` `core/crypto.go`，自实现 | `zip` 9.9（aes-crypto）；GBK 修复、逐条目密码、安全层自写 | MIT | 读侧已交付（2026-12-09）；差分一致：AES-128/256、ZipCrypto、zip64、流式写出的 zip、GBK 名。比 Go 多支持 bzip2 / LZMA / PPMd / Deflate64 压缩法 |
| zip 写（条目并行 / 128KB 分块 / HSA / AES-256 / 密码表） | 同上 | 自写并行管线 `archive/zipwrite.rs` + `archive/workqueue.rs`（flate2 / zlib-rs，有界共享队列抢占 + 单句柄顺序读盘 + 线程内 `ChunkDeflater::reset()` 复用 + `BufferPool`）+ 自写落盘 `archive/zipstore.rs` + AES-256 `archive/zipaes.rs`（aes 8 块批量 `encrypt_blocks` / hmac / pbkdf2） | MIT / Apache | 写侧已交付（2026-12-09；2026-12-15 `archive-001` 扩容提速）。产物字节与 Go 不同（deflate 实现不同）：门禁按行为断言，差分按「产物解开比清单 + 内容 + 权限」比（`compress.txt` 的 zip 一节 27 条一致、6 条 skip）。并行上限 64（缺省 `min(核数, 32)`），同输入在不同 `--jobs` 下字节相同（HSA 降档的决策输入钉死为「前 k−8 块的累计比值」，30MiB 临界区外放开栅栏满并发派单；加密盐按条目顺序预取）。非空小条目（≤256KB+1）deflate 后不小于原长即自动回退 `METHOD_STORE`（0 字节空文件保持 `Deflated`）；静态 HSA 扩充至 42 种后缀（含 docx/xlsx/pptx/apk/ipa/epub/whl、heic/heif/avif、jxl、webm、opus、lz4、cab、wim/esd）并全部配魔数二次佐证。外部交叉验证：unzip / python zipfile / 7zz（含 AES 加密与 tar 系）。比 Go 多做对：输出路径同时是输入之一时报错；包内重名动工前报错；输入目录里已有的同名旧归档跳过并提示；非常规文件（管道）动工前报错；悬空链接 / 指向目录的链接点名报错；解引用的符号链接记目标的权限位与修改时间；加密的大条目也分块并行 |
| tar 读 / 写（PAX 确定性、符号链接、sparse） | `core/tar.go` | `tar` 0.4 + 自写宽容适配层（空白数值字段 / 带符号校验和 / 无魔数的 v7）；写侧自写头块 `archive/tarwrite.rs`（长名走 PAX 的 `x` 条目——`tar` crate 的 Builder 只出 GNU 风格的 `L` 条目） | MIT / Apache | 读侧已交付（2026-12-09）；差分一致：bsdtar 的四种格式、GNU sparse、PAX / GNU 长名、符号链接 / 硬链接。写侧已交付（2026-12-09；2026-12-15 `archive-001` 开启 `zstdmt`）：五种壳——无压缩 / gzip（多线程 1..=64，有界共享队列）/ xz（lzma-rust2）/ zstd（`--jobs > 1` 开启静态 libzstd 原生多线程，同 `--jobs` 产出确定但不承诺跨 `--jobs` 字节一致）/ bzip2（纯 Rust），`compress.txt` 里 tar 系 15 条一致（产物解开比，bsdtar 交叉）。比 Go 多做对：`tar.bz2` / `.tbz2` 写得出来（Go 只读不写）；`--level` 作用于全部压缩壳（Go 只管 gzip） |
| 压缩单流 gzip / bzip2 / zstd / xz / lz4 / brotli / lzip / .Z | `core/single.go` `gzip_parallel.go` | flate2、bzip2（libbz2-rs 纯 Rust）、zstd、lzma-rust2、lz4_flex、brotli、salzweg；lzip 是 lzma-rust2 上的薄壳 | 宽松 | 读侧已交付（2026-12-09）；差分一致。首尾相接的多成员流全部解出（与 Go 一致） |
| uuencode / xxencode | 自实现 | 自写（百行） | — | 读侧已交付（2026-12-09）；差分一致 |
| 7z 读（含加密头） | bodgit/sevenzip | sevenz-rust2 0.27（LZMA / LZMA2 / BZIP2 / PPMd / Deflate、AES-256、加密头） | Apache-2.0 | 读侧已交付（2026-12-09）；编排与安全层自写（`archive/sevenzread.rs`，块间并行）。夹具一致：basic / many（50 条目，并行 1 与 8 逐字节相同）/ 加密头 / 条目加密 / `.7z.001`。比 Go 多做对：加密头与条目加密都解得出（Go 的 `list` 列出空归档、`test` 不解密也报通过）；符号链接按链接落地 |
| 7z 写（LZMA2 各档、AES-256 加密头） | 官方 7-Zip C++ 静态库 + cgo 胶水 | 同一静态库，Rust 直接链接（胶水移植 `core/sevenz.go`） | LGPL | 用户 2026-11-22 定案不变；2026-12-09 用户再次确认「要官方」——Rust 版不用 Rust 库的写入器，压缩率与功能与 7z.exe 保持一致。静态库目前只有 mac 产线会生成（`internal/sevenzipcli/libs/libzpack_7zcli.a`），Windows / Linux 产线待铺 |
| compress 命令面（旗标校验、分卷模板、密码表、`.zpackignore`、`--temp-dir`） | `cli/commands.go` + `golang-core/engine` + `core/common.go` `core/volumes.go` | 自写 `tools/compresscmd.rs`；收集 `archive/collect.rs`；分卷切分 `archive/volumes.rs`；忽略规则 `archive/zpackignore.rs` | — | 已交付（2026-12-09）。三门禁 378 / 113 / 156 全绿；`compress.txt` 差分 96 条：81 条一致、15 条 skip（能跑的 13 条逐条审计确实不同；另 2 条是管道文件用例，Go 会卡死）。比 Go 多做对：`.rar` 与其余只读扩展名（cab / wim / 单流压缩等）点名拒绝（Go 报成功，写出顶着那个扩展名的 zip）；注释超 65535 字节报错（Go 报成功、注释悄悄丢掉）；包内重名、输出即输入、输入目录里的同名旧归档、管道文件、悬空链接——见上面 zip 写一行。开发期 Go 回退只剩一种情形：写的不是本平台有的库（`.7z` 而官方静态库不在） |
| convert（格式转换） | `cli/convert.go` | 自写 `tools/convertcmd.rs`（读、写都走上面的 Rust 引擎） | — | 已交付（2026-12-09）。`convert.txt` 差分 58 条一致、27 条 skip。比 Go 多做对：**转换是原样的**——源归档里的 `.DS_Store` / `__MACOSX` / `.zpackignore` 条目都留着，当前目录的 `.zpackignore` 也不作用于转换（Go 的中转压缩照套打包口径的垃圾清单，还会读当前目录的规则文件，悄悄丢文件）；输出可以是 `.tar.bz2` / `.tbz2` / `.7z`（Go 的白名单里没有）；`--level` / `--jobs` 给错了报错（Go 悄悄用缺省值）；缺省输出名剥掉 `.001` 与 `.partNN` 分卷后缀（`a.zip.001` → `a.zip`；Go 落成 `a.zip.001.zip`）；混合密码的 rar 转换失败、不留半成品（Go 预扫降级，把解不开的文件丢掉还报成功） |
| bench（性能基准） | `cli/bench.go` | 自写 `tools/benchcmd.rs` | — | 已交付（2026-12-09；2026-12-15 新增 `tar.zst 并行` 行）。`bench.txt` 差分 10 条一致、2 条 skip。比 Go 多做对：多四行基准（tar.zst / tar.zst 并行 / tar.xz / 7z）；「tar.gz 并行」与「tar.zst 并行」都是真并行（缺省 `min(核数, 32)`；Go 把 `--jobs 0` 交给一个「>1 才并行」的引擎，测出来和顺序写一样）；语料恰好一半可压一半随机（Go 整块整块写随机数据，语料不是偶数 MB 时随机的那半多出一块——1MB 的基准报出「比值 150%」）；`--size` 给错 / 缺值报错（Go 悄悄按 50MB 跑）；临时目录建不出来报错（Go 忽略错误，往当前目录里写语料） |
| rar 读（RAR 1.3–7.30、AES、多卷、链接） | nwaples/rardecode | rars 0.13.3 直接依赖；**`default-features = false`**（缺省特性带 `write`，必须关——rar 永不写） | Apache-2.0 | 读侧已交付（2026-12-09）；编排自写 `archive/rarread.rs`（非固实单卷走逐条目随机访问 + 线程池，固实 / 多卷 / 加密头走库的顺序流）。证据：`core/testdata` 全部 rar 夹具与 Go / 7zz 逐字节一致；rars 自带的第三方夹具（libarchive、rarfile、WinRAR 1.3–7.30、RAR 7.30 的 v6 压缩算法——7-Zip 26.05 还不支持）凡 7zz 读得了的内容都一致。比 Go 多做对：混合密码逐文件生效、多卷续卷、RAR 1.3 嗅探、符号链接 / 硬链接 / 文件副本落地、中间卷与缺卷的明确文案 |
| cab（NONE / MSZIP / LZX / Quantum、跨柜多卷） | 自实现 + kentalee/go-lzx（只认单柜、不认 Quantum） | 自写容器头 `archive/cabread.rs` + ms-compress 0.2.1（LZX、Quantum）+ flate2（MSZIP） | LGPL-2.1+ | 读侧已交付（2026-12-09）。续接规则照 7-Zip 源码（`CabIn.cpp` / `CabHandler.cpp`）：柜里带「从上一柜续来」标记的文件条目说明本柜首文件夹接着上一柜的末文件夹，柜的末文件夹读完后接到下一柜的首文件夹（含「解出尺寸记 0」的标记块——位流在柜界处劈开）。证据：libmspack 语料的 stored / mszip / lzx / 三种混装样本（含 Quantum）与 7zz 逐字节一致；手拼的两柜一套（MSZIP、LZX，柜界处劈开一个位流）从首柜、末柜打开都与 7zz 一致。比 Go 多做对：Quantum 与跨柜多卷能解了；`list / test / info` 支持；属性位 0x80 按 UTF-8 名标记读、0x10 按目录条目（Go 把 0x80 读成「目录名 \0 文件名」，文件名会串进下一条记录的字节——夹具 `cab/names.cab`：Go 落出 `mptydir`）。**交叉验证抓到过两个真 bug**：未压缩的跨柜套一次读跨过块边界把 8 字节块头读了进去；开流失败留下空文件（container.rs 的 `?` 提前返回绕过了 discard——7z / rar 密码错时同样会留） |
| wim | nradchenko/go-wim（无 LZMS / XPRESS；重解析点当文件内容解出；不校验 SHA-1） | wim-format 0.1.1（头 / 查找表 / 镜像目录树 / LZX·XPRESS·LZMS / 固实 / 可管道全在库里）；重解析点解析与编排自写 `archive/wimread.rs` | LGPL-2.1+ | 读侧已交付（2026-12-09）。证据：`core/testdata/wim` 的八个样本（basic、链接与属性、双镜像、1MB 以上的大文件、XPRESS、LZMS、固实、可管道），除可管道外与 7zz 逐字节一致（7-Zip 不认可管道 wim）；重解析数据流的布局与 7-Zip 源码（`WimIn.cpp`、`FileLink.cpp`）核对过。比 Go 多做对：XPRESS / LZMS / 固实 / 可管道能解；符号链接 / 目录联接按链接落地（Go 把重解析数据当文件内容解出）；数据与目录树校验 SHA-1（Go 不校验，坏的数据块当成功解出）；权限按只读属性位定（Go 一律 444）；XML 坏了不挡解压；`list / test / info` 支持 |
| iso9660（Joliet / Rock Ridge / 多区段文件） | kdomanski/iso9660（只读主描述符的树；多区段文件当重复条目；镜像被截断照解不误） | atlas-iso9660 26.0.2-a（卷描述符、目录、多区段、Joliet、Rock Ridge 的解析——纯 Rust、禁 unsafe、模糊测试过）；Joliet 优先适配与双树合并自写 `archive/isoread.rs` | MIT / Apache-2.0 | 读侧已交付（2026-12-09）。证据：`core/testdata/iso` 的三个真实工具镜像（bsdtar 的纯 Rock Ridge 与 Rock Ridge + Joliet、hdiutil 的 Joliet 加「目标写在文件内容里」的链接）与手拼的六种形态（纯 ISO 9660 / 只带 Joliet / 只带 Rock Ridge / 两者都有 / 多区段文件带与不带 Joliet），除 7-Zip 把 Joliet 镜像里的符号链接落成空文件外，解出结果与 7zz 逐字节一致。库的名字优先级写死成 Rock Ridge 优先，适配层屏蔽根目录 `.` 记录里的 SP 条目让它改选 Joliet 树（7-Zip / bsdtar / Linux 内核的口径），符号链接与权限位从主描述符那棵树的 Rock Ridge 条目里配回来（两棵树各按自己的名字排序、顺序对不上，按数据区段和名字配）。比 Go 多做对：Joliet 生效（Go 解出 `B.TXT`、`ISOFILES/_.TXT`，中文文件名丢了）；符号链接按链接落地（Go 落成空文件或装着目标路径的普通文件）；多区段文件接起来解全（Go 报「归档含重复条目名」）；镜像被截断时校验点名条目、解压报失败并删掉写坏的文件（Go 照解不误、报成功，文件短了一截）；`list / test / info` 支持 |
| asar（Electron 归档：四个 / 三个长度字段的头、JSON 目录、unpacked、integrity、link） | 自实现（只认三个长度字段的手拼写法） | 自写 `archive/asarread.rs`（校验用 sha2；目录 JSON 复用 `zpack json` 那套解析器） | — | 读侧已交付（2026-12-09）。证据：手拼的 Electron 写法（`electron.asar`）与 Go 侧老写法（`go-layout/` 八个样本）两组夹具、入库的 `basic.asar`；本机五个 Electron 应用的 app.asar 跑 `test`——Recordly 587 条、lx-music-desktop 169 条、wechatwebdevtools 33597 条、ZCode 31939 条全过，抖音 26 条报 unpacked 条目缺失（磁盘上真缺）；lx-music-desktop 全量解出与独立脚本的参照 169 条逐字节一致。比 Go 多做对：**真实的 Electron 归档读得了**——Go 的读取器把头当成三个长度字段（入库夹具也照这个手拼），Electron 写的是四个，本机几个 Electron 应用的 app.asar 它一个都打不开；`link` 按符号链接落地（Go 当成缺数据的 unpacked 文件，报「unpacked 条目缺失」）；执行位（Go 一律 644）；空目录保留；`integrity` 的逐块 SHA-256 真校验；数据被截报不完整（Go 照解出短文件、报成功）；`list / test / info` 支持 |
| ar（GNU / BSD 两套命名；Debian 的 `.deb` 也是它） | 自实现 | 自写 `archive/arread.rs` | — | 读侧已交付（2026-12-09）。证据：手拼的 GNU 夹具与 macOS `ar rcS` 造的 BSD 夹具，解出与 `ar x` 的树逐字节一致（含权限位）；真实归档（rlib、libavcodec.a、libcrypto.a）的条目清单与 `ar t` 只差符号表一条。比 Go 多做对：BSD 的符号表（`__.SYMDEF` 一族）不当文件解出；BSD 名字尾部的空格与斜杠照留（Go 一律削掉）；成员数据伸出归档尾、符号表被截都报不完整（Go 前者解出短文件、后者当空归档，都报成功）；散装归档的根目录名不带 `.ar`（Go 把扩展名算进基名——归档就在当前目录时要建的目录与归档重名，报「创建输出目录失败」，解不出来）；`list / test / info` 支持 |
| hash / base64 / uuid / 随机密码 | 标准库 | sha2 / sha1 / md-5 / crc32fast、base64、uuid | MIT / Apache | |
| crypto（RSA） | 标准库 | rsa / pkcs1 / pkcs8 | MIT / Apache | |
| json get / ok | 自实现 | 自写（serde_json + 与 Go 同款的浮点写法） | — | |
| skill | go:embed | include_str! | — | |
| image（纯 Go + astiav 的 HDR / HEIC / AVIF / JXL） | `image/` 2.2k 行 | **已交付（2026-12-09）**：`image` 0.25（jpeg / png / gif / bmp / tiff / webp 的解码与编码）+ `fast_image_resize` 6（CatmullRom）+ `tiff` 0.11（Deflate 压缩写出）+ `fax` 0.2（一维 Group 3 传真行）+ `weezl`（LZW）；EXIF 定向、TIFF 缺口读取、目标体积压缩、占位图自写（`rust-core/src/image/`，见下文） | MIT / Apache | 图片门禁 113 用例以 Rust CLI 跑全绿；差分 `image.txt` 256 条：161 条一致、95 条 skip（此前是 187 条：142 / 45）。HEIC / HDR / AVIF / JXL 的像素解码 2026-12-10（P4 第四件）经内置 ffmpeg 子进程接上，见下文 |
| pdf（merge / extract / rotate / resize / info） | `pdf/` 0.6k 行（pdfcpu 的封装） | lopdf 0.48（对象模型、读取含解密、写出）+ 自写五个命令：页码规格、纸型表、页面几何、合并与目的地改写（`rust-core/src/pdf/`，见下文） | MIT | 已交付（2026-12-10）。三门禁 378 / 113 / 156 全绿；差分 `pdf.txt` 183 条：114 条一致、69 条 skip（全部是有意不同，审计 69 条条条确实不同）。27 个产物（extract / rotate / resize / merge，含加密源、xref 流、线性化的输入）`qpdf --check` 零警告，pdfinfo 与 pymupdf 读通 |
| media / audio（go-astiav） | `media/` 4.5k 行 | **已交付（2026-12-10）**：官方 ffmpeg CLI + ffprobe 进程内直调（对象库 Rust 直链，不手写 libav FFI），引擎每次调用起子进程（见下文「媒体引擎的调用方式」与「媒体家族」）；决策层是纯 Rust（`rust-core/src/media/`） | LGPL（x264 / x265 为 GPL，义务同现有产物） | `media` 十六个子命令与 `audio` 三个全部原生。媒体门禁 190 用例以 Rust CLI 跑全绿；差分 `media.txt` 277 条：182 条一致、95 条 skip（全部是有意不同，审计条条确实不同） |
| office（cgo 包 office_oxide + COM / AppleScript / soffice） | `office/` 0.8k 行 | **已交付（2026-12-10，P4 第五件）**：office-oxide 0.1.17 crate 直接依赖（不走 FFI）+ std::process（osascript / PowerShell 驱 COM / soffice）。每个引擎是一对同签名函数——探测（本机装了哪几份）与转换（拿一份安装去转），调度不看是哪个引擎；命令面多了 `--engine-priority` 与 `office detect` | MIT / Apache | 三门禁 378 / 113 / 307 全绿；差分 `office.txt` 72 条：37 条一致、35 条 skip（全部是有意不同，审计条条确实不同） |
| ffmpeg 透传 | cgo 直调 | **已交付（2026-12-10）**：直链 `libzpack_ffmpeg_cli.a` + `libzpack_ffprobe_cli.a`（`tools/ffmpegcmd.rs` + `media/ffmpegcli.rs`） | LGPL（同上） | 差分 `contract.txt` 的透传用例与 Go 逐字节一致；媒体门禁 190 用例以 Rust CLI 跑全绿（交付时是 156，剪辑类与取消两节随媒体引擎补进） |
| burn（hdiutil makehybrid / 刻录） | 硬链接暂存目录 + 子进程 | **已交付（2026-12-10，P4 第六件）**：镜像制作 hadris 3.0.0-rc.4（`hadris-iso` / `hadris-udf` bridge，纯 Rust、进程内；超 4 GiB 的文件自动改做 ISO + UDF 桥）+ 各平台的系统引擎（mac：DiscRecording.framework 枚举、`hdiutil burn` / `drutil erase`；Linux：xorriso；Windows 未接） | MIT | 三门禁 378 / 113 / 307 全绿；做出来的镜像拿自家读取层读回逐字节一致，mac 内核挂载核对过；差分 `burn.txt` 9 条一致、7 条 skip（有意不同） |
| CLI 契约（cobra + cmdutil + stdout） | 5.1k 行 | 自写；补全脚本用 cobra v1.10.2 的模板（Apache-2.0，Go 二进制的输出原样内嵌） | — | 帮助文本以 Go 输出为基准逐命令比对；`__complete` 协议照 cobra `getCompletions` 移植（2026-12-10），差分逐字节一致 |

许可红线照旧：GPL 库不捆绑；LGPL（7-Zip、FFmpeg、ms-compress、wim）静态链接即承担 LGPL 义务，现状已如此。

**选型时被夹具否决的 crate（2026-12-09 实测，留下的伤疤）**：

- `ms-cabinet` 0.1.5：非 ASCII 的老式 CAB 条目名直接报「non-ASCII legacy CAB names require an explicit code page」，没有可指定的代码页。
- `cab` 0.6.0：LZX 走 lzxd，在 E8 翻译夹具上结果错。
- `wim` 0.1.3：macOS 上编不过（Linux 专属的 libc 调用：lsetxattr / posix_fallocate / fsetxattr）。
- `asar` 0.3.0 拖进 clap / color-eyre / wax / walkdir；`asar2` 0.1.0 要求整包读进内存。
- `ar` 0.9.0：GNU 长名表（`//`）当成文件列出来，非 ASCII 长名丢失。
- `libmkiso` 0.1.5：读不了 bsdtar 造的带零长度文件的 ISO（libarchive 写哨兵 extent），也读不了 hdiutil 造的带 Rock Ridge 的镜像。
- `atlas-iso9660` 26.0.2-a：测试镜像全能读，但把 Rock Ridge 硬压在 Joliet 之上（macOS 镜像解出全大写的名字），与 7-Zip / bsdtar 的口径相反——解析照用它的，优先级在适配层里改掉（已交付，见上表）。
- `asar-rust` 0.1.0：拖进 clap，且要求整包读进内存。
- `iso9660-rs` 1.0.2 / `iso9660` 0.1.1：没有真正的 Joliet / Rock Ridge 支持。
- `tiff` 0.11.3（`image` 的官方搭配，没有第二个成熟的纯 Rust TIFF 解码 crate）：解码器不认调色板、
  非 JPEG 压缩的 YCbCr、2 / 4 位采样、Group 3 传真（只认 Group 4）。解析照用它的，缺的几类在 `image/tiffgap.rs` 里补。

**图片家族（2026-12-09 已交付，P3 上半）**。引擎 `rust-core/src/image/`：`codec.rs`（解码 / 编码、格式嗅探含 BigTIFF）、
`exif.rs`（APP1 / TIFF IFD0 自写解析——读取即定向）、`geometry.rs`（旋转 / 镜像 / 拼接）、`target.rs`（目标体积压缩：
质量钉 90 二分缩放 / 保像素降质）、`newblank.rs`（占位图与纸型表）、`headers.rs`（只读头部的 info）、
`tiffmeta.rs` + `tiffgap.rs`（TIFF 目录解析与缺口读取）、`livephoto.rs`、`libav.rs` + `heifmeta.rs` + `rawpixels.rs`（内置 ffmpeg：HEIC / HDR 家族与长尾，P4 第四件，见下）；CLI 面 `tools/imagecmd.rs`。

- **TIFF 缺口读取器为什么是自写的**：`image` / `tiff` 都解不了调色板、非 JPEG 的 YCbCr、2 / 4 位灰度，`tiff` 的传真解码只认
  Group 4，而这几类在伪彩显微图、扫描件、相机直出、ffmpeg 写的 TIFF 里很常见（Go 侧读得了，不能退步）。手写的部分只做
  「目录解析 + 像素展开」，压缩法仍交给库（LZW = weezl，Deflate / PackBits / JPEG = tiff，Group 3 一维行 = fax），
  每一类都拿 libtiff 逐像素对过。**P4 第四件（2026-12-10）接上内置 FFmpeg 之后这个读取器留着**：长尾只把明确认得出的几种
  交给 ffmpeg（二维 Group 3 传真——它对解不好的 TIFF 会静默吐出一帧垃圾，不能当兜底；算术编码的 JPEG 它也不认），
  位序归一（FillOrder=2）与 `.xz` 流的 LZMA 这些 ffmpeg 做不了的仍在这里解。
- **证据**：图片门禁 113 用例以 Rust CLI 跑全绿。**88 个真实工具产出的解码样本**（PIL / ImageMagick / libtiff / cjpeg / cwebp）
  三方对照：Rust 解对 85 个、与参照逐像素一致；Rust 对而 Go 错或读不了 44 个；Rust 读不了的 3 个 Go 也读不了
  （二维 Group 3 ×2、算术编码 JPEG；前两个自 P4 第四件起读得了）。子采样的非 JPEG YCbCr TIFF 没有现成工具会写，手拼样本、拿 `tiff2rgba` 验。
- **比夹具抓出来的真 bug**（都是先写错了才被照出来）：BigTIFF 没嗅探出来；EXIF 解析读完没回卷（门禁 111/113）；
  4×2 / 4×4 的色度块组有两种写法（TIFF 6.0 规格给每 2 列 / 2 行亮度配一对色度，libtiff 整组只配一对），按条带长度区分；
  传真解反了（「白行程」是采样值 0，颜色由 PhotometricInterpretation 定）；透明黑落盘成了纯黑；条带末行没有 EOL 被当成损坏。
- **比 Go 多做对的**（解码一项项量过，其余在差分 skip 理由里）：调色板 4 / 16 位、2 / 4 位灰度、16 位灰度（Go 把高出 8 位的值全饱和成白）、
  TIFF 里嵌 JPEG、float32、全部子采样的 YCbCr、Group 4 与一维 Group 3 传真（Go 解反）、按平面存储、BigTIFF；
  4:2:0 的 JPEG——Go 的色度是最近邻上采样（对 PIL 平均差 4.6、最大 90），Rust 平均 0.38、最大 3；有损 WebP（带不带 alpha，Go 都解得不准）；
  TIFF 的方向标签（`info` 与读取即定向，Go 不读）；`.tif` 作为输出扩展名；BMP 写 32 位保留 alpha（Go 只写 24 位）；
  rotate-180 对带 alpha 的图（Go 结果不对）；`image new` 的纸型名 `legal`（Go 把结尾的 l 当成横版尾缀剥掉）；
  就地压缩的 `original_size_bytes` 是覆盖之前的源文件大小（Go 量的是覆盖之后的，ratio 恒为 1）；
  resize 的 `--quality` 给错了报错；按比例那一侧的过程日志给出真实像素数（Go 记 0）；
  **失败时只清这次调用自己造出来的半成品**（Go 无条件删输出：就地压缩一失败源文件就没了，`image new` 给错尺寸会删掉同名的旧文件）；
  `livephoto` 是单层信封（Go 在 data 里又包了一层）。
- **参照自己的坑**（做这类对照时先排掉）：PIL 把 16 位灰度转 RGBA 是错的（要自己 `>> 8`）；PIL 的 CMYK JPEG 转换忽略 Adobe 标记
  （以 ffmpeg 为准）；PIL 解不了未压缩与子采样的 YCbCr TIFF（以 `tiff2rgba` 即 libtiff 为准）；PIL 的模式 `1` 转 RGBA 时黑像素 alpha 是 0；
  ImageMagick 只写 4:4:4 的 YCbCr TIFF、`-orient` 不往 JPEG 里写 EXIF；PIL 读 TIFF 时自动定向。
- **HEIC 家族与 HDR 家族（2026-12-10 已交付，P4 第四件）**：像素解码经内置 ffmpeg 子进程（§6 第 5 条；`image/libav.rs`），不走 libav FFI。
  三条路：整数族（HEIC / AVIF）`-pix_fmt rgba`、与系统 ffmpeg 逐位相同；浮点族（EXR / Radiance HDR / JXL）不指定像素格式、解码器原样吐出、
  字节自己解释（`image/rawpixels.rs`——swscale 会把超过 1 的浮点值钳到 1）；长尾走 PNG 管道。容器头自写（`image/heifmeta.rs`：主条目的
  `ispe` / `irot`、alpha 辅助图——ffprobe 对多块拼的大图报的是瓦片尺寸、不报 `irot`、不把透明通道并到像素上）。
  `image` 的每条命令都认这几类输入，透明通道与旋转都落进像素。
  **ffmpeg 不当万能兜底**：它对解不好的 TIFF 会静默吐出一帧垃圾（退出码 0、不吭声），`-err_detect explode` 又让一切 TIFF 报错——
  长尾只接明确认得出的几种（二维 Group 3 传真、无损 / 12 位 / 横向采样 3 的 JPEG），TIFF 那一种改成看解码器的日志；
  解码带 120 秒上限（截断的 JPEG XL 让 libjxl 永不返回）。完整的口径、libtiff / ffmpeg 的坑与「比 Go 多做对的」在 AGENTS.md「Rust 换栈」P4 第四件。
  差分用例的夹具 `verify/diff-go.d/fixtures-image.sh`（样本 base64 内嵌，不依赖机器上装没装这些工具；P3 时 34 个，
  第四件追加 32 个合成小图——与入库夹具 `rust-cli/tests/fixtures/image-libav/` 同名同字节，由 `verify/diff-go.d/sync-image-fx.py` 从那个目录产出、核对；入库夹具由同目录的 `make.sh` 造，内容确定）。

**PDF 家族（2026-12-10 已交付，P3 下半）**。引擎 `rust-core/src/pdf/`：`mod.rs`（读取、页码解析、extract / rotate 入口）、
`pages.rs`（页树、继承属性、文字页判定）、`spec.rs`（页码规格与尺寸规格）、`papersize.rs`、`resize.rs`（best-fit 缩放、方向、裁剪）、
`merge.rs`（页 / 书签 / 表单 / 命名目的地并入）、`dests.rs`（目的地解析、链接与书签的收尾、名字树）、`tree.rs`、
`write.rs`（临时文件 + 改名、`/ID` 重算、`/Size`）；CLI 面 `tools/pdfcmd.rs`。

- **lopdf 0.48 的事实**（关掉缺省特性）：`as_*` 访问器都返回 `Result`（`accessor.rs` 包成 `Option` 给链式判断用）；
  `max_id` 是读进来时的交叉引用表长度，`prune_objects` 不会把它改小——写出前按最大的对象号重置，否则 `/Size` 偏大、qpdf 告警；
  成功解密后 trailer 里的 `/Encrypt` 被拿掉（产物不加密），`was_encrypted()` 查得出源文件带过密码；名字树的键是 string，不是 name。
- **内容流的次序**（受控实验验证过）：后写的 `cm` 先作用于其后画的对象；裁剪矩形 `re W n` 按写下它时的 CTM 变换——
  resize 的写法是 `q <摆放矩阵> cm [裁剪] [q <归一矩阵> cm] <内容> [Q] Q`。
- **继承**：去掉页面自己的 `/Rotate` / `/CropBox` 等于回到祖先的值——要看得见变化就明写覆盖值（`/Rotate 0`、新的框）。
- **看得见的区域** = 裁剪框 ∩ 媒体框（pdfinfo、mupdf、poppler 的 `-cropbox` 一致）；`pdftoppm` 不带 `-cropbox` 渲染的是媒体框。
- **命名目的地的先后**：同一个名字既在目录 `/Dests` 字典、又在 `/Names /Dests` 名字树时，poppler 与 pdf.js 字典先、
  mupdf 与 pypdf 名字树先。自己解析按字典先（跟 poppler）；合并时**两种写法各留各的**，真撞了名两处一起改成同一个新名字——
  各家口径下链接都还落在原来那一页。
- **比夹具与渲染照出来的真 bug**（都是先写错了才被照出来）：名字树的键写成了 name 且没排序；`/Size` 偏大；临时文件建不出来时
  报的是带随机后缀的临时文件名；rotate 转回 0 时把 `/Rotate` 去掉、回到继承来的 90；resize 同样的继承角度，裁剪框也没覆盖；
  resize 不裁剪——页面框之外的内容露进新页面的白边；裁剪写在归一矩阵之后、被平移（看了渲染图才明白）；
  merge 把同一个源文档里两种写法的同名当成了撞名（只留一条，按 mupdf 的口径链接从第 3 页改指第 2 页）。
- **比 Go 多做对的**（逐条写在 `pdf.txt` 的 skip 理由里）：
  - 加密 PDF：五个命令都认 `--password`（Go 一个都不认，给了就报用法）；产物不加密，过程日志里提一句。
  - `pdf info`：`--all-pages` 报得出继承来的 `/Rotate`（Go 漏）；页面尺寸按看得见的区域报；文字页判定看进表单 XObject 的资源
    （Go 只看页面自己的资源）；`--quiet` 真的安静；零页文档说人话（Go 报 `读取页面尺寸失败: %!w(<nil>)`）。
  - `pdf resize`：letter / legal / legalP 认得（Go 把结尾的 r / l 当成方向尾缀剥掉、报不认识）；只搬看得见的区域；
    文字页拦截点名全部文字页。
  - `pdf extract`：书签、命名目的地、打开动作按「目标页还在不在」去留，死书签的子条目提上来（Go 一律把目录里这几个入口摘掉、
    剩下的链接改指第 1 页）；目标页被摘掉的链接去掉并提示。
  - `pdf merge`：包装书签用直接目的地（Go 的指向名字，名字重了就解不开、落到第 0 页）；零页文档并得进去（Go 整个失败）；
    只设权限密码的 PDF 直接能并（Go 一律拒绝）；重名字段改名成 `name-2`（Go 是 `3.name`）。
  - 文件被截断（某页内容读不出来）：Rust 报不完整、不动工；Go 照做不误，产出带着坏页。
  - 失败时不动输出路径上原有的文件（Go 把它删了）。
- **参照自己的坑**：Go 二进制的产物字节不确定（pdfcpu 写时间戳）；pymupdf 的 `page.cropbox` 不与媒体框求交；
  `pdftoppm` 用单个大写字母当输出前缀不出文件；手拼的加密夹具头一回把口令填充规则记反了（该补填充串的**前** 32−n 字节），
  我自己写的 Python 复算了同一套错法、两边「一致」，是 qpdf 判「密码错」才照出来——**手拼夹具要拿独立工具验**。
- **差分标记**：`# pdfs`（产物取 pymupdf 指纹：页数 / 逐页框与角度 / 文字 / 链接 / 书签 / 命名目的地 / 表单域 / 渲染摘要；
  PDF 字节不比，stdout 打码 size_bytes）与 `# pdfs-near`（resize：两边摆放矩阵的写法不同，24 dpi 灰度逐页比像素，容差 0.2%）。
  机器上没有带 pymupdf 的 python3 时降级：`# pdfs` 只比 Rust 二进制自己读出的页数与逐页尺寸，`# pdfs-near` 不比像素（harness 打一行提示）。
  缺省产物落在源文件旁边的用例，SETUP 里先把夹具拷成 `src.pdf`（`fx/` 是只读的夹具缓存）。
- **遗留**：要保留密码保护的写法（产物一律解密）；帮助文本不列 `--password`（帮助文本以 Go 为基准冻结，P6 统一清理）；
  差分与产物核对只在 macOS 上跑过；加密只测过标准安全处理器（手拼的 RC4 修订版 2 夹具 + qpdf 造的 AES-256 样本）。

**媒体引擎的调用方式（2026-12-10 定案；三种接法的比较见 §6 第 5 条；P4 首件已交付，第三件的媒体 / 音频引擎就跑在它上面——见下文「媒体家族」）**。
不手写 libav 的 FFI（要逐个对结构体布局，错一个就是内存破坏）：
转码用官方 ffmpeg CLI、流信息用官方 ffprobe 的 JSON，都是进程内直调——对象库由 Rust 直接链接（`rust-core/build.rs`；
主机产线的 libavdevice 与四个框架不能漏，见 AGENTS.md 陷阱 #37）。三件实测出来的事决定了形态：
- **两个 CLI 同进一个二进制，ffprobe 必须自成一套**：fftools 的每个工具自带一份 `program_name` 等全局量，同名定义在
  rustc 恒带的 `-Wl,-dead_strip` 下被 Apple ld 降级成「警告 + 退出码 0」，`ffprobe -version` 打出的是「ffmpeg version」。
  `build_cli/mac/ffprobe_static.sh` 给 ffprobe 按依赖闭包编一套私有副本并给外部符号加前缀，收尾三条自检（AGENTS.md 陷阱 #38）。
- **官方 main 一个进程只能调一次**：ffmpeg 真转码之后再调一次（哪怕只是 `-version`）在清理里解引用空指针；ffprobe 第二次调用
  会带上第一次的 `-show_entries` 选项（n8.1.2 实测；n9.0 的上游源码同样的写法，未实跑——AGENTS.md 陷阱 #39）。所以 `zpack ffmpeg` 透传调完进程即退，**引擎每次调用起一个子进程**
  （`rust-core/src/media/toolprocess.rs`：本可执行文件 + 内部命令 `zpack __ffmpeg` / `__ffprobe`，不进帮助、不打开始日志、
  原生语义照旧）。单文件不变——不释放任何文件、不依赖机器上有没有 ffmpeg；Windows 没有 fork，「拉起自己」两个平台同一个机制；
  顺带拿到崩溃隔离（§8 里「进程内没有崩溃隔离」那条风险就此消掉）。嵌在别的程序里跑引擎的宿主（GUI）用 `ToolRunner::new(CLI 路径)` 指到 CLI。
- **libavutil 的日志回调 / 级别是进程级全局量**：`-version` / `-h` 把回调换成只写 stdout 的 `log_callback_help` 且不还原，
  之后另一个工具的日志全从 stdout 漏出来——调用前复位。
证据：`rust-cli/tests/toolprocess.rs`（用真的 zpack 二进制）连跑两轮「转码 + 两次探测」互不串状态、退出码与 stderr 原样透传；
一个独立的 C 程序（不经 Rust）复现了「不可重入」与修复后的横幅。本机产线前缀仍是 n8.1.2（脚本 2026-11-09 已改 n9.0、产线未复跑），
Rust 版与 Go 完整版链的是同一份静态库，透传输出逐字节一致。
- **遗留**：`zpack ffprobe` 要不要做成公开的透传命令（现在只有内部命令）待用户定；Windows 侧的 ffprobe 对象库与「拉起自己」未上机。

**媒体家族（2026-12-10 已交付，P4 第三件）**。引擎 `rust-core/src/media/`：`probe`（ffprobe 的 JSON → 决策要的事实；34 个夹具逐字段与 Go 对过）
→ `decide`（三级瀑布与容器兼容表）/ `plan`（压缩公式）/ `directives`（`--screen` / `--codec`）/ `preset` / `transform` / `bake` / `info`
（全是可单测的纯逻辑）→ `ffmpeg`（流计划 → 命令行 → 子进程 → 进度 → 清理）与 `extras`（六个剪辑类命令）；CLI 面 `tools/mediacmd.rs` /
`audiocmd.rs` / `mediaextras.rs`。`media` 十六个子命令与 `audio` 三个全部原生，命令面与成功输出契约不变；
`ZPACK_GO_FALLBACK` 当时只剩 office、刻录，以及图片里 HEIC / HDR 家族的输入（后者自第四件起原生）。

- **两个口径**：旋转的角度在决策层是「顺时针为正」（沿用 `media info` 的 `rotation` 字段——ffprobe 报的是逆时针为正，到命令行边界再换算回去）；
  没给目标码率的全编（转格式、换码、烤入、剪辑类）是「质量跟随源 + 源码率封顶」，不是 Go 文档里的「码率跟随源」
  （Go 的从没真正生效：请求 1.47 Mbps 的 hevc 实际只编出 38 kbps）。`compress` 与预设给了目标的照旧对准目标码率，单遍，超出目标按比例降码率重试。
  ——第二条是我的决定，待你确认（§8）。
- **证据**：媒体门禁 190 用例以 Rust CLI 跑全绿（剪辑类一节 24 条与取消一节 3 条是新补的，字幕一节改成断言「文本字幕转 mov_text 保轨、内容读得回」——
  这几节照 Rust 的行为写，拿 Go 二进制跑是 177 / 190）。六个剪辑类命令的产物逐个拿独立参照核过：截图与系统 ffmpeg 同一帧 PSNR 为 inf
  （旋转视频按观看方向出 240x320）；截取逐帧一色的源，输出的第 0 帧是源第 50 帧、第 49 帧是源第 99 帧；封面命令的画面流与音频流直拷
  （MD5 相同）、m4a → mp3 的音频重编；变速保音调（440 Hz 变速后仍 440 Hz，`--pitch-match` 880 Hz，0.25× 两级 atempo）；拼接的静音段 −91 dB。
- **比 Go 多做对的**（逐条写在 `media.txt` 的 skip 理由里，完整的清单在 AGENTS.md「Rust 换栈」P4 第三件）：任何重编都掉帧（75 帧出 72–73）；
  `screenshot` 出纯黑图；`clip` 的产物没有画面；`speed` 丢音轨、不抽帧；`merge` 掉帧且只取基准的音轨；`cover` 的「缩放」只是裁切、
  时长从 2 秒变 25.6 秒；就地压缩把源文件毁掉；立体声转 mp3 出单声道；stderr 漏出 x264 / x265 的统计行；取消不生效。
- **取消**：引擎等子进程的时候看着取消标记——信号只发给 CLI 进程时（GUI 的「停止」、`kill <pid>`）子进程收不到，
  由引擎结束它、清掉临时文件、报「操作已被用户取消」；第二次信号直接退出之前先把子进程结束掉，不留孤儿
  （转码约 0.5 秒内退出，多帧截图 0.08 秒；就地压缩的源文件不动）。**GUI（P5）取消要发 SIGTERM、等它自己收尾；
  SIGKILL 谁也接不住——子进程会成孤儿、临时文件会留下。**
- **差分标记 `# media`**：产物字节不比，取 ffprobe 指纹（容器 / 时长 / 帧数 / 逐流的编码与尺寸），截图取缩略图的均值与方差；
  stdout 打码 size_bytes / bitrate / ratio。夹具由系统 ffmpeg 的 lavfi 现造（`verify/diff-go.d/fixtures-media.sh`，按脚本摘要缓存，
  每个用例整份拷进工作目录——媒体命令的缺省产物落在源旁边）。
- **遗留**：位图字幕进 mp4 / webm 只能丢弃；单遍编码的目标偏差没有系统量过；
  差分与参照核对只在 macOS 上跑过。

### 3.6 GUI：NSH 壳

GUI 是 `rust-gui/` 一个 crate：NSH（Native Shell 0.9，Rust 模式）的壳 + 页面，组件用官方的 `nsh-longbridge`。
它不链接 `rust-core`——起的是 CLI 子进程（§4.3）。

```
rust-gui/src/
  lib.rs          应用根：窗口、字体与主题、退出时请求取消
  shell.rs nav.rs 壳：侧栏分组导航（处理台钉底）、标题条、拖入反馈；24 页的路由
  engine/         接线：定位引擎、起子进程、进度行、结果（从信封里原样切出 data）
  tasks.rs        处理台的看板：登记任务、收事件、落终态、取消与清半成品；run_brief = 不进看板的短命令
  background.rs   不随页面存亡的异步段（NSH 的 spawn 跟着派发方结束）
  compress/       压缩台：plan（输出路径 / 参数，纯函数）+ state + view
  extract/        解压台：plan（体检回读 / 分卷计数 / 参数 / 摘要，纯函数）+ state + view
  toolbox/        加密与编码家族的六页：cipher（加密 / 解密）、keys、base64、hash、random
  toolbox.rs      工具页共用的结果读法与发命令（JSON 信封 / 裸文本 / 哈希的两种信封形态）
  pages/          页面分发（穷举匹配——侧栏上少一页编译不过）、处理台、设置页
  settings.rs     壳自己的偏好（外观、完成后动作），落 NSH 的 Storage
  validate.rs     数值输入的前端校验（从 ui/gui/validate.go 移植）
  convert/        文档家族五页与图片家族三页（音视频的转换页以后也放这里）：pdf（合并 / 提取页 / 旋转 / 页面尺寸）、
                  office（转换引擎的勾选清单）、image（转换 / 压缩 / 新建）、preview（贴在输入字段上方的预览画框）
  convert/mod.rs 转换页共用的底子：一个输入文件、输出位置（缺省源文件旁）、单输入页的骨架（可带画框与自定义提示）、派给处理台、清单的内容判格
  sniff.rs        内容判格（classifyMagic / rejectIfForeign 的移植）与引擎判格的浮出：识别类失败说「格式不支持」，环境缺失不打扰
  paths.rs sizing.rs format.rs   路径与体积量取、人读格式
  ui/             共用小件与反馈语汇（parts）、字段（fields：目录 / 密码 / 完成后动作）、清单行（entry_row）、
                  工具页小件（toolkit：段选 / 只读字段 / 结果行 / 工具 CTA）、配色令牌、SVG 图标、清单拖拽排序
  headless.rs     无头壳测试（cfg(test)）：流程、拖进窗口的文件、拖着排序
```

纪律：

- **厚 UX、薄引擎**：界面在这里，数据一律起 `zpack` 子进程、经 stdout 的 JSON 契约回读；页面代码不含业务规则。
  校验只是前端把关——「GUI 判错的引擎一定也判错」，规则在 `validate.rs`。
- 版式与视觉照 `ui/gui/DESIGN.md`。GUI 交互铁律（AGENTS.md）在 NSH 里的落法集中在一处：可点的三态
  （悬停 + 按下 + 手型）在 `ui/parts.rs`，符号一律 SVG 在 `ui/icons.rs`。
- 页面只收集输入、调 `tasks::launch` 派任务、读信封写摘要；成功输出契约与 CLI 一致，页面不改写它。
- 组件库没有的东西用 NSH 的原生件拼（清单拖拽排序 = 响应者系统 `TouchClaim::on_pan` + 动画值），不引第三方控件。
- 字体全平台内嵌：`rust-gui/scripts/make_fonts.py` 从 `ui/gui/resources/fonts/` 生成四张静态实例（MiSans Z，
  450 / 520 / 630 / 700）与 JetBrains Mono Z——NSH 把字重量化成九档，没有任意字重可填；家族名带 Z，
  免得与用户装的原版同名家族撞车（CoreText 会在「内嵌的脸」和「装在系统里的脸」之间挑错）。

## 4. 契约

### 4.1 CLI（冻结）

stdout 信封、stderr 日志、退出码全部不变。Rust CLI 对 681 个门禁用例必须全绿（2026-12-10 起媒体门禁是 190 用例）：成功路径的 stdout（信封、JSON 键序、浮点写法）与门禁写死的文案（含 zpack 自己的校验错误文案）逐字节一致，旗标解析的怪癖（未知旗标静默忽略、`--help` 恒可用）照旧。因此旗标解析不用 clap，而是把现有手写解析器的语义逐条移植；帮助文本按 cobra 的排版规则移植，以 Go 输出为基准比对。

失败路径的文案不求与 Go 逐字节一致（§3.4 第 5 条）：zpack 自己的中文文案照旧，Go 库的英文原话（`zip: checksum error`、`unexpected EOF`、`archive/tar: invalid tar header`）换成中文要点，每一处在差分里都有 skip 记录。

### 4.2 rust-core 对调用方的接口

```rust
/// 跑一条命令，返回 CLI 会打印的 stdout 字节与退出码（纯函数形态；GUI 不直接调它——见 §4.3）
pub fn run(argv: &[String], hooks: &mut Hooks) -> Outcome;

/// 接到进程的 stderr 与 stdin 跑一条命令（CLI 二进制入口用）
pub fn run_with_process_io(argv: &[String]) -> Outcome;

pub struct Hooks<'a> {
    pub log: &'a mut dyn FnMut(&LogLine),                      // 过程日志（带本地时间，stderr 行的正文）
    pub read_stdin: &'a mut dyn FnMut() -> io::Result<Vec<u8>>, // 需要标准输入的命令才调用
    // 进度走 log 通道（每 5 秒一行）；取消是进程级标记，CLI 入口把 SIGINT / SIGTERM 接到它上面
}
pub struct Outcome { pub stdout: Vec<u8>, pub stderr: Vec<u8>, pub exit_code: i32 }
```

- 命令内部不写流、不退出；CLI 入口负责把 `stdout` 原样写出并 `exit(exit_code)`。
  `Outcome.stderr` 只装 cobra 风格的错误输出（未知命令、旗标错误）；过程日志走 `hooks.log`。
- `zpack ffmpeg` 是唯一例外（透传，原生语义），只属于 CLI。
- 取消是协作式的：命令在进度节点检查 `cancel`，返回「已取消」并按现有纪律删除半成品。
- GUI 不在进程内调它，起的是 CLI 子进程（§4.3）：取消标记与 7z 写入时的 chdir 都是进程级的，同时跑几个任务会互相踩。

### 4.3 壳 ↔ 引擎（2026-12-10 定稿；同日壳从 Tauri 换成 NSH，这一层的接口不变）

壳不链接引擎库。每个任务起一个 zpack 子进程，吃它的输出契约——与 CLI、右键菜单、Agent 调用方是同一条链
（接线代码在 `rust-gui/src/engine/`：定位引擎、起子进程、stderr 逐行转事件、从信封里原样切出 `data`）。

- `Tasks::start(task_id, args, working_dir, sink) -> Task`：起引擎；同一个任务 ID 还在跑时拒绝。`Task::wait() -> Reply`
  等到引擎结束才返回（在阻塞线程上等）；读输出的线程同时把事件送进 `sink`——`Event::Log { time, message }`、
  `Event::Progress { percent, detail }`（进度行同时是一条日志；竖线后面的几段用「·」连起来；没有总量的进度行
  `percent` 是 None）、`Event::Done(Arc<Reply>)`（与 `wait()` 的返回值是同一份）。信号只能在界面线程上写：
  每个任务一条通道，读线程往里塞，界面线程上守着出口的任务逐条落到看板上。
- `Reply { exit_code, data, error_info, stdout, stdout_base64, cancelled }`，没有的字段是 None。`data` 是从信封里
  原样切出来的那段 JSON 文本，不解析再重编：键序、数字写法与引擎的 stdout 逐字节一致（页面读摘要时才解析取值）。
  纯文本 / 二进制输出（`crypto password`、不带 `--output` 的 `base64 decode`）没有信封，改用 `stdout` / `stdout_base64`。
  判定类失败（`test`、`hash --expect`）`data` 与 `error_info` 都有。
- `Tasks::cancel(task_id)`：打上取消标记，等它的那个线程给引擎发 SIGTERM；宽限期（10 秒）内没退再发一次
  （引擎收到第二个信号就不等清理直接走），再过一个宽限期直接结束。实测：压缩进行中取消，引擎 0.05 秒退出、
  stdout 是 `{"is_success":false,"error_info":"操作已被用户取消（半成品已清理）"}`、半成品归档已删。
  壳这一侧：卡片立刻转取消态；引擎退出时再补一刀清半成品（兜住被直接结束的那种）。
- 起不了任务（引擎找不到、任务 ID 还在用）时 `start` 返回那句中文，页面拿去提示。
- `Tasks::start_with_input(…, input)`：把 `input` 喂给引擎的标准输入（文本类工具页用——文本一律走 stdin 而不是 argv：
  引擎把首个不以「-」开头的参数当文本，明文以「-」开头（如 Markdown 列表）时会被当成旗标悄悄跳过；argv 另有平台长度上限）。
  `Tasks::run(task_id, args, input) -> Reply` 是「起一条、等到头」的短命令（阻塞——放阻塞线程上跑）；
  `tasks::run_brief(args, input, done)` 把它包成不随页面存亡的一段，给页面体检与工具页用（不进看板、没有进度）。
- `TaskSpec.working_dir`：引擎的工作目录。依赖「当前目录」的命令必须给——解压台不留 `--output` 时把工作目录设成
  归档所在目录，引擎的智能解压（单根直落、散装包包一层）才落在归档旁。
- 长任务在执行器上等，界面线程不等待；应用退出时请求在跑的引擎停下（`on_app_quit` → `cancel_all`，不等它们收尾）。
- **收尾的任务不随页面存亡**（`background::spawn_detached`）：NSH 的 `spawn` 跟着派发它的那一方结束——从压缩台的钮里
  派发的任务，切到处理台时压缩台一卸就被收回，引擎被半路丢下、卡片永远停在「启动中…」。等引擎退出、收事件、
  等选择框关上、目录体积深查、引擎版本探测，一律挂在独立的 owner 上。
- `zpack ffmpeg` 透传不暴露给页面（§6 第 7 条）。
- 引擎的定位顺序：环境变量 `ZPACK_BIN` → 与壳同目录的 `zpack`（开发态：同一个 `target/` 里）→ 应用包的
  `Resources/zpack`（打包态）→ 仓库的 `target/{debug,release}/zpack`。应用包里要带着引擎（P6 的产线要做这一步）。

**为什么不在进程内直调**（原稿写的是 `invoke("run_command") → rust_core::commands::<同一个函数>`，2026-12-10 改）：
引擎里有三处进程级的状态，GUI 要同时跑几个任务、各自可取消，进程内会互相踩——取消标记是一个进程级的
`AtomicBool`（17 个文件 78 处检查，取消一个等于取消全部；登记「强制退出时要结束的子进程」的位置只有一个）、
写 7z 会 `set_current_dir`、媒体引擎靠 `current_exe()` 拉起自己跑 `__ffmpeg`（在 GUI 进程里拉起的是 GUI）。
再加上 C 库段错误会带走窗口、GUI 二进制要背上整套静态链接。子进程调法没有这些问题，壳也真的是薄壳；
项目最初的说法本来就是这样——「stdout 唯一 JSON 结果 + stderr 日志的输出契约天然是 Agent / 未来 GUI 的协议，
GUI 是经输出契约调用的薄壳，引擎层零感知」。代价是每个任务多一次进程启动（约 10 毫秒）。
两种做法在壳这一侧的调用面一样，要改回去只动 `rust-gui/src/engine/`。

### 4.4 备用：Go 经 C 接口（已实测，默认不用）

仅当某家族被证据证明无 Rust 路径时启用：Go 编成 c-archive / c-shared，导出
`char *zpack_<verb>(const char *request_json, int *cancel, zpack_progress_cb, void *ctx)`，
进度与日志经回调送出，导出函数一律 `recover`。事实见 §5。

## 5. 已实测的事实（mac，2026-12-08）

### 5.1 Rust 库对夹具的覆盖

| 夹具 | Rust 库 | 结果 |
|---|---|---|
| 7z basic / many（中文路径）/ 加密头 | sevenz-rust2（经 unarc-rs） | 与 Go 逐字节一致 |
| rar RAR4（含符号链接）/ RAR5（Best）/ rar4·rar5 加密 | rars（经 unarc-rs） | 与 Go 逐字节一致；混合密码归档 a/b/c 解出、d 报 Invalid password |
| rar 多卷 test.part01.rar | 同上，未接卷提供者 | 报 codec input is truncated——需接 VolumeProvider（2026-12-09 已接：`volume_members` + `extract_volumes_with_links`，多卷夹具一致） |
| zip AES-256（中文名）/ ZipCrypto 六条目 | zip 9.9 | 与 Go 逐字节一致 |
| cab stored / mszip | unarc-rs | 与 Go 逐字节一致 |
| cab LZX（E8 翻译夹具） | lzxd | **与 7-Zip、Go 不一致** |
| cab LZX（E8 翻译夹具） | ms-compress CabinetLzxDecoder | 与 7-Zip、Go 逐字节一致 |
| .Z | salzweg（经 unarc-rs） | 与 Go 逐字节一致 |
| lzip / wim / iso | unarc-rs 不认 | 需各自的库——后来各自选了库并交付（见 §3.5） |
| asar / ar | unarc-rs 不认 | asar 0.3 / ar 0.9 被夹具否决，自写（2026-12-09 已交付，见 §3.5） |

### 5.2 Go ↔ Rust 的 C 接口（备用方案的依据）

| 实验 | 结果 |
|---|---|
| Go 引擎编成动态库（c-shared），Rust 运行期加载 | 通。56.6MB，只依赖系统库；加载 60–240 毫秒；常驻约 18MB |
| Go 引擎编成静态库（c-archive），Rust 可执行文件静态链入 | 通。单文件，只依赖系统库 |
| 跨语言调用与回调 | 8 个 Rust 线程各调 2000 次无误；进度回调全到 |
| 信号处理器归属 | Go 运行时接管 SIGSEGV、SIGBUS、SIGPIPE、SIGURG，宿主不得再动这几个信号 |
| 静态链入所需链接参数 | `-force_load` Go 归档 + libav 全闭包 + 三个内部静态库，最低系统版本 13.0 |

Windows 上的一切都未实测，见 §8。

### 5.3 NSH 壳（2026-12-10，mac）

| 事实 | 依据 |
|---|---|
| NSH 0.9.0（`nsh-core` / `nsh-base` / `nsh-engine` / `nsh-platform-macos`）+ `nsh-longbridge`（git 依赖，`a430e34`）起得来真窗口；十个 crate 都是 Apache-2.0 | `cargo metadata` 的 license 字段；全工作区 534 个依赖里没有 GPL-only 的（带 GPL 字样的只有按 LGPL 用的 wim-format / wim-types 与 ms-compress） |
| 发布版壳 39MB（内嵌字体约 18MB），`otool -L` 只挂系统框架与出厂 dylib | `cargo build --release -p zpack-gui` |
| `spawn` 的任务随派发它的那一方结束 | `nsh-core` 的 `element/ambient.rs`；无头用例实测：从压缩台派发的任务在切页后停在「启动中…」，把修复撤回对应用例确实变红 |
| 无头测试（`nsh-testing`）驱动得了整套流程，真引擎当被调方，10 条用例 5 秒跑完 | `rust-gui/src/headless.rs` |
| 列容器带 `items_start` 时不拉伸子项，整页被挤到最窄一行那么宽 | 真窗口截图（压缩台曾被挤到 369pt 宽） |
| 无头驱动得动指针：`drop_files` 把文件拖到视图上（它或周围最近的一层监听 `onFileDrop` 的收到）、`drag` 拖着一行走、`hover` 悬停 | `nsh-testing` 的 `headless/menus.rs`、`headless/pointer.rs`；无头用例：拖进窗口的文件按页分发、清单拖着排序 |
| 动画值不进无头的样式表：`view_style` 读到的 `bind_opacity` 恒为 1，悬停底色也读不到（静态底色读得到） | 探针用例：压缩台与解压台的移出徽章在静停、悬停之后都报 `opacity: 1.0`；真窗口里静停不出、悬停才浮现 |
| 无障碍改值（`setValue`）只改原生字段，组件的 `on_change` 不来——状态里还是空的 | 真窗口：密码框显示「••」，解压报「需要 --password」；换成真敲键之后解压成功 |
| 组件库的输入框浅色下缺省透明（`input-background` 回落到透明） | 真窗口截图取样：字段内 (251,252,254) 对页面底色 (250,251,253)；theme.json 钉成 `var(--zpack-surface)` 之后是白底描边 |
| 无头读得到静态样式：底色、圆角、描边、光标、字号、版面尺寸与有没有被裁切（`app.observe` 收 `MountItem::ViewStyle`，`span_style` 读文字）；读不到的只有悬停 / 按下的底色与动画值 | `rust-gui/src/headless.rs`：段选的轨道与胶囊、文件字段、主按钮、触发器与面板的宽；手型审计——把段选手型的修复撤回，对应用例变红 |
| 页面函数本体只在搭页面时跑一次：函数体里读信号拿到的是一次性快照 | 文件哈希页的「清空」钮在清单加了文件后不出现；同一个字段再选一个文件屏上还是旧路径——都是无头用例抓到的 |
| 组件库的 `tabs_trigger` 缺省是箭头光标，选中的蓝在轨道里的指示块上（项自己透明） | 无头样式读数：三个段选项都是 `Cursor::Default` |
| 屏幕锁着时电脑操控截不了图，窗口的无障碍树也只剩菜单栏 | 2026-12-10 晚 `CGSSessionScreenIsLocked` 为真：`Screenshot unavailable` |
| 引擎：不留 `--output` 的解压按进程的工作目录做智能解压；带了 `--output` 就直接解进去 | 探针脚本：散装包不留 `--output` 解出 `<基名>/one.txt`，带 `--output out3` 解出 `out3/one.txt` |

## 6. 关键设计决定

1. **Rust 优先，门禁是裁判。** 每迁移一个家族，就让门禁脚本以 `ZPACK_BIN` 指向 Rust CLI 跑一遍。
   压缩产物的字节数与 Go 不同属预期：凡门禁断言里写死了压缩后尺寸的，改成行为断言（能解回、内容一致）。
2. **开发期的进度度量。** `ZPACK_GO_FALLBACK=<Go CLI 路径>` 时，Rust CLI 把还不能原生跑的调用原样转给 Go
   （继承 stdio、透传退出码），于是整套门禁随时可跑，转出去的次数就是剩余工作量。命令全部迁完之后
   （2026-12-10）只剩引擎库缺口这一种情形（写 `.7z` 要官方 7-Zip 静态库，HEIC / HDR 与媒体引擎要 libav）；
   不设该变量时这些调用照常走原生路径，由引擎报「需完整版」。产物里没有这条路径。
3. **契约层自写。** 信封编码逐字节对齐 Go `encoding/json/v2`（键序 = 声明序、不转义 HTML、
   非 ASCII 原样）；浮点写法用门禁里的实例驱动，不靠读文档。
4. **容器与编解码选型**见 §3.5。原则：许可宽松、纯 Rust 优先；C 库只在别无选择时用（libzstd、
   libbz2 有纯 Rust 替代时优先纯 Rust）。
5. **官方 C 引擎保留。** 7z 写入（用户定案「全量接入官方 C」，2026-12-09 再次确认「要官方」）与
   ffmpeg CLI 直调是 C/C++ 静态库，不经 Go，Rust 直接链接。压缩率与功能以 7z.exe 为准，Rust 侧只做编排。
   **FFmpeg 的接法（2026-12-10 定案；当日用户问「最好的就是现在是吗」并要求更新本节，现行方案按此记录）：编进来，不用 Rust 绑定。** 三种方式比过：
   - **Rust 绑定**（`ffmpeg-next`、`ffmpeg-the-third` 这类 crate，经 FFI 调 libav 的库 API）——没用。FFI 层全是 unsafe；
     版本钉死（每个 release 对应一个 FFmpeg 版本）；AVFrame / AVCodecContext 上百个字段要逐个对布局，错一个就是内存破坏；
     转码编排（线程、滤镜图、像素格式协商）得自己写——Go 版经 go-astiav 写了近 900 行引擎代码。
     绑定给的只是更底层的接口，却要把 ffmpeg CLI 已经做好的编排重写一遍。
   - **编进来（现行）**——官方 ffmpeg / ffprobe 的 main 改名后作为静态对象库，由 Rust 直接链接。代价：二进制大——
     静态的 libav 家族与编码器占大头（debug 构建 35.1MB → 75.9MB，多了约 40MB；发布档 49.9MB——Go 完整版带着同一套库是 65MB）；
     另有两条实测限制（见 §3.5「媒体引擎的调用方式」），其中「main 一个进程只能调一次」让引擎每次调用多一次进程启动
     （实测约 10 毫秒，对转码可忽略）。换来的是单文件、官方口径、Rust 侧零编排代码。
   - **起外部 ffmpeg 子进程**（`std::process::Command` 调机器上的 ffmpeg）——没用。依赖用户装没装、版本不一，破坏单文件。

   zpack 的目标是单文件、官方、功能全覆盖——按这三条衡量，现行方案最合适。
   什么时候才值得换绑定：要在 Rust 里逐帧做像素级处理、CLI 的滤镜表达不了的时候；目前没有这种需求
   （HEIC / HDR 的像素解码经 ffmpeg 子进程的 rawvideo 管道取像素即可，不走 libav FFI）。
6. **版式。** 照 `ui/gui/DESIGN.md`（MyGo GUI 定稿的布局与视觉），导航保留左侧分组栏：二十多个页面分 6 组，
   顶部导航放不下。NSH 壳按它逐页移植；量取自 DESIGN.md，与 Go 代码不一致处以 DESIGN.md 为准（§8「待你确认」第 8 条）。
7. **`zpack ffmpeg` 透传只属于 CLI。** 它透传原生 stdio、一个进程只能调一次，GUI 不暴露。
8. **GUI 用 NSH，不用 Tauri + React**（2026-12-10 用户定案）。壳与页面都是 Rust：一条工具链、一个二进制，
   不带 WebView 运行时与 Node 依赖树（原方案里 webview 依赖私有仓库 expub-suitekit、公开仓库的外部贡献者构建不了前端，
   这个问题随之消失）。组件用官方的 `nsh-longbridge`，组件库里没有的（清单拖拽排序）用 NSH 的原生响应者系统自己拼。
   代价见 §8：框架很新，Windows / Linux 的平台后端没上机。
9. **门禁是裁判，差分是探照灯。** `verify/diff-go.sh` 把同一条 argv 分别喂给 Go 与 Rust 两个二进制，
   比较退出码、stdout 字节、stderr（去掉时间戳）与运行后的落盘文件；用例在 `verify/diff-go.d/`。
   门禁只覆盖写死的期望，差分回答「Rust 与 Go 参照差在哪、是不是有意差」。新移植一个家族就补它的用例；
   已知差异用 `# skip <原因>` 标出，随机输出用 `# random`（只比退出码与行数）。
   2026-12-08 实测：674 条一致，跳过 7 条（版本号取自各自构建提交 ×1、未迁移命令 ×2、
   Go 在 arm64 上 float64→int64 饱和截断的架构怪癖 ×4——amd64 的 Go 与 Rust 输出相同，Rosetta 实测）。
   2026-12-09 读侧 `archive-read.txt`：299 条，225 条一致、74 条 skip（62 条有意不同 + 12 条尚未迁移）；
   同日 7z / rar 原生后 374 条：253 条一致、121 条 skip（114 条有意不同 + 7 条尚未迁移：cab / wim / iso / ar / asar）。
   同日 cab 原生后 396 条：258 条一致、138 条 skip（132 条有意不同 + 6 条尚未迁移：wim / iso / ar / asar）；cab 的 18 条 skip 审计全部确实不同。
   同日 wim 原生后 417 条：258 条一致、159 条 skip（155 条有意不同 + 4 条尚未迁移：iso / ar / asar）；wim 的 23 条 skip 审计全部确实不同。
   同日 iso 原生后 439 条：263 条一致、176 条 skip（174 条有意不同 + 2 条尚未迁移：ar / asar）；iso 的 23 条 skip 审计全部确实不同。
   同日 ar / asar 原生后 489 条：268 条一致、221 条 skip（全部是有意不同，读侧不再有尚未迁移的格式）。
   同日写侧（compress / convert / bench）后**七份用例文件合计 1363 条：1092 条一致、271 条 skip**——`compress.txt` 96 条（81 / 15）、
   `convert.txt` 85 条（58 / 27）、`bench.txt` 12 条（10 / 2），skip 全部是有意不同；全量 skip 审计 269 条全部确实不同
   （另 2 条是管道文件用例，Go 读 FIFO 会永远卡住，跑不了）。
   写侧多了 `# archives` 标记：压缩产物的归档字节不比（deflate 实现不同），产物各自由 Rust 二进制解开后比「清单 + 内容 + 权限」，
   stdout 打码 size_bytes、stderr 打码字节数。`# random` 改成只比退出码、stdout 行数与 stderr 第一行（bench 的过程日志是计时）。
   同日第一次跑**全量** skip 审计（此前只审过当次新增的），抓出 5 条其实一致的陈旧 skip——4 条「首尾相接的多成员流」
   （Go 也全部解出，当初记错了）和 1 条 ar 的 `list`（未迁移文案与 Go 的「暂不支持」逐字节相同）——都已摘掉。
   **只审当次新增的 skip 不够，攒一批就跑一次全量。**写侧完成后的第二次全量审计又抓出 1 条——`contract.txt` 的
   `$Z --help=false compress`，当初因 compress 没迁移而 skip，迁移之后两边一致，已摘掉。
   写侧差分照出两件事。一是 **Go 二进制读管道文件会永远卡住**：含 `mkfifo` 的用例不能拿去跑 Go，审计时要把那一条用例
   （SETUP + 命令）整条剔掉——只剔 SETUP 不剔命令，命令在空目录里跑，两边一起报「路径不存在」，就成了假的「陈旧 skip」。
   二是**比对时好时坏先怀疑产品自己不确定**：同一条「密码错的加密 zip」命令连跑 6 次，Rust 点名了 3 个不同的条目——
   并行解压时谁先失败就报谁。已改成按归档顺序报最靠前的失败（`archive/container.rs` 的 `FailureRecord`）。
   **skip 不是后门**：把 skip 行去掉标记单独跑一遍，必须条条都不一致（2026-12-09 实测 52 条 7z / rar 的 skip 全部确实不同）；
   某条其实一致就该把 skip 摘掉。
   两条 harness 纪律：**夹具构建失败必须是响亮的失败**（SETUP 退出码非 0 → 报 ERROR 并计失败；曾经被
   `>/dev/null 2>&1` 吞掉——夹具没造出来时两个二进制一起报「路径不存在」，看起来完全一致）；
   动过 harness 或夹具脚本后先拿一条必然不一致的用例自检，再信全绿的结果。
   自检要放进脚本本身、不过就退出（2026-12-09 比对 ar / asar 的临时脚本连出两次假全绿：一次 zsh 下没加引号的
   变量不分词、整条命令成了一个参数，一次占位符没代入样本名——两边一起报「路径不存在」，输出全是 SAME）。
   「SETUP 失败要响亮报错」当天就照出 P1 的 10 条假一致（复跑其余三份差分文件时发现）：连写的 SETUP 只有最后一行
   生效（`hash --check` 的五个清单、genkey 的预置密钥与只读目录没造出来），3 条 `skill --install` 的 SETUP 里取不到
   `$WORK`。已修：连写的 SETUP 并成一行（`&&`），harness 给 SETUP 行导出 `$WORK`；修完 674 条全一致。
   图片（2026-12-09）：`image.txt` 187 条——142 条一致、45 条 skip（全部是有意不同或尚未迁移：HEIC / HDR 的像素解码等 P4）；
   **八份用例文件合计 1550 条：1234 条一致、316 条 skip**（其中 2 条是 Go 读 FIFO 会卡死的管道文件用例），全量 skip 审计 314 条条条确实不同（审计只跑 skip 行，连同各自的 SETUP）。
   图片多了两个标记：`# images`（产物字节不比——无损格式各自由 Rust 二进制转成 PNG 取像素哈希，jpg / gif 只比格式与尺寸；
   stdout 的字节数与 ratio 打码）与 `# images-dims`（缩放 / 拼接：两边重采样实现不同，只比格式与尺寸）。夹具里的样本是真实工具产出的，
   base64 内嵌在 `fixtures-image.sh` 里，harness 不依赖机器上装没装这些工具。
   harness 的自检从此写进脚本本身、不过就退出 2（此前只是纪律，临时脚本连出过假全绿）。魔数嗅探从 python 换成 `od` 之后
   （归档用例每条从 5.6 秒降到 2.6 秒），自检当场抓出两个错：WebP 模式里 `?` 少写一半、7z 的魔数 6 字节只读了 5 个——
   嗅探失效时用例不会报错，只会静默退化成逐字节比产物，所以自检里把七种归档与十种图片的文件头逐个认一遍。
   PDF（2026-12-10）：`pdf.txt` 183 条——114 条一致、69 条 skip（全部是有意不同）；**九份用例文件合计 1733 条：1348 条一致、385 条 skip**
   （其中 2 条是 Go 读 FIFO 会卡死的管道文件用例），全量 skip 审计 383 条条条确实不同。
   PDF 多了两个标记：`# pdfs`（产物字节不比——与两个实现都无关的 pymupdf 取指纹：页数 / 逐页框与角度 / 文字 / 链接 / 书签 / 命名目的地 /
   表单域 / 渲染摘要，stdout 打码 size_bytes）与 `# pdfs-near`（resize：两边摆放矩阵的写法不同，24 dpi 灰度逐页比像素，容差 0.2%）。
   自检同样写进脚本本身：指纹恒定、读不出来、渲染随机、比对器恒通过——四种坏法都要让自检退出 2；容差本身拿两份合成样本自检
   （1000 字节里差 1 个在容差内、差 10 个超容差）。这一轮 harness 自己出过的错（都被自检或复核抓出来）：`pdfcompare.py` 结尾写的是 `main()`
   而不是 `sys.exit(main())`（报了问题也退出 0）；`self_check` 落到函数末尾、返回的是上一步 `diff` 的状态；近比对的目录名两边对不上。
   **探查脚本不在 harness 里，自检更不能省**：早期一次探查往只读的夹具缓存里写了 10 个 `*-extract.pdf`（缺省产物落在源文件旁边，`fx/` 是指向缓存的
   软链接）——这类用例的 SETUP 先把夹具拷成 `src.pdf`；探查脚本先在用例同款布局里跑一遍自检（两侧子目录里预先挂好 `fx`，夹具脚本的
   `ln -s` 会失败、后面的 `cp` 不执行，两边一起报「路径不存在」）。**比对结果对不上号时先把每条用例的 SETUP 打出来**：
   `$Z pdf resize src.pdf --size a4` 这一条命令带着不同夹具出现了十几次，凭位置猜是哪份夹具猜错过一次
   （把 offset.pdf 的差异当成 wide.pdf，单独重跑却「一致」）。渲染比对过线时把不一样的像素画成图、算包围盒再下结论——
   offset.pdf 的 0.21% 是一段源文件里画在页面框之外的矩形被 Go 搬进了白边，不是抗锯齿噪声。
   ffmpeg 透传（2026-12-10）：`contract.txt` 102 条——98 条一致、4 条 skip。新增 7 条：5 条透传（用法 JSON / 横幅 / 帮助 /
   未知选项的报错与 Go 逐字节一致，两个二进制链的是同一份静态对象库；真转一遍标 `# random`，帧率与用时是随机数；
   ffmpeg 的报错信息里带指针地址，这类用例进不了差分），2 条内部命令 `__ffmpeg` / `__ffprobe`（Rust 侧有意不同：Go 没有，
   按 unknown command 报错）。**九份用例文件合计 1740 条：1353 条一致、387 条 skip**（其中 2 条是 Go 读 FIFO 会卡死的管道文件用例），
   全量 skip 审计 385 条条条确实不同。
   补全（2026-12-10）：`contract.txt` 232 条——229 条一致、3 条 skip（补全相关新增 130 条，摘掉 1 条陈旧 skip：
   `completion bash --no-descriptions=false`）；**九份用例文件合计 1870 条：1484 条一致、386 条 skip**（其中 2 条是管道文件用例），
   全量 skip 审计 384 条条条确实不同。（上一段当时记的「100 条——98 一致、2 skip」少数了两条 skip，已按提交 ae1bbe6 的实际行数更正。）
   补全是协议类的移植，手写用例有盲区：176 条全过之后另做了**网格对比**——不在 harness 里的临时脚本，把 `__complete` 的参数当成
   「命令路径 × 词表」的笛卡尔积逐条喂给两个二进制（两词：14 条路径 × 40×40；三词：5 条路径 × 12³；每轮 2.2 万到 3.1 万条），
   比退出码 / stdout / stderr。它照出五类手写用例没想到的真差异（见 §7 P4）。两个坑：开始日志的时间戳跨秒会让每一条都不一致
   （先去掉那一行再比——第一轮 597 条「不一致」全是这个）；自检的探针写死了「带说明」的输出形态，换成不带说明的变体时探针自己先失败。
   协议类的东西（补全、旗标解析、帮助路由）移植完都值得这样扫一遍：几分钟机器时间，换的是对「我没想到的输入」的覆盖。
   媒体（2026-12-10）：`media.txt` 277 条——182 条一致、95 条 skip（全部是有意不同）；**十份用例文件合计 2147 条：1666 条一致、481 条 skip**
   （其中 2 条是 Go 读 FIFO 会卡死的管道文件用例），全量 skip 审计 479 条条条确实不同。
   媒体多了标记 `# media`：产物字节不比（编码器实现不同），各自由 ffprobe 取指纹（容器 / 时长 / 帧数 / 逐流的编码与尺寸），
   截图由系统 ffmpeg 算 32×32 灰度缩略图的均值与方差（纯黑图与有画面的图分得开），stdout 打码 size_bytes / bitrate / ratio，
   指纹按文件内容的 md5 缓存。**审计要按这一家族自己的口径审**：原始字节比 99/99 不一致，指纹级是 95 不一致 + 4 一致——
   那 4 条只差在过程日志，skip 摘掉才算对。这一轮 harness 自己出过的错：ffprobe 的 `format_name` 是带引号的 CSV 字段、按逗号切会切错；
   Go 的日志器给引擎的噪声行加了时间戳，「只留带时间戳的行」滤不掉它们；自检函数里用了只在主循环里赋值的变量；
   产物用例漏标 `# media` 会退化成逐字节比，报一堆假 DIFF。取消没有差分用例（要后台起进程再发信号）——它在门禁与两个测试二进制里。
   图片的 HEIC / HDR 与长尾（2026-12-10）：`image.txt` 256 条——161 条一致、95 条 skip（全部是有意不同；原先 8 条「尚未迁移」
   换成真样本的用例，另加 77 条，其中 58 条 skip）；**十份用例文件合计 2216 条：1685 条一致、531 条 skip**（其中 2 条是管道文件用例），
   全量 skip 审计 529 条条条确实不同。**skip 审计从此是仓库里的工具
   `verify/diff-audit.py`**：抽出全部 skip 用例、去掉标记重跑，必须条条不一致；产物按家族自己的口径比（图片 / 媒体 / PDF / 归档的产物行
   补上家族标记——否则「PNG 编码器不同」这类字节差异就能让一条过时的 skip 看起来仍然成立）；自检不过退出 2。
   这一轮探查脚本自己出过的错：样本拷到了工作目录根下、命令却写着 `fx/…`，两个二进制一起报「路径不存在」——
   116 条「全不一致」连对照组都不一致才看出来；生成用例时把 SETUP 写成了两行，那条用例没了夹具、第二行成了缺 `$Z` 的用例
   （harness 报 WARN）；别对夹具缓存跑 `image compress`——Go 失败时无条件删缺省输出（就是源文件）。
   office（2026-12-10）：`office.txt` 72 条——37 条一致、35 条 skip（全部是有意不同）；**十一份用例文件合计 2288 条：1721 条一致、
   567 条 skip**（其中 2 条是管道文件用例），全量 skip 审计 565 条条条确实不同。
   刻录（2026-12-10）：`burn.txt` 16 条——9 条一致、7 条 skip（全部是有意不同：开发机上没有光驱，Go 白做一遍镜像去问 hdiutil、
   Rust 先看有没有刻录机）；`archive-read.txt` 增 3 条 skip（hadris 造的镜像 `rr-nm.iso`：Rust 用 Rock Ridge 的 NM 原名、保符号链接）。
   **十二份用例文件合计 2307 条：1730 条一致、577 条 skip**（其中 2 条是管道文件用例），全量 skip 审计 575 条条条确实不同。
   「尚未迁移」这一类 skip 自此没有了。刻录流程没有差分用例（要真的刻录机）——它在 rust-core 的单测里用假引擎走通，
   做出来的镜像在 `rust-cli/tests/burn.rs` 里拿自家读取层读回核对。
   `burn` 的帮助文案（2026-12-11，引擎小修四）：照 Rust 引擎的现状改写，补 3 条 skip（`burn` 的用法、两处 `burn --help`）；全量差分 1724 条一致、skip 审计 584 条条条确实不同。
   归档校验与嗅探（2026-12-11，引擎小修五）：`test` 校验途中一次 Ctrl-C 就停（此前 `io::copy` 对取消检查点原地重试、空转不退）；压缩壳在解出一个头块之前就坏了报损坏而不是「暂不支持」；单文件压缩流也校验；`list` / `info` 对单文件流说清楚没有内容清单。差分补 7 条用例、8 条原有用例转 skip；全量差分 1716 条一致、skip 审计 599 条条条确实不同。
10. **Rust 代码按社区惯例写。** 标识符 snake_case（不沿用 Go 的 camelCase）；对照 Go 源码的是行为、
    报错文案与测试，不是结构。`cargo fmt`、`cargo clippy --all-targets -- -D warnings`、`cargo test`
    全绿才算完。
11. **GUI 起引擎子进程，不在进程内调引擎库**（2026-12-10；理由见 §4.3）。壳只有一层接线代码，不含业务规则。
    验收三道：引擎层的单测（`cargo test -p zpack-gui`，脚本冒充引擎，两条拿真引擎端到端）；**无头壳测试**
    （`rust-gui/src/headless.rs`：桌面形态起一整套壳，经屏幕上的文字与选择器把流程走一遍——空态、选文件、
    建任务到收尾、失败、取消不留半成品、校验、换页、设置落盘；要先 `cargo build -p zpack`，真引擎当被调方）；
    真窗口核对（颜色、间距、原生手势无头证不了——用电脑操控驱动真鼠标，改过的交互都要过一遍）。
    新写的用例要有牙齿：把修复撤回跑一遍对照组，它必须变红。

## 7. 阶段与验收

**P0 设计与实验**（本文与 §5）

**P1 骨架与契约层**

- 内容：根 Cargo 工作区；`rust-core::contract`（信封、旗标解析、帮助、日志行）；`rust-cli`；
  开发期转交；门禁脚本支持 `ZPACK_BIN`；纯逻辑命令（skill / json / base64 / hash / crypto）。
- 验收：这些命令的门禁用例以 Rust CLI 跑全绿；`cargo test` 全绿；Go 门禁不受影响。
- **状态（2026-12-08）：已完成。** 三门禁以 Rust CLI 为前端 378 / 113 / 156 全绿（未迁移命令转交 Go）；
  `cargo test` 24 + 9 全绿；差分 674 条一致。帮助文本的素材在 `rust-core/src/contract/catalog.rs`
  （由 `gen_catalog.py` 从 `rust-core/tests/golden/help/` 生成，改了命令的 Use / Short / Long 就重抓 golden）。
  当时留的遗留——`zpack completion <shell>` 的脚本生成——已于 2026-12-10 在 P4 移植。

**P2 归档家族**

- 内容：compress（zip / tar / tar.gz / tar.xz / tar.zst / tar.bz2 / 7z、分卷、加密、忽略规则）；extract / list / test / info
  的全部读格式；convert；bench。
- 验收：verify.sh 中归档相关用例以 Rust CLI 跑全绿；Rust 产物与 7-Zip / unzip 互通。
- **状态（2026-12-09）：P2a + P2b 读侧已完成**——zip / tar 系 / 单流压缩 / `.001` 分卷 / uuencode（P2a）与
  7z / rar / cab / wim / iso / ar / asar（P2b）的 `extract / list / test / info` 全部原生（见 §3.5），读侧不再有
  转给 Go 的读命令。
  **P2c（2026-12-09）：已完成——写侧原生，归档家族全部走 Rust。** compress（zip / tar 五壳含 bz2 / 7z 直链官方静态库）、convert、bench
  已原生（见 §3.5）；三门禁 378 / 113 / 156 全绿；`cargo test` 182 + 9 + 11 全绿（7z 的真调用在单独的测试二进制里——引擎要 chdir）；差分见 §6 第 9 条。
  `ZPACK_GO_FALLBACK` 只剩媒体、图片、PDF、office、刻录、ffmpeg 透传与 completion 在用；归档家族里唯一的回退情形是
  「写 `.7z` 而本平台没有官方静态库」。遗留：rar 的 GBK 条目名无夹具；写侧在 Windows / Linux 上零实测。

**P3 图片与 PDF**

- 验收：verify-image.sh 113 用例全绿；pdf 用例全绿。
- **状态（2026-12-09）：图片已原生**（`rust-core/src/image/` + `tools/imagecmd.rs`，见 §3.5「图片家族」）——图片门禁 113 用例以
  Rust CLI 跑全绿，差分 `image.txt` 142 条一致、45 条 skip；HEIC / HDR / AVIF / JXL 的像素解码等 P4 经 ffmpeg 子进程再接
  （P4 第四件已接上）。
  **PDF（2026-12-10）：已原生**（`rust-core/src/pdf/` + `tools/pdfcmd.rs`，见 §3.5「PDF 家族」）——三门禁 378 / 113 / 156 全绿；
  差分 `pdf.txt` 183 条：114 条一致、69 条 skip（全部有意不同）。**P3 完成**；`ZPACK_GO_FALLBACK` 只剩媒体 / 音频、office、刻录、
  ffmpeg 透传、completion，以及图片里 HEIC / HDR 家族的输入。

**P4 媒体、音频、office、刻录**

- 内容：官方 ffmpeg CLI / ffprobe 的进程内直调（Rust 直链对象库）+ `media/` 决策逻辑移植；office；burn；ffmpeg 透传；completion。
- 验收：verify-media.sh 307 用例全绿（交付时 156；剪辑类与取消两节随媒体引擎补到 190，HEIC / 透明通道 / 图片长尾一节随图片引擎补到 246，office 的优先级 / 点名一份安装 / detect 随 office 家族补到 307）；其余命令门禁全绿。
- **状态（2026-12-10）：首件已交付——`zpack ffmpeg` 透传原生，媒体引擎的调用方式定案**（见 §3.5「媒体引擎的调用方式」）——
  三门禁 378 / 113 / 156 全绿；`cargo test` 311 + 9 + 11 + 4 全绿；差分 `contract.txt` 102 条——98 条一致、4 条 skip（新增 7 条）。
  **第二件：`completion` 与补全协议原生**——四种 shell 的脚本是 cobra 模板（Go 二进制的输出逐字节内嵌，`--no-descriptions` 只改回调命令那一行），
  隐藏命令 `__complete` / `__completeNoDesc` 照 cobra v1.10.2 的 `getCompletions` 移植；cobra 的原码在本机 Go 模块缓存里，改之前对着看、别凭记忆。
  手写用例 176 条全过之后，两个二进制的网格暴力对比（每轮 2.2 万到 3.1 万条 argv）照出五类真差异（`__complete` 自己也是命令树上的命令、
  `--` 之后调的是命令自己的补全函数、关了旗标解析的命令 `--` 关不掉旗标补全、Find 命中 `__complete` 时改写「被哪个名字调用」、
  共用的环境变量是 `COBRA_COMPLETION_DESCRIPTIONS`），都改对之后八轮网格全一致——**手写用例有盲区，协议类的移植要拿网格对比扫一遍**。
  三门禁 378 / 113 / 156 全绿；`cargo test` 321 + 9 + 11 + 4 全绿；差分见 §6 第 9 条。
  `ZPACK_GO_FALLBACK` 只剩媒体 / 音频、office、刻录，以及图片里 HEIC / HDR 家族的输入。
  **第三件：媒体与音频引擎原生**（见 §3.5「媒体家族」）——`media` 十六个子命令与 `audio` 三个全部走 Rust，命令面与成功输出契约不变；
  三门禁 378 / 113 / 190 全绿；`cargo test` 391 + 9 + 11 + 1 + 5 全绿；差分见 §6 第 9 条。
  `ZPACK_GO_FALLBACK` 只剩 office、刻录，以及图片里 HEIC / HDR 家族的输入。
  **第四件：图片的 HEIC / HDR 像素路径与 TIFF / JPEG 长尾交给内置 ffmpeg**（见 §3.5「图片家族」）——三门禁 378 / 113 / 246 全绿；
  `cargo test` 438 + 9 + 1 + 11 + 1 + 7 + 1 + 5 全绿；差分见 §6 第 9 条。`ZPACK_GO_FALLBACK` 只剩 office、刻录。
  **第五件：office 家族原生**——`office convert` 与新子命令 `office detect` 走 Rust，内置引擎是 `office_oxide` crate；`ZPACK_GO_FALLBACK` 只剩刻录。
  三门禁 378 / 113 / 307 全绿；`cargo test` 464 + 9 + 1 + 11 + 1 + 1 + 7 + 11 + 5 全绿；差分 `office.txt` 72 条：37 条一致、35 条 skip（审计条条确实不同）。
  **设计（2026-12-10 用户定案，详见 AGENTS.md「Rust 换栈」第五件）**：①保真度不追——不经官方软件不可能 100%，用最成熟的库当内置、要保真用本机装的套件（各家效果不同，由用户选）；
  ②**引擎单独写函数、内部不按引擎 if 分支**：每个引擎是一对同签名函数——探测 `fn(&Probe) -> Found`（装了哪几份：路径、版本、能不能用）与转换 `fn(&Install, 输入, 输出, &Request, Log)`；
  调度 `office::convert` 对优先级列表的每一项「探测 → 选一份 → 转换」，不看是哪个引擎；③**探测不扫盘**：mac 问 Spotlight、Windows 问注册表与 Program Files、Linux 问 PATH 与固定位置，装了几份不影响耗时；
  ④装了多份时全部列出，`引擎=路径` 点名一份，不点名用排最前的。**GUI 接线时要做的**：拿 `office detect` 的 JSON 画「装了什么」，勾选排序后拼成 `--engine-priority`。
  遗留：mac 上 Microsoft Office 的自动化会弹「授予文件访问权限」（沙盒），成功路径没跑通——用户定案不用管（2026-12-10「问题不大」），不做绕法；Windows 与 Linux 的探测分支未上机。
  **第六件：刻录家族原生**（详见 AGENTS.md「Rust 换栈」第六件）——镜像制作走纯 Rust 的 hadris（用户定案「有专业 Rust 库就不复刻 Go」；
  有超过 4 GiB 的文件自动改做 ISO + UDF 桥，因为 Apple 的 makehybrid 把这种文件静默截成 4 GiB−1 字节）；刻录本体没有 Rust 库，
  走各平台的系统引擎（mac 枚举直接调 DiscRecording、刻录调 hdiutil / drutil；Linux 调 xorriso；Windows 未接）。
  「命令没迁移」的转交情形随之消失，`ZPACK_GO_FALLBACK` 只剩引擎库缺口。三门禁 378 / 113 / 307 全绿；485 + 2 + 8 + 1 + 11 + 1 + 4 + 1 + 7 + 11 + 5 全绿；
  差分 `burn.txt` 9 条一致、7 条 skip（有意不同）。顺手修了 ISO 读取层：主树带 Rock Ridge NM 的条目用 NM 原名、
  只在主树里的符号链接也收进来（与 mac 内核挂载、bsdtar 一个口径）。
  **P4 完成**。遗留：刻录那一步没有硬件可验；Linux 的 xorriso 分支未上机；Windows 未接。
  下一步：P5。

**P5 GUI 对等（NSH）**

- 内容：壳（窗口、侧栏导航、处理台、设置）+ 接线；页面按 `ui/gui/DESIGN.md` 逐页移植（24 页）。
- 验收：页面清单逐页对等；可点元素的反馈矩阵在新 UI 里重做（悬停 + 按下 + 手型，符号一律 SVG）；
  每页有无头壳测试，改过的交互在真窗口里用真鼠标核对过。
- **状态（2026-12-10）**：Tauri + React 的方案已退役——引擎接线那一件随壳一起在 NSH 里重写（接口见 §4.3）。
  **第一件（NSH）——壳 + 压缩台——已交付**：脚手架（NSH 0.9.0 + `nsh-longbridge` + theme.json + 内嵌字体）、
  引擎接线、壳（自绘标题栏、分组侧栏、处理台钉底、拖入反馈、品牌水印）、处理台、设置页、压缩台
  （清单拖拽排序、悬停换移出徽章、保存位置、包名 + 格式、完成后动作、高级设置折叠卡：压缩级别 / 密码 / 分卷校验）。
  **第二件（NSH）——解压台——已交付**：拖入 / 选择归档 → 引擎体检（格式、文件数、解压后的体积、是否加密、分卷数）→
  解压位置 / 解压密码 / 完成后动作 → 处理台。与 Go 版的一处有意不同：解压位置留空时不带 `--output`、工作目录设到
  归档所在目录，智能解压真生效（散装包在归档旁包一层）；Go 版恒带 `--output`，散装包会把文件洒在归档旁边。
  共用的底子一并立起来：字段（目录 / 密码 / 完成后动作）、清单行、引擎判格的浮出、短命令与标准输入、按页分发拖入。
  `cargo test -p zpack-gui` 94 条全绿（含 16 条无头壳测试）；真窗口（mac）核对过空态、体检行、悬停徽章、
  智能解压、加密归档、分卷集、系统的选择框、压缩台重构后的字段。
  **第三件（NSH）——加密与编码家族六页——已交付**：生成密钥 / 加密 / 解密 / Base64 / 文件哈希 / 随机生成。
  段选用组件库的 `tabs` 配 zpack 令牌（浅灰轨道 + 选中品牌蓝胶囊），字符集多选用 `dropdown_menu` 的勾选项 + 子菜单，
  加解密页的输入文件与钥匙字段各自成拖放区。与 Go 版的有意不同：相对的输出位置按输入旁算（密钥按家目录算）、
  迟到的结果不挂到改过的输入上、拖进文件字段的文件夹当场说一声、哈希算法多一档 SHA224。
  顺手修了 Go 版的缺陷：`hash --expect` 的信封没有 `files` 数组，Go 的 GUI「期望值」从来没显示过结果。
  `cargo test -p zpack-gui` 132 条全绿（25 条无头壳测试）。**像素级核对没做成**（屏幕锁着，见 §8）：
  无头的样式读数守住了配色 / 尺寸 / 字号 / 手型 / 长路径不裁切，悬停 / 按下 / 拖悬高亮 / 菜单观感 / 深色模式仍待真窗口。
  **迁 GUI 时顺带修的两处引擎缺陷**（2026-12-10）：加解密的 `--output` 与输入 / 密钥是同一个文件时静默覆盖源文件（现在拒绝）；
  解压失败 / 取消之后留一地空目录（现在把这一轮才建出来、还空着的目录收走，原有的目录与已写出的文件不动）。
  verify 门禁 378 → 386，差分各补 skip 用例；详见 AGENTS.md「引擎小修」。
  **做图片页时探查引擎撞见的第三处（2026-12-10）**：图片尺寸没有上限——`image new 1e9x1e9` 分配失败进程直接中止（exit 134、stdout 零字节），
  `infx4` 占着内存不回头，`image resize` 同样。新建 / 缩放 / 拼接共用一张上限（每边 65535 像素、总计 5 亿像素），非有限数在解析处就拒；
  图片门禁 113 → 124。详见 AGENTS.md「引擎小修二」。
  **第四件（NSH）——文档家族五页——已交付**：PDF 合并 / 提取页 / 旋转 / 页面尺寸 / Office 转换。转换页的底子一并立起来
  （`convert/mod.rs`：一个输入文件、输出位置缺省源文件旁、单输入页的骨架、派给处理台、清单的内容判格），图片与音视频的转换页接着用。
  Office 转换的「转换引擎」卡是 `office detect` 的清单：勾上的按勾选先后拼 `--engine-priority`，装了的安装不管源文件这一族时灰着；
  勾的是引擎不是安装（`引擎=路径` 点名的那一份引擎不按族校验，界面上不暴露）。无头用例照出两件事并修掉：下拉、目录字段的
  「选择」钮、显示密码是箭头光标（手型审计扩到十四页）；toaster 缺省停在右下角、压着主按钮（改停顶边正中）。
  `cargo test -p zpack-gui` 156 条全绿（32 条无头壳测试）；像素级核对仍欠（屏幕锁着，§8）。
  **第五件（NSH）——图片家族三页——已交付**：图片转换 / 图片压缩 / 新建图片。**预览画框**（`convert/preview.rs`，转换与压缩页共用）贴在输入文件字段上方（用户定案：不设独立的「预览」行），200 高、宽按 4:3（撑满内容列会有 400 多点高，主按钮被挤出首屏），Contain 保横纵比，点一下在文件管理器里显示，悬停描边亮品牌蓝、按下泛悬停底；图片由 NSH 的 `image()` 从路径读，读不出来换文件图钉；像素尺寸问引擎（`image info`，带 EXIF 方向的折成观看态），左列提示「W × H px」。**压缩只压得了 JPG**：是不是 JPG 按文件内容认（`sniff::is_jpeg`——`.jpeg` 与没有扩展名的 JPEG 都算，改名的 PNG 不算），清单里其余的**不派任务**、一条提醒横幅说明白；目标体积四档 + 自定义；策略是组件库的单选组排两列（先缩尺寸 / 只缩尺寸 / 先降画质 / 只降画质，说明照引擎的实际做法写）；任务卡摘要「`<产物> · <压后体积>（原 <原体积>，缩至 N%）`」，源已达标 / 兜底降画质各有一句；同一批里撞名的产物自动加序号（都还没写盘，光看盘上看不出来）。**新建页**沿用 Go 的四行（尺寸 / 颜色 / 打印密度 / 名字），产物缺省落桌面。底子顺手扩了：`SinglePage` 多了 `take`（拖到字段上的文件交给谁）/ `hint` / `above_source` 三个槽，`launch_summarizing`、`output_in`。**与 Go 版的有意不同**：压缩页 Go 按扩展名数 JPG、其余逐张照派、让任务在处理台报错，这里不派、提前说明白；产物撞名 Go 会写到同一个文件。**顺带修掉 GUI 校验的两处误拦**（铁律：这里判错的引擎一定也判错）：不带 `#` 的十六进制颜色引擎认得（`FF0000`）却被说成错的；纸型 `legal` 自己以 l 结尾，先剥方向尾缀后认不出。**无头测试照出并修掉三处**：①选了「自定义」把输入框清空，主按钮照样点得动、点下去一个任务都不派；②根因是 `ready()` 经 `target_text()` 用 `with_untracked` 读信号——按钮的可用态靠它重算，不留痕就不重算；③单选组外面那层列容器给了 `items_start`，组缩到一项那么窄、四项挤成零高、文字都不上屏（已有的陷阱，又踩一次）。手型审计扩到十七页、把单选项也算进去；`cargo test -p zpack-gui` 169 条全绿（36 条无头壳测试）；像素级核对仍欠（屏幕锁着）——画框里的图片真解码、Contain 观感、两列单选的样子都要真窗口看。做这一页探查引擎时撞见图片尺寸没有上限，当天修掉（上一条「引擎小修二」）。
  **引擎小修三（2026-12-10，迁视频 / 音频页时照见；详见 AGENTS.md 同名一条）**：视频压缩的源已达标 → 直拷贝（裸 `--target-size` 与预设压缩同一处判定；点了名要缩放 / 换码才重编，码率封顶在源码率）；`--preset` 配 `--codec` 换码生效；无损音频（WAV / FLAC）按码率压不动时直说并指路、不报没生效的目标码率。媒体门禁 307 → 327。
  **第六件（NSH）——视频与音频四页——已交付**：视频转换 / 视频压缩 / 音频转换 / 音频压缩。迁页前拿真引擎核对现成的校验函数，
  三处与引擎对不上（码率 k 前的空白、采样率只看开头、视频目标的模板表混着分卷的）都修了；输出格式是无损的 WAV / FLAC 时
  码率行就地说明不生效（与引擎同一条判定）。`cargo test -p zpack-gui` 181 条全绿（41 条无头壳测试）；
  像素级核对仍欠（屏幕锁着，§8）。详见 AGENTS.md「Rust 换栈」第六件。
  **第七件（NSH）——刻录光盘页——已交付**：清单（文件 / 文件夹 / 镜像）+ 刻录机下拉（选项绑着信号，数完、换盘跟着换；没放盘 / 已写满只提醒不拦）+ 卷标 + 写入模式 + 速度滑杆 + 擦空开关；主按钮上的字写明被什么挡住。与 Go 版的有意不同：镜像与别的东西混排时提前不收（引擎本来就拒）；多一栏卷标（引擎的 `--volid`，只预告不拦）。有刻录机的流程用假引擎在无头里走通（不碰硬件）。
  `cargo test -p zpack-gui` 193 条全绿（43 条无头壳测试）；像素级核对仍欠（屏幕锁着，§8）。详见 AGENTS.md「Rust 换栈」第七件。
  **第八件（NSH）——归档浏览页——已交付，侧栏上的 24 页至此全部搬完**：选定一档 → 引擎列内容（格式、条数、体积、加没加密）→「校验归档」把结论落回页面（全部通过 / N 处没通过 + 明细）→ 密码行常驻（打完字停手重新列一遍）→ 内容清单按路径排、封顶 500 条、条目多才出筛选框。与 Go 版的有意不同：清单排序、筛选框、行动行多一个「解压这个归档」（归档与密码一并交给解压台；**这一钮是我加的，§8 第 10 条待确认**）。`pages/pending.rs` 删掉，页面分发改成穷举匹配。迁页时照出的三处引擎缺陷见「引擎小修五」。
  `cargo test -p zpack-gui` 204 条全绿（48 条无头壳测试）；像素级核对仍欠（屏幕锁着，§8）。详见 AGENTS.md「Rust 换栈」第八件。
  待做：侧栏上的页全部搬完（2026-12-11）。
  未验证：壳在 Windows / Linux 上没上机；原生的拖放手势（Finder 往窗口里拖）没法用机器驱动——无头用例走的是
  `drop_files` 这条等价路径（§5.3）。

**P6 收编与切换**

- 内容：删除全部 Go 代码；`rust-cli/` 改名 `cli/`；产线改为 Rust 构建；装机产物换成 NSH 应用包（`nsh package`）；下线 MyGo GUI。
- 验收：三门禁全绿（Rust CLI）；产线重铸、装机可用；Windows 实测机验证通过。
- 不在迁移范围里（两版 GUI 都没做过）、打包时要定做不做的两项（`ui/gui/DESIGN.md` §2.1 / §2.2）：拖文件到 Dock 图标 / 「打开方式」——NSH 有 `next_open_files()`（`nsh_core::prelude`，系统的「打开文件」事件，只认 `nsh.json` 里声明的文件类型，应用包形态才有；一次只等一回，要放在常驻任务里循环等）；桌面悬浮窗（压缩箱）——窗口层级有 `floating` 一档，第二个窗口怎么开还没查。

P5 在 P1 之后可以与 P2–P4 并行。

## 8. 风险、未验证项、待确认

未验证：

- Windows：现有 MinGW 产线铸的静态库（FFmpeg 是 C，7-Zip 与 office-oxide 带 C++）与 Rust 的 windows-gnu 目标能不能
  全部链进同一个工作区（原 Tauri 方案只支持 MSVC 工具链，这个约束随 Tauri 退役消失；NSH 自己的 Windows 平台后端
  用什么工具链构建，没上机验过）。
- NSH 在 Windows / Linux 上的字体渲染、内嵌字体的回退、自绘标题栏给窗口控制钮让位。
- rars 在大规模、多版本 RAR 样本上的成熟度：`core/testdata` 与 rars 自带的第三方夹具（WinRAR 1.3–7.30、libarchive、rarfile）全部一致，但没有 GBK 条目名的 rar 夹具，GBK 修复路径只有代码没有样本。
- asar 的 unpacked 文件只看在不在、不比尺寸：签名、打补丁之后磁盘上的文件跟目录里记的尺寸对不上是常态
  （本机五个 Electron 应用里有三个如此），Electron 自己也不比。
- ar / asar 的差分只在 macOS 上跑过；Windows 的路径与权限（执行位、符号链接）未上机。
- 大 zip64（>4GB 或 >65535 条目）没有差分夹具；原始名重名的 zip，`test` 只校验 zip crate 留下的最后一条。
- 写侧与 convert / bench 的差分只在 macOS 上跑过。Linux 上符号链接自身的权限位是 777（mac 上是 755），「解引用的链接记目标的
  权限位」在那里没有样本；管道文件、悬空链接的报错路径在 Windows 上未上机。
- 7z 写入靠的官方静态库只有 mac 产线会生成：库不在时 `.7z` 写入报「需完整版」、bench 没有那一行，没有在别的平台上跑过。
- ffmpeg / ffprobe 的对象库同样只有 mac 产线会生成；本机产线前缀还是 n8.1.2（脚本已改 n9.0、未复跑），n9.0 下 ffprobe 的依赖闭包、
  Windows 侧的对象库与「拉起自己」的子进程都没跑过。
- 图片：差分与参照核对只在 macOS 上跑过；截断的 EXR 解出半幅黑图、退出码 0（ffmpeg 不报错，可按偏移表自查）；不支持的：
  浮点灰度与 SGILog 的 TIFF、按平面存的 CMYK JPEG、TIFF 里嵌 WebP、分块存放的 Group 3 传真、预乘 alpha 的 AVIF、3×2 采样与算术编码的 JPEG；
  解码的 120 秒上限只是兜底，大图的真实耗时没量过；Windows 侧的子进程未上机。
- 媒体：差分与参照核对只在 macOS 上跑过；取消只接了 unix 信号；位图字幕进 mp4 / webm 只能丢弃；单遍编码的目标偏差没有系统量过
  （夹具都是秒级的小文件）；没有真实世界里的大影片（几 GB、多音轨、多字幕）当样本。
- 刻录：「真的刻进去」没有硬件可验（开发机上没有光驱）——枚举、校验、镜像制作、点名与报错的路径都实测过，
  `hdiutil burn` / `drutil erase` 的参数照它们的帮助定、没在真盘上跑过；Linux 的 xorriso 分支是照文档写的盲移植；
  Windows（IMAPI2）未接；ISO + UDF 桥只在 mac 内核上挂载验证过（4 GiB+ 的文件逐字节一致），Windows 未验；
  7-Zip 26.05 打开桥接镜像会报 `Headers Error`（它的锚点启发式撞上排在数据区之后的 ISO 路径表，镜像有效、解出正确）；
  hadris 是 3.0 的候选版（版本钉死），升版要重跑 `rust-cli/tests/burn.rs`。
- 壳（NSH）的加密与编码六页、文档五页、图片三页、视频音频四页、刻录页与归档浏览页：像素级核对没做（2026-12-10 / 11 做到这几步时屏幕都锁着）——刻录页另加：速度滑杆的观感、设备下拉里的长标签放不放得下；图片页另加：
  预览画框里的图片真解码（`image()` 从绝对路径读、ImageIO 解码、EXIF 方向）与 Contain 观感、画框的悬停 / 按下、
  两列单选组与提醒条的观感——无头环境不加载图片，这些只有结构、尺寸与配色的读数。其余：悬停与按下的底色、字段拖悬高亮、
  下拉菜单与子菜单的观感、结果卡与引擎清单卡的配色、勾选框与开关的动效、深色模式下的同一批。无头的样式读数只守住了静态的那些（§5.3）。
  提示浮层挪到顶边正中之后的样子也只在无头下量过版面（与「浏览选择…」、主按钮不相交），没在真窗口里看过观感。
- 壳（NSH）：只在 mac 上跑过。Windows 上给引擎子进程带 `CREATE_NO_WINDOW`、取消时只能直接结束进程（没有 SIGTERM，
  引擎来不及删半成品）都是照文档写的；Linux 没跑过。应用包里怎么带引擎（与壳同目录还是 Resources）等 P6 的产线定。
  拖文件进窗口的路径（`on_file_drop` → `file:` URL 还原）有单测与无头用例（拖到窗口按当前页收下、拖到字段上填那个字段、压缩台的清单拖着排序）；真窗口里从访达拖进去没试过（屏幕锁着）。
- PDF：加密文档带密码读进来之后产物一律不加密（要保留密码保护的写法没做）；加密只测过标准安全处理器；
  没有真实世界里的大 PDF（几百页、几千条书签 / 链接、损坏的结构）当样本，夹具都是手拼的小文件加 qpdf 造的变体；
  差分与产物核对只在 macOS 上跑过；用户自己的 PDF 只当只读样本看过结构，不入库。

风险：

- NSH 0.9.0 很新：组件与用法都以源码为准，升版可能破坏 API；`nsh-longbridge` 是 git 依赖（钉在 `a430e34`）。
  无头壳测试是升版时的探针：先跑 `cargo test -p zpack-gui`，再在真窗口里核对一遍。
- JSON 浮点写法与键序的逐字节对齐。
- 门禁里写死的压缩后尺寸（Rust deflate 产物不同）。
- 进程内没有崩溃隔离：FFmpeg 这类 C 代码段错误会带走 GUI。——媒体家族已改为短命子进程（2026-12-10，见 §3.5「媒体引擎的调用方式」），
  风险消掉；归档 / 图片 / PDF 家族仍在进程内，C 代码只有各自静态库（7-Zip、zstd-sys 等）。
  GUI 起的是引擎子进程（§4.3），引擎崩了带不走窗口。
- 取消要逐个家族接入协作式检查；未接入的家族不显示取消按钮。归档、媒体、刻录家族已接（刻录 2026-12-10：做镜像时每写一块
  看一眼标记、半成品镜像删除，hdiutil / drutil 子进程随取消结束；媒体 2026-12-10：引擎结束子进程、
  清掉临时文件；第二次信号直接退出，带临时名的半成品会留下）。**GUI 取消媒体任务要发 SIGTERM、等它自己收尾；SIGKILL 会让
  ffmpeg 子进程成孤儿、留下临时文件。**——壳已按此实现（§4.3）：只发 SIGTERM，宽限期过了没退才升级。

待你确认：

1. 版式（§6 第 6 条）：NSH 壳照 `ui/gui/DESIGN.md` 做，不再用 ExPubGo 的视觉语言。
2. 过渡期 Rust CLI 放 `rust-cli/`，对等后再改名 `cli/`。
3. 开发期的「转交给 Go 二进制」只用于度量进度（§6 第 2 条）——命令全部迁完之后只剩引擎库缺口这一种情形；
   如果你连开发期也不想要，我就把它整个拆掉。
4. **没给目标码率的转码用「质量跟随源 + 源码率封顶」**（§3.5「媒体家族」）——这是我的决定：按 Go 文档里的「码率跟随源」，
   换成更高效的编码文件却一点不小。要改回去只动 `RateControl`。
5. **目标在归档外的链接**：tar / 7z / rar / iso / asar 是拒绝整包，wim 降级成文件（Windows 镜像里目录联接是常态，
   拒绝的话 `install.wim` 解不出来）。要不要让前几种也降级？
6. **`zpack ffprobe` 要不要做成公开的透传命令**（现在只有内部命令 `__ffprobe`）。
7. **GUI 起引擎子进程，不在进程内调引擎库**（§4.3）——原稿是进程内直调，这是我改的：引擎的取消标记、
   7z 写入的 chdir、给自己起 ffmpeg 用的 `current_exe()` 都是进程级的，GUI 同时跑几个任务会互相踩。
   两种做法在壳这一侧的调用面一样，要改回去只动 `rust-gui/src/engine/`。
8. **窗口尺寸以 DESIGN.md 为准**：`ui/gui/DESIGN.md` 写的是默认 900×580、最小 720×480，MyGo GUI 的代码里是
   675×580 / 500×480。NSH 壳按 DESIGN.md 做了（清单里的路径与长文件名完整显示、不截断，窄了就换行）。
   默认高度下侧栏的「设置」落在滚动区折叠线以下——这是设计定案（只有处理台钉底、设置随列表滚动），滚动才看得到。
9. **刻录页多一栏「卷标」**：引擎有 `--volid`，Go 版的页面没露出来；访达的刻录对话框头一项也是它，所以加上了（留空引擎取文件夹的名字；填了存不下的字符只在下面预告，不拦）。不要就去掉 `burn/view.rs` 的 `volume_row`。
10. **归档浏览页行动行的「解压这个归档」**：Go 版的页面只能看和校验；引擎对单文件压缩流说「可以直接解压或校验」，页面上得有路可走才加的——归档与这里填的密码一并交给解压台并落过去。不要就去掉 `archive/view.rs` 行动行里的那一钮（`extract_elsewhere`）。归档页另有筛选框、清单按路径排、封顶 500 条，这三样照 Go 版的设计沿用与补足，不另列。

## 9. 配套改动

- **AGENTS.md**：目录结构与分层铁律改为「一核三面」；本文被引用为迁移期总设计。
- **verify/*.sh**：二进制路径支持 `ZPACK_BIN` 覆盖，缺省不变。
- **build_cli/**：产线增加 Rust 构建步骤；Go 构建步骤随 Go 退役删除。
- **装机脚本**：`ui/gui/install.sh` 换成 NSH 应用包的装机脚本（`nsh package`）；`ui/right-click/macos/refresh-engine.sh` 指向新的 CLI。
