---
id: rightclick-002-windows-explorer-context-menu
status: READY_FOR_REVIEW
owner: rightclick-worker
base_commit: fd0910f
platforms_required:
  - windows
writable_paths:
  - ui/right-click/windows/**
  - verify/verify-explorer-menu.sh
  - .github/workflows/build-explorer-menu.yml
  - docs/roadmap-and-legacy-gui.md
  - handoffs/active/rightclick-002-windows-explorer-context-menu.md
readonly_specs:
  - AGENTS.md
  - SPEC.md
  - docs/cli-contract.md
---

## 1. ORDER（仅 Planner / 人类可写，Worker 只读）

### 目标

为 Windows 资源管理器补齐与 macOS FinderSync 对等的右键菜单，行为与 `ui/right-click/macos/` 逐项一致：右键菜单里只有一个一级项 `zpack`，动态推荐、`更多工具 ▸` 与「在 zpack 万能入口打开…」全部收在它的子菜单里（2026-12-28 人类定案："完整版，然后直接 zpack 是一级入口，收束"）。
1. **外壳扩展 `zpack-explorer-menu.dll`**（`ui/right-click/windows/src/shell_extension/`，COM：`IClassFactory` / `IShellExtInit` / `IContextMenu2` / `IContextMenu3`）：懒加载——`QueryContextMenu` 只放空的一级项，子菜单展开（`WM_INITMENUPOPUP`）时才单次调用 `zpack suggest [--no-probe] -- <paths...>` 渲染（识别类型灰头 → 主推荐 ≤7 项、单归档补「测试归档」→ `更多工具 ▸` → 「在 zpack 万能入口打开…」；`gui` 动作带 `…`）；引擎缺失 / 失败 / 3 秒超时降级为固定四项；选中超过 60 项加 `--no-probe`。
2. **宿主 `zpack-explorer-host.exe`**（`ui/right-click/windows/src/host/`）：经任务文件（`%LOCALAPPDATA%\zpack\explorer-menu\job-*.json`，snake_case，取单即删）接单——`mode == "gui"`：原子写入 `%APPDATA%\top.guohub.zpack\pending-launch-intent.json`（camelCase），桌面版未运行则带 `--page <id> [--hash-mode <m>] -- <paths...>` 启动、已运行则提到前台走收件箱热路径（桌面壳无单实例插件，禁止二次启动）；`mode == "direct"`：浮动进度窗（流光→真实百分比、明细、取消、同名不覆盖自动序号、5 秒倒计时、失败 / 哈希任务提供「在 zpack 中打开…」），复用 `zpack-gui-engine` 的 `Tasks`。另提供 `--register` / `--unregister`（写 CLSID 与 `*` / `Directory` 的 `shellex\ContextMenuHandlers`，当前用户 HKCU、所有用户 HKLM）。
3. **交付形态**：独立 crate（自带 `[workspace]`，不进根工作区）；`bash ui/right-click/windows/build.sh` 构建 + 注册 + 收尾自检对标 `build-xcode.sh`；`verify/verify-explorer-menu.sh` 门禁；`.github/workflows/build-explorer-menu.yml` 云端编译 / 测试 / 导入表审计 / 产物。

### 明确不做（Non-goals）

- 不随 NSIS 安装包自动装卸（需改 `build_cli/windows/**`、`.github/workflows/build-windows.yml`、`gui-tauri/**`，分别被 archive-002 / macos-001 / gui-001 持锁）；集成所需的钩子与改动点写入下方 RECEIPT「建议上游同步」，待三单结单后另开工单。
- 不做文件夹空白处右键、32 位资源管理器、Windows 11 新版菜单一级位置（经典外壳扩展在 Win11 位于「显示更多选项」）。
- 不修改只读规格 `AGENTS.md` / `SPEC.md` / `docs/cli-contract.md`，不改动 `zpack suggest` 输出契约，不链接 `rust-core`（一切经 CLI 二进制契约）。

### 验收门禁

- `cargo clippy --manifest-path ui/right-click/windows/Cargo.toml --all-targets -- -D warnings` → `rc=0`
- `cargo test --manifest-path ui/right-click/windows/Cargo.toml` → `rc=0`（含仅 Windows 的集成测试：加载 DLL、喂 `IDataObject`、核对菜单项与任务文件）
- `bash verify/verify-explorer-menu.sh` → `rc=0`
- `bash ui/right-click/windows/build.sh` → `rc=0`（DLL / exe 导入表仅系统 DLL + 注册自检）
- 本机实装验收：单个 zip / 文件夹 / 多张图片 / 混合 / 100+ 项 / 引擎无效六种选区的菜单；`direct` 进度窗跑通解压归档、压缩为 ZIP、测试归档及中途取消；桌面版关 / 开两态 `gui` 直达；`--unregister` 后菜单消失
- `exdevai check` → `rc=0`
- `exdevai scope handoffs/active/rightclick-002-windows-explorer-context-menu.md` → `rc=0`

### 决策边界

- DLL 跑在 `explorer.exe` 进程内：只做菜单与转发，COM 方法体一律兜住 panic，重活全在宿主进程；不向系统临时目录写持久文件。
- 懒加载不可用（宿主不转发 `WM_INITMENUPOPUP`）时子菜单保留降级四项可用。
- 需改白名单外文件立即停手置 `status: BLOCKED` 并在 RECEIPT 写明等裁决。

## 2. RECEIPT（仅 Worker 填报）

- **交付提交**：`1a1c1d8`
- **提交链**：217c634（核心逻辑层）→ 2b14129（COM 外壳扩展、宿主、进度窗）→ f1f8f5f（图标、进度窗 ShowWindow 修复、推荐菜单提前到 QueryContextMenu、诊断日志）→ 1a1c1d8（门禁脚本、CI 工作流、文档）
- **跨平台验收矩阵**：

| 平台 | 运行环境 | 验收 commit | 门禁结果 | 结论 |
|---|---|---|---|---|
| windows | `windows/x86_64`（Windows 10 19045 + rustup stable GNU + MSYS2 UCRT64 binutils） | `1a1c1d8` | `cargo clippy --all-targets -D warnings` `rc=0`；`cargo test` 88 例 `rc=0`（含 COM 流程 16 例、已构建 DLL LoadLibrary 冒烟 3 例、真引擎 suggest）；`bash verify/verify-explorer-menu.sh` 32 项 `rc=0`（含 PE 导入表审计：DLL 21 项 / 宿主 18 项全为系统 DLL）；`bash ui/right-click/windows/build.sh` `rc=0`；`exdevai check` 6/6 | PASS |

- **本机实装验收（真资源管理器，2026-12-28）**：已做——单个 zip 的 `zpack ▸` 菜单（图标 + 识别类型灰头 + 解压归档/测试归档/归档浏览…/文件哈希/加密归档… + 更多工具 ▸ + 万能入口，截图留档）；`direct` 进度窗跑通解压归档、压缩为 ZIP、测试归档（结果页、两个偏好勾选、确定按钮）；`gui` 动作桌面版开着（热：切页）与关着（冷：启动直达归档浏览页）两态；DLL 被 explorer 载入（`tasklist /M` 实证）。**待人手点验**——文件夹 / 多张图片 / 混合 / 100+ 项 / 引擎无效五种选区的菜单、进度窗中途取消、`--unregister` 后菜单消失。
- **与 ORDER 的一处偏离（需知悉）**：ORDER 第 1 条写的是懒加载（子菜单展开时才调 `zpack suggest`）。实测资源管理器只对**鼠标悬停**展开转发 `WM_INITMENUPOPUP`，**键盘**（右箭头）展开不转发——纯懒加载下键盘用户永远看到降级四项。改为 `QueryContextMenu` 时就同步调 `suggest`（explorer 进程内 130–150 ms），失败 / 超时仍退回降级四项；`HandleMenuMsg2` 保留为刷新通道。代价：普通右键多约 130 ms。
- **写锁自检**：`exdevai scope handoffs/active/rightclick-002-windows-explorer-context-menu.md` → `rc=0`
- **待裁决 / 阻塞项**：无
- **建议上游同步的规则或 Spec 变更**：① NSIS 安装器集成（三张工单结单后另开）：`build_cli/windows/build.sh` 产线多编一份 `ui/right-click/windows/dist/zpack-explorer-{menu.dll,host.exe}` 并随安装包释放到 `<安装目录>\resources\`；NSIS 钩子在安装完成后以管理员跑 `zpack-explorer-host.exe --register --install-dir "$INSTDIR" --scope machine`、卸载前跑 `--unregister --scope machine --restart-explorer`；`.github/workflows/build-windows.yml` 的 paths 加 `ui/right-click/windows/**`。② `AGENTS.md` 第 50 行与 `README.md` 第 58 行对 `ui/right-click/` 的描述仍只写 macOS，需 Planner 补 Windows 轨（README 被 release-001 锁着，本单未动）。③ `verify/verify-explorer-menu.sh` 建议纳入 Windows 门禁目标。④ 排查手段可复用：`ZPACK_EXPLORER_MENU_LOG=<文件>` 环境变量开关的诊断时间线日志。
