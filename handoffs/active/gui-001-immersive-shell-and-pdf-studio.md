---
id: gui-001-immersive-shell-and-pdf-studio
status: IN_PROGRESS
owner: gui-worker
base_commit: 73c4eca
platforms_required:
  - windows
writable_paths:
  - gui-tauri/**
  - rust-gui-engine/**
  - rust-core/src/pdf/**
  - rust-core/src/tools/pdfcmd.rs
  - rust-core/src/tools/skill.md
  - verify/verify.sh
  - handoffs/active/gui-001-immersive-shell-and-pdf-studio.md
readonly_specs:
  - AGENTS.md
  - SPEC.md
  - docs/cli-contract.md
---

## 1. ORDER（仅 Planner / 人类可写，Worker 只读）

### 目标

在 Tauri 2 桌面壳（`gui-tauri/`）中完成两项核心体验升级：
1. **沉浸式无系统顶栏壳体**：去除操作系统原生标题栏，侧栏与内容区直通顶部边缘，整条顶区支持拖拽与双击最大化；Windows/Linux 右上角内置原生风格「最小化 / 最大化还原 / 关闭」三键，macOS 保留左侧红绿灯让位。
2. **文档工具组全量雕琢（PDF 4 页 + Office 转换）**：严格经 `zpack` CLI stdout JSON 契约驱动，点亮侧栏「文档」全 5 页（PDF 合并、PDF 提取页、PDF 旋转、页面尺寸、Office 转换），提供 `pdf info --all-pages` 实时体检、可视化逐页比例缩略网格双向选页、旋转实时角度预览、文字页智能拦截引导、`--password` 加密 PDF 解锁及 `office detect` 多引擎优先级矩阵。

### 验收门禁

- `gui-tauri/` 下 `pnpm typecheck` 与 `pnpm build` → `rc=0`
- `exdevai verify rust -- cargo +stable-x86_64-pc-windows-msvc test --manifest-path gui-tauri/src-tauri/Cargo.toml` → `rc=0`
- `pnpm tauri dev` 在 Windows 上无报错启动沉浸式无顶栏窗口
- `exdevai check` 与 `exdevai scope handoffs/active/gui-001-immersive-shell-and-pdf-studio.md` → `rc=0`

## 2. RECEIPT（仅 Worker 填报）

- **交付提交**：`<待填报>`
- **跨平台验收矩阵**：

| 平台 | 运行环境 | 验收 commit | 门禁结果 | 结论 |
|---|---|---|---|---|
| windows | `<windows/amd64>` | `<sha>` | `rc=?` | PENDING |
| macos | `darwin/arm64`（macOS Apple Silicon + Tauri 2） | `HEAD` | `pnpm typecheck` & `pnpm build` `rc=0`；`exdevai verify rust`（`zpack-gui-engine` 61/61、`zpack-tauri` 8/8、0 clippy 告警）`rc=0`；`cargo check --release -p zpack-tauri --features custom-protocol` 0 告警 `rc=0`；`exdevai verify e2e` 902/902（含 `verify.sh` 451 含 `suggest` 12 条）`rc=0`；完成三端统一光盘容量条、macOS 红绿灯居中/隐藏重复标题/dev Dock 图标、设置页关于与开源致谢、`--page` 启动参数桥接与 `HomePage` 接 `zpack suggest` | PASS |

- **写锁自检**：`exdevai scope handoffs/active/gui-001-immersive-shell-and-pdf-studio.md` → `rc=?`
- **待裁决 / 阻塞项**：
- **建议上游同步的规则或 Spec 变更**：`docs/cli-contract.md`（只读规格）、`rust-core/src/contract/catalog.rs` 及 `rust-core/tests/golden/help/pdf.txt`（当前由 `archive-002` 持有写锁）待后续合入 `pdf mirror` 与 `pdf reorder` 子命令说明。
