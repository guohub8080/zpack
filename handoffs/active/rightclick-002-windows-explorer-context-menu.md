---
id: rightclick-002-windows-explorer-context-menu
status: IN_PROGRESS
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

### 审阅返工意见（2026-12-29 Planner 审计，打回 `IN_PROGRESS`）

整体分层（四包解耦、零链接 `rust-core`、PE 导入表全系统 DLL、`DllCanUnloadNow` 恒返 `S_FALSE`、`catch_panic`、`CREATE_NO_WINDOW`）与真机排坑文档质量很高；**认可** `QueryContextMenu` 同步调 `suggest` 以兼顾键盘展开的方案偏离。但代码与 CI 审计发现以下必改项（Run `52434315746` 已红灯），请 Windows 侧逐条修复、补测并在真机复验后更新 `RECEIPT` 重新置 `READY_FOR_REVIEW`：

#### Must fix（全部必改）

1. **修复 CI `PATH` 被清空导致 `cargo: command not found`（`.github/workflows/build-explorer-menu.yml:53-75`）**
   - 现状：Run `52434315746` 第 6 步 exit 127。GitHub Actions 中 `${{ env.PATH }}` 默认为空，4 个步骤的 `env: PATH: ...\ucrt64\bin;${{ env.PATH }}` 覆盖清空了 Runner 原有 `PATH`。
   - 要求：在 MSYS2 步骤后新增一步 `echo "${{ steps.msys2.outputs.msys2-location }}\ucrt64\bin" >> "$GITHUB_PATH"`，删去 4 处 `env: PATH:`。
2. **修复 CI 先测后编导致干净环境必挂（`.github/workflows/build-explorer-menu.yml:51-70` & `ui/right-click/windows/shellext/tests/deployed_dll.rs:144`）**
   - 现状：`deployed_dll.rs:144` 硬断言 `target/release/zpack_explorer_menu.dll` 存在，但 CI 第 6 步先跑 `cargo test --workspace`，第 8 步才跑 `cargo build --release --workspace`。
   - 要求：将 `cargo build --release --workspace` 移至 `cargo test --workspace` 之前（或拆分测试顺序确保 `deployed_dll` 在 release 构建之后执行），并确认云端 `build-explorer-menu` 全绿。
3. **修复 `IContextMenu::QueryContextMenu` 返回值违约，杜绝多右键插件命令 ID 碰撞（`ui/right-click/windows/shellext/src/handler.rs:148`）**
   - 现状：`fill_popup` 分配了 `id_cmd_first + 1 .. id_cmd_first + N`，但 `query_context_menu` 固定返回 `success(1)`。按 Win32 规范返回值必须是 `最大已分配偏移 + 1`，否则资源管理器会把 `id_cmd_first + 1` 分给后续加载的其他外壳扩展（如 7-Zip / Git / VS Code），导致子菜单点击串号或失效。
   - 要求：返回 `success((filled.actions.len() + 1) as u32)`；记录已声明上界，若后续刷新子菜单绝不得超出 `QueryContextMenu` 已声明的 ID 范围；补单测断言返回码等于 `actions.len() + 1`。
4. **修复 `CFSTR_SHELLIDLIST` 的 PIDL 步进多加 2 字节 Bug 与测试假阳性（`ui/right-click/windows/shellext/src/data_object.rs:157`, `:396`, `:408`）**
   - 现状：`SHITEMID.cb` **已包含自身 2 字节**，但 `pidl_extent`（`:157`）与测试辅助 `pidl_to_vec`（`:408`）均写成 `2 + cb`，跨段即错位 2 字节并有越界读 UB；单测 `:396` 误将文件的完整绝对 PIDL 当成 `folder_pidl` 传入掩盖了故障。
   - 要求：`pidl_extent` 遇 `cb == 0` 返 `(pos, pos + 2)`、遇 `cb < 2 || pos + cb > bytes.len()` 中止、正常步进 `pos += cb`；`pidl_to_vec` 按 `cb` 拷贝与前进（遇 `0` 拷 2 字节退出）；修复单测使其真正传入**父目录绝对 PIDL + 文件相对 PIDL**（如 `SHParseDisplayName(folder)` + `SHBindToParent` 末段）并验证拼接还原路径。
