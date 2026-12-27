---
id: toolkit-001-formatfactory-parity
status: IN_PROGRESS
owner: toolkit-worker
base_commit: 73c4eca
platforms_required:
  - windows
  - macos
writable_paths:
  - Cargo.lock
  - rust-core/Cargo.toml
  - rust-core/build.rs
  - build_cli/ocr/**
  - rust-core/src/lib.rs
  - rust-core/src/contract/catalog.rs
  - rust-core/src/contract/mod.rs
  - rust-core/src/media/**
  - rust-core/src/image/**
  - rust-core/src/office/**
  - rust-core/src/rename/**
  - rust-core/src/ebook/**
  - rust-core/src/suggest.rs
  - rust-core/src/tools/mod.rs
  - rust-core/src/tools/suggestcmd.rs
  - rust-core/src/tools/mediacmd.rs
  - rust-core/src/tools/mediaextras.rs
  - rust-core/src/tools/audiocmd.rs
  - rust-core/src/tools/imagecmd.rs
  - rust-core/src/tools/officecmd.rs
  - rust-core/src/tools/renamecmd.rs
  - rust-core/src/tools/ebookcmd.rs
  - handoffs/active/toolkit-001-formatfactory-parity.md
readonly_specs:
  - AGENTS.md
  - SPEC.md
  - docs/cli-contract.md
---

## 1. ORDER（仅 Planner / 人类可写，Worker 只读）

### 目标

对标格式工厂 5.20.0 逆向缺口矩阵（排除 PDF→DOCX/XLS/HTML、AI 人声分离、录屏、在线视频下载、独立播放器、加密光盘翻录），在零新增外部依赖前提下，补齐 `rust-core` 引擎能力并保持单文件、零非系统动态库红线：

1. **Office 转 PDF 与电子书引擎**：`office to-pdf`（复用 MS Office COM / WPS COM / LibreOffice 全家族导出 PDF）与 `ebook convert/detect`（纯 Rust TXT/MD/HTML↔EPUB + 可选本机 Calibre 探测）。
2. **图片引擎补全**：纯 Rust 原生输出 `ico`（多尺寸）与 `tga`，新增 `image crop`、`image watermark`、`image filter`，并完善 WebP 有损探测回退。
3. **音视频全能引擎**：扩展视频容器（`avi/flv/wmv/mpg/3gp/ogv`）、`--crf` / `--two-pass` / `--hwaccel` 与 `media hwaccel` 探测；新增 `media gif`、`clip --copy`、`crop`、`delogo`、`watermark`、`subtitle`、`demux`、`split`、`mux`、`filter`；扩展音频输出（`aac/m4r/ac3/wma/mp2/amr/wv`）并新增 `audio merge`（含段间静音）、`audio clip`、`audio split`、`audio mix`、`audio filter`、`audio cover` 及 SILK v3 魔数识别引导。
4. **批量重命名引擎**：新增 `rename`（前/后缀、替换、序号、文件日期、EXIF 拍摄日期、大小写、扩展名、`--dry-run` 预览与 `--undo` 撤销清单）。

*(注：PDF 引擎扩展 `pdf from-images / compress / encrypt / decrypt / to-text` 与 `gui-tauri/**`、`rust-gui-engine/**` 全套前端接线由已持锁的 `gui-001-immersive-shell-and-pdf-studio` 同步承接，两单写锁严格不相交。)*

### 验收门禁

- `exdevai verify rust -- cargo +stable-x86_64-pc-windows-msvc test -p rust-core --lib`（新增与改动模块全绿，0 clippy 告警，生产代码 0 `.unwrap()`）
- `exdevai verify rust -- cargo +stable-x86_64-pc-windows-msvc build -p zpack` → `rc=0`
- `exdevai check` → `rc=0`（全部 6 项守卫通过，活跃工单写锁互不相交）

## 2. RECEIPT（仅 Worker 填报）

- **交付提交**：`<施工中>`
- **跨平台验收矩阵**：

| 平台 | 运行环境 | 验收 commit | 门禁结果 | 结论 |
|---|---|---|---|---|
| windows | `<windows/amd64>` | `<sha>` | `rc=?` | PENDING |
| macos | `darwin/arm64`（macOS Apple Silicon + 7-Zip + FFmpeg n9.0 + PP-OCRv5） | `HEAD` | `exdevai verify rust`（`clippy --workspace --all-targets -- -D warnings` 0 告警 + `rust-core` 全量单测含新增 `suggest` / `suggestcmd` 全绿 `rc=0`）；`exdevai verify e2e` 902/902（含 `verify.sh` 451、`verify-image.sh` 124、`verify-media.sh` 327）`rc=0`；`exdevai check` 6/6 `rc=0` | PASS |

- **写锁自检**：`exdevai scope handoffs/active/toolkit-001-formatfactory-parity.md` → `rc=?`
- **待裁决 / 阻塞项**：
