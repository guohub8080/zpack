---
id: release-002-help-skill-and-mac-ci
status: IN_PROGRESS
owner: release-worker
base_commit: fd0910f
platforms_required:
  - macos
writable_paths:
  - rust-core/src/contract/help.rs
  - build_cli/mac/ffmpeg_static.sh
  - handoffs/active/release-002-help-skill-and-mac-ci.md
readonly_specs:
  - AGENTS.md
  - SPEC.md
  - docs/build-pipelines.md
---

## 1. ORDER（仅 Planner / 人类可写，Worker 只读）

### 目标

1. 补齐 `rust-core/src/contract/help.rs` 的 `SUGGESTION_ORDER`，将 Rust 阶段新增的 6 个顶层命令（`ebook`、`font`、`qr`、`rename`、`subtitle`、`suggest`）纳入拼写纠错建议列表。
2. 修复 `build_cli/mac/ffmpeg_static.sh` 在 GitHub Actions `macos-15` Runner 首次无缓存构建时的三处隐患：将失效的 `code.videolan.org/videolan/x265.git` 切换为公开 `bitbucket.org/multicoreware/x265_git.git`（附 `x265Version.txt`、重试与 CMake 4 策略最低版本兼容），显式指定 `ffmpeg` 克隆目录与重试，并以 `PKG_CONFIG_LIBDIR` 及 `--disable-sdl2 --disable-lzma --disable-alsa --disable-sndio` 隔离 Runner 预装 Homebrew 动态库。

### 明确不做（Non-goals）

- 不修改只读规格 `AGENTS.md` / `SPEC.md`。
- 不执行 `git push`。

### 验收门禁

- `bash -n build_cli/mac/ffmpeg_static.sh` → `rc=0`
- `exdevai verify rust` → `rc=0`
- `exdevai check` → `rc=0`
- `exdevai scope handoffs/active/release-002-help-skill-and-mac-ci.md` → `rc=0`

### 决策边界

- 仅修改本单 `writable_paths` 范围内的 3 个文件，其余契约目录、黄金快照与发版流水线由对应持锁工单分别提交。

## 2. RECEIPT（仅 Worker 填报）

- **交付提交**：`<sha>`
- **跨平台验收矩阵**：

| 平台 | 运行环境 | 验收 commit | 门禁结果 | 结论 |
|---|---|---|---|---|
| macos | `darwin/arm64` | `HEAD` | 待填报 | PENDING |

- **写锁自检**：`exdevai scope handoffs/active/release-002-help-skill-and-mac-ci.md` → `rc=0`
- **待裁决 / 阻塞项**：无
- **建议上游同步的规则或 Spec 变更**：无
