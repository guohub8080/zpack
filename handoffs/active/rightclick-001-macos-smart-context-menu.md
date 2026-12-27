---
id: rightclick-001-macos-smart-context-menu
status: IN_PROGRESS
owner: rightclick-worker
base_commit: a535e37
platforms_required:
  - macos
writable_paths:
  - ui/right-click/macos/**
  - handoffs/active/rightclick-001-macos-smart-context-menu.md
readonly_specs:
  - AGENTS.md
  - SPEC.md
  - docs/roadmap-and-legacy-gui.md
---

## 1. ORDER（仅 Planner / 人类可写，Worker 只读）

### 目标

将 macOS FinderSync 右键菜单（`ui/right-click/macos/xcode/`）全面接入 `zpack suggest` 共享规则引擎，实现“选中不同文件弹出对应上下文工具菜单 + 大文件进度/可取消防卡死 + 交互型工具直达桌面壳目标页”：
1. **沙箱扩展 `FinderSync.swift`**：废弃逐文件 `N` 次 `zpack list` 进程探测，改为单次调用内嵌 `zpack suggest -- <paths...>` 动态渲染 `zpack ▸` 菜单（展示识别类型、主推荐、`更多工具 ▸` 与「在 zpack 万能入口打开…」；`gui` 动作带 `…` 提示，失败平滑降级）。
2. **非沙箱宿主 `MyApp.swift` + `JobWindow.swift`**：
   - `mode == "gui"`：原子写入 `~/Library/Application Support/top.guohub.zpack/pending-launch-intent.json` 并拉起 `/Applications/zpack.app`（兼顾冷启动与已运行热切换），直接落到目标 `page_id` 并预载路径；
   - `mode == "direct"`：在 `JobWindowController` 中运行 `cli_args`（全程可见进度条与实时明细、支持随时取消并清理半成品、Finder 同名不覆盖自动序号保护、失败时提供「在 zpack 中打开…」一键移交桌面壳处理如密码输入）。
3. **本机实装验收**：跑通 `build_cli/mac/build.sh`、`gui-tauri/scripts/install-macos.sh` 与 `ui/right-click/macos/build-xcode.sh`，确保 `/Applications/zpack.app` 与 `/Applications/zpack Finder Menu.app` 签名严格通过、LaunchServices/pluginkit 唯一真身稳定生效。

### 明确不做（Non-goals）

- 本单不开发 Windows Explorer 右键扩展（留待 Windows 专项单复用同一 `zpack suggest` 契约与 `pending-launch-intent.json` 协议）。
- 不修改只读规格 `AGENTS.md` / `SPEC.md`，不触碰其他活跃工单持锁路径。

### 验收门禁

- `bash ui/right-click/macos/build-xcode.sh` → `rc=0`（Xcode Release 构建 + Hardened Runtime 签名 + LaunchServices/pluginkit 四项验收全绿）
- `exdevai check` → `rc=0`
- `exdevai scope handoffs/active/rightclick-001-macos-smart-context-menu.md` → `rc=0`

### 决策边界

- 严格遵守 `docs/roadmap-and-legacy-gui.md` 中的 FinderSync 通信铁律（appex 仅写自家沙箱容器 `zpack-job.json` 并无参拉起宿主；不走被 macOS 静默吞掉的沙箱参数/GURL 通道；不向 `/tmp/` 写持久日志）。

## 2. RECEIPT（仅 Worker 填报）

- **交付提交**：见本提交（`rightclick-001` 独立职责提交）
- **跨平台验收矩阵**：

| 平台 | 运行环境 | 验收 commit | 门禁结果 | 结论 |
|---|---|---|---|---|
| macos | `darwin/arm64`（macOS Apple Silicon + Xcode Release + Apple Development 签名） | `HEAD` | `bash build_cli/mac/build.sh`（82M，0 brew 依赖）`rc=0`；`bash gui-tauri/scripts/install-macos.sh`（`/Applications/zpack.app` 114M，验签通过）`rc=0`；`bash ui/right-click/macos/build-xcode.sh`（Xcode 编译 + Hardened Runtime 验签 + LaunchServices/pluginkit 唯一真身四项验收全绿）`rc=0`；内嵌引擎 `zpack suggest` 对 zip/pdf/png 实测正常；`exdevai check` 6/6 `rc=0` | PASS |

- **写锁自检**：`exdevai scope handoffs/active/rightclick-001-macos-smart-context-menu.md` → `rc=0`
- **待裁决 / 阻塞项**：无
- **建议上游同步的规则或 Spec 变更**：无
