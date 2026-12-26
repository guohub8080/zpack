# AGENTS.md — zpack 项目协作宪法

任何 Agent 在本仓库工作前先读完本文。本文件保持精简（尺寸上限见 `exdevai.toml` 的 `[agents]`），详细契约、产线陷阱与演进记录已拆至文末索引文档，按需查阅。

## 1. 项目定位与北极星

- **单文件、零运行环境依赖的压缩/文档/媒体工具箱（纯 Rust）**：同一引擎服务 CLI、NSH 桌面壳与系统右键菜单（UI 是经 stdout JSON 契约驱动的薄壳，引擎层零感知）。Go 参照实现与旧 MyGo GUI 已全面退役移除。
- **格式策略**：读格式尽可能多（按开源实现/公开规格可得性纳入，拒绝 ACE 等安全污点格式）；写格式支持 zip / 7z（官方 7-Zip C++ 静态直调）/ tar / tar.gz / tar.xz / tar.bz2 / tar.zst；**rar 永不写**（法律限制）；**不做私有格式**。

## 2. 核心红线（任何 AI、任何情况下都不得违反）

- **严禁 `git push`** 及任何向远程仓库推送的操作；完成工作单元即主动本地提交（主分支 `main`，Conventional Commits），显式 `git add <职责路径>`，严禁 `git add -A`。人类推送使用 `EXDEVAI_ALLOW_PUSH=1 git push`。
- **严禁往系统临时目录写持久文件**：探针、缓存、日志、临时工作树一律放仓库内已忽略的 `dev_temp/`；单元测试临时目录使用测试框架自带机制（如 `tempfile`）。
- **先读工单再动手**：存在活跃工单时，Worker 只修改当前工单 `writable_paths` 内文件，严禁越界修改本文件与只读规格；多 Worker 并行必须使用 `dev_temp/worktrees/<id>` 独立分支。
- **验收全绿才算完成**：每个命令或行为必须在 `verify/` 有对应门禁用例（正常路径 + 退化输入 + 退出码），全绿才算交付。
- **依赖准入与彻底告别外置**：所有发布平台（macOS / Windows / Linux）核心归档与媒体能力（官方 7-Zip / FFmpeg / FFprobe / libav）一律**静态直链内嵌进单文件 `zpack`**，单文件裸机可跑、体积预算 ≤500MB、**零新增非系统动态依赖**（macOS `otool -L` 不得挂 `/opt/homebrew` 或系统外路径；Windows import 表仅系统出厂 DLL）。**正式发布严禁依赖、随包附带或运行时释放外置 `ffmpeg` / `ffprobe` / `7z` 等独立可执行文件**（外置探测回退仅限尚未接通静态链接前的本地开发调试过渡，绝不得作为交付或打包方案）；注意静态库许可证合规。
- **跨平台 OS 路径纪律**：宿主文件系统路径与 `file://` URI 一律使用标准库 / 成熟路径库（Rust `Path`/`PathBuf`、TS/Node `node:path` / `node:url` / `vite` `normalizePath`、Python `pathlib.Path`），严禁手写 `/` 拼接、`\` 正则替换或 `strip_prefix("file://")`（归档条目名与 HTTP 路由等协议逻辑路径除外）；由 `exdevai` `no-manual-path-concat` 提交前硬拦截。
- **命名规范**：变量/函数全语义命名，禁单字母（循环下标 `idx` 例外）；常量 `SCREAMING_SNAKE_CASE` + 行上注释；固定应用名引用契约层 `APP_NAME`。

## 3. exdevai 协作协议与常用命令

多 AI 协作规则通过 `exdevai` 落为退出码级硬约束（`0` 通过、`1` 违规/失败、`2` 用法或配置错误），工单细则见 `handoffs/README.md`。

| 时机 | 命令 | 作用 |
|---|---|---|
| 接手任务 | `exdevai handoff status` | 查看活跃工单 id、状态与写锁 `writable_paths` |
| 改动前后 | `exdevai scope` | 校验改动集合是否全部落在活跃工单写锁内 |
| 提交前 | `exdevai check` | 工单格式、验收矩阵、写锁不相交、本文件上限、`dev_temp` 与内置规则 |
| 门禁验收 | `exdevai verify <target>` | 执行 `exdevai.toml` 中的门禁（`docs` / `rust` / `e2e`） |
| 排障查坑 | `exdevai knowledgebase index` / `search <词>` | 按需查阅个人跨项目踩坑库；跨项目新坑用 `knowledgebase add` 投递 |

- 重型 Rust 编译 / 单测优先走 `exdevai verify rust`（临时单条命令用 `exdevai verify rust -- <cmd...>` 复用资源锁与并发上限），防止多 Agent 并行编卡死。
- 项目局部坑记入对应 `docs/*.md`，跨项目通用坑才投递 `knowledgebase`。

## 4. 架构铁律

- **输出契约（所有命令无例外，仅 `zpack ffmpeg` 透明代理除外）**：stdout 有且仅有一条最终输出（信封 `{"is_success":true,"data":{...}}` 或 `{"is_success":false,"error_info":"..."}`；失败路径 stdout 零字节绝不半截 JSON）；stderr 为过程日志；退出码 `0/1` 与 `is_success` 一致（判定类命令 `test` / `hash --expect` 失败亦带完整 `data`）；子命令 `--help`/`-h` 恒可用。
- **分层铁律**：引擎层（`rust-core/`）不直接写 stdout、不 `process::exit`，错误一律返回、日志经回调注入；UI 与右键菜单通过 CLI 二进制契约驱动。
- **静态产线与装机**：
  - 静态 C/C++ 库（官方 7-Zip 与 ffmpeg/ffprobe/libav）按平台统一落在 `build_cli/<platform>/prefix/lib/`，由 `rust-core/build.rs` 全平台静态直链进单文件引擎，彻底告别外置独立可执行文件；macOS 完整版发布走 `bash build_cli/mac/build.sh`（产出 `bin/zpack` 并校验零 brew 动态依赖），Windows / Linux 正式发布同理须完成 FFmpeg/FFprobe 静态直链并校验零非系统动态库依赖。
  - 桌面壳为 **NSH 0.9（Rust 模式）+ `nsh-longbridge`**，跑 `zpack-gui` 无头测试前须先 `cargo build -p zpack`；macOS 打包安装走 `bash rust-gui/scripts/install-macos.sh`（产出并签名 `/Applications/zpack.app`，内嵌 `bin/zpack`）。
  - **macOS 装机产物禁止手工 `cp`**：已签名包内原地替换文件会破坏签名导致右键失效，刷新引擎必须走 `ui/right-click/macos/refresh-engine.sh`。

## 5. 目录结构

```
rust-core/          ← Rust 核心引擎、契约层、内嵌 skill.md 与归档夹具（tests/fixtures/）
rust-cli/           ← Rust CLI 入口与真二进制集成测试（tests/）
rust-gui/           ← NSH 桌面壳（Rust 模式；DESIGN.md、assets/fonts-src/、src/headless.rs）
ui/right-click/     ← 系统右键菜单（macOS FinderSync / Quick Action；经 CLI 契约调用）
build_cli/          ← 跨平台全静态构建产线（mac/ windows/ linux/）
verify/             ← 行为 / 图片 / 媒体端到端门禁脚本
assets/             ← 品牌图标资产（macOS icns / Windows ico / SVG）
handoffs/           ← exdevai 多 AI 协作工单区（active/ archive/）
docs/               ← 从本文件拆出的详细手册、产线陷阱与历史记录
```

## 6. 详细文档索引（动对应模块前必读）

| 文档 | 内容与必读时机 |
|---|---|
| `SPEC.md` | Rust 架构总设计、能力清单、壳↔引擎接口与未验证项 |
| `docs/cli-contract.md` | 逐命令 stdout JSON 契约、stderr 日志格式与全量命令规格（改 CLI/错误文案前必读） |
| `docs/build-pipelines.md` | mac/Windows 全静态产线配料与陷阱 #1–#40、7z/ffmpeg 直调与环境事实 |
| `docs/rust-migration.md` | Rust 架构演进记录、引擎小修记录与 NSH 桌面壳陷阱清单（改 `rust-*` 前必读） |
| `docs/roadmap-and-legacy-gui.md` | 历史路线图、引擎小修四/五、GUI 交互规范与 macOS 右键菜单/FinderSync 陷阱 |
| `handoffs/README.md` | 工单状态流转、写锁规则与多 worktree 并行施工规范 |