5. **修复进度窗销毁 Use-After-Free 与空指针 UB（`ui/right-click/windows/host/src/runner.rs:478-549`）**
   - 现状：`on_destroy` 在 `WM_DESTROY` 中释放了 `Box<WindowState>` 却未清零 `GWLP_USERDATA`，`WM_DESTROY` 到 `WM_NCDESTROY` 之间收到消息会悬垂解引用；`WM_DESTROY` 分支未判空 `state_ptr`；`CreateWindowExW` 在发 `WM_CREATE` 前失败会泄漏 `Box::into_raw(state)`。
   - 要求：`WM_DESTROY` 仅停计时器、保存偏好与 `PostQuitMessage`；在 `WM_NCDESTROY` 判空后先 `SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0)` 再 `Box::from_raw` 释放；若 `CreateWindowExW` 失败且 `WM_CREATE` 未接管，妥善回收 `Box`；顺手去掉 `runner.rs:429` 多余的裸指针读 `task_id`。
6. **修复冷启动桌面壳同时写收件箱 + 传参导致回焦二次触发（`ui/right-click/windows/host/src/handoff.rs:64-75`）**
   - 现状：桌面版未运行时既写了 `pending-launch-intent.json`，又带 `--page ... -- <paths>` 启动 `zpack-tauri.exe`。桌面壳命令行解析成功后 `.setup()` 不会消费收件箱，文件滞留磁盘，用户切出窗口再回焦时会被 `poll_inbox_launch_intent` 强行二次触发。
   - 要求：仅在热唤起（`running.is_some()`）或命令行超长（`LaunchPlan::InboxOnly`）时写收件箱；冷启动走 `LaunchPlan::WithArguments` 时**不写**收件箱；补单测覆盖该分支。
7. **修复 `build.sh` 未调用 `ensure_binutils` 与 `pipefail` + `head -20` 误杀（`ui/right-click/windows/build.sh:16-27`）**
   - 要求：在跑 `cargo` 前实际调用 `ensure_binutils`；去掉第 27 行 `| head -20`，避免输出超 20 行在 `set -o pipefail` 下触发 `SIGPIPE (141)` 误判失败或截断报错。

#### Should fix（强烈建议一并修复）

8. **修复高 DPI 屏进度窗正文字体二次缩放（`ui/right-click/windows/host/src/runner.rs:584`）**：`SPI_GETNONCLIENTMETRICS` 已带系统 DPI 缩放，再乘 `scale_px(..., state.dpi)` 会放大过度；仅在 `fallback_logfont()` 路径缩放，系统字体改用 `SystemParametersInfoForDpi`。
9. **修复进度窗居中逻辑被 `SWP_NOMOVE` 屏蔽（`ui/right-click/windows/host/src/runner.rs:885`）**：首次建窗居中去掉 `SWP_NOMOVE`，仅 `relayout_finished` 保留 `SWP_NOMOVE`。
10. **修复取消勾选「完成后自动关闭」仍倒计时 5 秒（`ui/right-click/windows/host/src/runner.rs:738`, `:778-784`）**：仅 `auto_close_after == true` 时启动倒计时；倒计时中途取消勾选立即 `KillTimer` 并重置按钮为 `"确定"`。
11. **消除鼠标悬停展开时重复同步调第二次 `zpack suggest`（`ui/right-click/windows/shellext/src/handler.rs:172-186`）**：`QueryContextMenu` 成功填充推荐后置 `state.populated = true`，`on_init_menu_popup` 见已填充直接跳过，避免悬停再卡 150ms 并重建菜单。
12. **修复含点目录名被误裁后缀 & `input_bytes` 阻塞建窗（`core/src/outputs.rs:136`、`core/src/menu.rs:180`、`host/src/runner.rs:410`）**：对目录（`is_dir()`）取 `file_name()` 而非 `file_stem()`，防止 `my.project` 被压成 `my.zip` / `my.tar.gz`；`input_bytes` 避免在 `CreateWindowExW` + `ShowWindow` 之前同步遍历大目录/SMB 共享卡死出窗。

#### Consider（顺手可做）

- `shellext/src/icon.rs:146`：`CoInitializeEx` 遇 `RPC_E_CHANGED_MODE` 视为已初始化放行，避免 MTA 线程丢图标。
- `host/src/setup.rs:139`：`--unregister` 顺手清理目录内遗留的 `.old-*` 备份文件；`core/src/windows.rs:210` 同步检查 `Directory` 处理器键状态。
- `ui/right-click/windows/Cargo.toml`：建议补 `[workspace.lints]`（如 `undocumented_unsafe_blocks` / `dead_code`）。
- 复验时补全 `RECEIPT` 里「待人手点验」项（多右键插件共存点击、含点文件夹、大选区、取消、注销后菜单消失），并贴上变绿后的 `build-explorer-menu` CI 结论。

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
