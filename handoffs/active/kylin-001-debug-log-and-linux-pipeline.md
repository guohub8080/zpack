---
id: kylin-001-debug-log-and-linux-pipeline
status: READY_FOR_REVIEW
owner: kylin-worker
base_commit: eae7471
platforms_required:
  - macos
  - linux
writable_paths:
  - rust-cli/src/**
  - build_cli/linux/**
  - gui-kylin/**
  - handoffs/active/kylin-001-debug-log-and-linux-pipeline.md
readonly_specs:
  - AGENTS.md
  - SPEC.md
  - docs/build-pipelines.md
---

## 1. ORDER（仅 Planner / 人类可写，Worker 只读）

### 目标

1. **全平台 `Debug/` 自动错误日志落盘（`rust-cli/src/debuglog.rs`）**：CLI 发生未捕获 panic（含完整 backtrace）或非 0 失败时，自动将脱敏 Markdown 排障卡片写入 `<CLI 目录>/Debug/`（若在只读光盘或已签名 macOS `.app/Contents/` 内则平滑回退到用户日志目录），最多轮转保留 50 份，便于离线环境直接复制粘贴反馈。
2. **银河麒麟 V10 SP1（`x86_64` / Ubuntu 20.04 / `glibc 2.31` / `GLIBCXX_3.4.28` / 纯内网离线）完整静态产线与 `zpack-kylin` 桌面桥接发行包**：
   - 补齐 `build_cli/linux/`（官方 7-Zip 25.01 剥 RAR + 编码器全家 + FFmpeg n9.0 + ffprobe 私有闭包 + PP-OCRv5 + `ubuntu:20.04` Docker 一键构建脚本），产出的 Linux `x86_64` 单文件 `zpack` 严格通过 `ldd` 零第三方 `.so` 与 `readelf -V` 最高符号 ≤ `GLIBC_2.31` / `GLIBCXX_3.4.28` 门禁。
   - 配套 `gui-kylin/`（Python 3.8 + PyQt5 5.14 原生文件/目录/保存对话框脚本、`start-zpack.sh`、`install.sh`、桌面图标与 Peony 集成指南），配合 `zpack-kylin` 纯 Rust 本地回环桥接服务 + 奇安信可信浏览器 `--app=` 独立窗，实现零 `webkit2gtk-4.1` 依赖、100% 搜狗/fcitx 中文输入可用、一次刻盘完整交付 50+ 工具页。

### 明确不做（Non-goals）

- 不打 Tauri 2 Linux AppImage（目标机缺少 `webkit2gtk-4.1` 与 `libsoup-3.0`）。
- 不修改只读规格 `AGENTS.md` / `SPEC.md`。

### 验收门禁

- `exdevai verify rust` → `rc=0`
- `ubuntu:20.04` (`linux/amd64`) 容器内完整构建并验证：`ldd` 零非系统库、`readelf -V` ≤ `GLIBC_2.31` & `GLIBCXX_3.4.28`、`zpack` 7z 写 + FFmpeg/ffprobe + PP-OCRv5 + `suggest` + `Debug/` 日志 + `zpack-kylin` HTTP API 全通 → `rc=0`
- `exdevai check` → `rc=0`

### 决策边界

- `build_cli/linux/prefix/` 与 `dev_temp/zpack-kylin/` 均不入 Git 库（已 gitignore）。

## 2. RECEIPT（仅 Worker 填报）

- **交付提交**：`c3d1d78`
- **跨平台验收矩阵**：

| 平台 | 运行环境 | 验收 commit | 门禁结果 | 结论 |
|---|---|---|---|---|
| macos | `darwin/arm64`（`exdevai verify rust` + `verify e2e` 451/124/327 + `exdevai check` 6/6） | `c3d1d78` | `rc=0` | PASS |
| linux | `ubuntu:20.04 (linux/amd64, GLIBC_2.30<=2.31, GLIBCXX_3.4.22<=3.4.28, ldd 零第三方 .so, 7z/FFmpeg/ffprobe/PP-OCRv5/Debug日志/zpack-kylin HTTP+SSE 实测)` | `c3d1d78` | `rc=0` | PASS |

- **写锁自检**：`exdevai scope handoffs/active/kylin-001-debug-log-and-linux-pipeline.md` → `rc=0`
- **待裁决 / 阻塞项**：无
- **建议上游同步的规则或 Spec 变更**：无（Ubuntu 20.04 下 FFmpeg n9.0 需构建期 `nasm 2.16.03` 且 `--pkg-config-flags="--static"` 已固化在 `build_cli/linux/`）
