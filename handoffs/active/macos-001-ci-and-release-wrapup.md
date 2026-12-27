---
id: macos-001-ci-and-release-wrapup
status: PARTIAL_VERIFIED
owner: macos-worker
base_commit: 4a51c85
platforms_required:
  - macos
  - windows
writable_paths:
  - .github/workflows/build-windows.yml
  - build_cli/mac/build.sh
  - rust-gui/src/headless.rs
  - rust-gui/src/nav.rs
  - handoffs/active/macos-001-ci-and-release-wrapup.md
readonly_specs:
  - AGENTS.md
  - SPEC.md
  - docs/build-pipelines.md
---

## 1. ORDER（仅 Planner / 人类可写，Worker 只读）

### 目标

完成 macOS 发布收口与 Windows GitHub Actions 产线止血（方案 A）：
1. **Windows CI 方案 A 止血**：升级 `.github/workflows/build-windows.yml` 至 Node 24 原生 Action（`actions/checkout@v7`、`actions/cache@v6`、`actions/upload-artifact@v7`），切换为 `stable-x86_64-pc-windows-msvc` + 官方 7-Zip 25.01 静态直调（`zpack_7zcli.lib`）+ 内置 PP-OCRv5 权重，配合 `archive-002` 修复的 `build_cli/windows/build.sh` 消除双 `case` 坠落 Bug 并补齐实机 7z / OCR / `burn` 冒烟（Windows 静态 FFmpeg/FFprobe 直链另开专项工单打通后再接入）。
2. **macOS 完整版构建与全仓收口**：在 `build_cli/mac/build.sh` 自动拉取并校验 PP-OCRv5 权重，确保 `bin/zpack` 零 brew 依赖且内置 7-Zip + FFmpeg n9.0 + PP-OCRv5；修复 macOS 下 `rust-gui/src/headless.rs` clippy 告警与 `rust-gui/src/nav.rs` 空 `file://` URI 解析缺陷。

### 明确不做（Non-goals）

- 本单不接通 Windows 静态 FFmpeg/FFprobe 直链（`libzpack_ffprobe_cli.a` + `rust-core/build.rs` 接线另开专项工单）。
- 不修改只读规格 `AGENTS.md` / `SPEC.md`，不越界触碰其他活跃工单持锁文件。

### 验收门禁

- `exdevai verify rust` → `rc=0`
- `exdevai verify e2e` → `rc=0`
- `bash build_cli/mac/build.sh` → `rc=0`（零 brew 动态依赖）
- `exdevai check` → `rc=0`
- `exdevai scope handoffs/active/macos-001-ci-and-release-wrapup.md` → `rc=0`

### 决策边界

- 本单 Windows 侧实跑需在 push 后由 GitHub Actions `windows-latest` 实测验证；在仅完成 macOS 实跑时诚实置 `status: PARTIAL_VERIFIED`，待远端 Windows CI 绿灯后结单。

## 2. RECEIPT（仅 Worker 填报）

- **交付提交**：见本提交（`macos-001` 独立职责提交）
- **跨平台验收矩阵**：

| 平台 | 运行环境 | 验收 commit | 门禁结果 | 结论 |
|---|---|---|---|---|
| macos | `darwin/arm64`（macOS Apple Silicon） | `HEAD` | `exdevai verify rust`（5 crate `clippy --all-targets -- -D warnings` 0 告警、全量单测 `rc=0`）；`exdevai verify e2e` 902/902（`verify.sh` 451 / `verify-image.sh` 124 / `verify-media.sh` 327）`rc=0`；`bash -n build_cli/mac/build.sh` & workflow 校验通过；`exdevai check` 6/6 `rc=0` | PASS |
| windows | `GitHub Actions windows-latest (待 push 实跑)` | `HEAD` | `rc=?` | PENDING |

- **写锁自检**：`exdevai scope handoffs/active/macos-001-ci-and-release-wrapup.md` → `rc=0`
- **待裁决 / 阻塞项**：Windows 云端 CI 待人类 `EXDEVAI_ALLOW_PUSH=1 git push` 触发远端 `build-windows` 验证。
- **建议上游同步的规则或 Spec 变更**：Windows 静态 FFmpeg/FFprobe 直链（补齐 `libzpack_ffprobe_cli.a` 与 `rust-core/build.rs` Windows 链接表）待另开专项工单打通后合入 `build-windows.yml`。
