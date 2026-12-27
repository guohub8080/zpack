---
id: core-014-smb-unc-and-burn-staging
status: PARTIAL_VERIFIED
owner: core-worker
base_commit: 73c4eca
platforms_required:
  - windows
  - macos
  - linux
writable_paths:
  - rust-core/src/contract/gopath.rs
  - rust-core/src/tools/archivecmd.rs
  - rust-core/src/burn/**
  - rust-core/src/tools/burncmd.rs
  - handoffs/active/core-014-smb-unc-and-burn-staging.md
readonly_specs:
  - AGENTS.md
  - SPEC.md
  - docs/cli-contract.md
---

## 1. ORDER（仅 Planner / 人类可写，Worker 只读）

### 目标

在 `rust-core` 中补齐跨平台（Windows / macOS / Linux）SMB 网络共享与 `smb://` 协议路径支持，并消除光盘刻录直读网络流导致的断流废盘隐患：
1. **UNC 根与 `smb://` 跨平台解析**：修复 `gopath::clean` 对裸 UNC 根 `\\server\share` 误拼 `.` 的问题；支持 `smb://` / `cifs://` 协议路径在 Windows（转原生 UNC）、macOS（经 `getfsstat` 匹配已挂载 `smbfs` / `/Volumes`）与 Linux（匹配 `/proc/mounts` CIFS/SMB3、GVFS FUSE 与 KDE `kio-fuse`）下解析为本地可访问路径，未挂载时返回明确挂载引导；普通以 `smb` 开头的文件/目录名不受误判影响。
2. **跨平台网络文件系统识别**：Windows 识别 UNC 与 `DRIVE_REMOTE` 映射网络盘；macOS 经 `statfs` 识别非 `MNT_LOCAL` / `smbfs` 等远程挂载；Linux 经 `statfs` 魔数与 GVFS / `kio-fuse` 路径识别网络卷。
3. **光盘刻录网络源本机暂存保护**：当刻录现成 `.iso/.img/.bin` 镜像或执行 Windows IMAPI2 多区段续刻（`burn_append`）的输入位于网络共享时，先带进度与取消检查点缓存至本机 `--temp-dir`（RAII 自动清理），确保激光刻录阶段 100% 读取本机磁盘。

### 明确不做（Non-goals）

- 不实现内置用户态 SMB 客户端协议栈（macOS/Linux 依赖系统已挂载卷，零新增第三方动态/静态库依赖）。
- 不修改由 `archive-002` 持锁的 `rust-core/src/archive/**` 与 `rust-core/src/tools/compresscmd.rs`。

### 验收门禁

- `exdevai verify rust -- cargo +stable-x86_64-pc-windows-msvc test -p rust-core gopath` → `rc=0`
- `exdevai verify rust -- cargo +stable-x86_64-pc-windows-msvc test -p rust-core burn` → `rc=0`
- `exdevai verify rust -- cargo +stable-x86_64-pc-windows-msvc clippy -p rust-core --all-targets -- -D warnings` → `rc=0`
- `exdevai check` → `rc=0`
- `exdevai scope handoffs/active/core-014-smb-unc-and-burn-staging.md` → `rc=0`

### 决策边界

- 若需修改其他活跃工单写锁内文件，立即记录于 `RECEIPT` 待后续合入，不得越界修改。

## 2. RECEIPT（仅 Worker 填报）

- **交付提交**：见本提交（`core-014` 独立职责提交）
- **跨平台验收矩阵**：

| 平台 | 运行环境 | 验收 commit | 门禁结果 | 结论 |
|---|---|---|---|---|
| windows | `windows/amd64`（MSVC `stable-x86_64-pc-windows-msvc`） | `HEAD` | `cargo test -p rust-core --lib -- gopath burn` 30/30 `rc=0`（含 `std::path::{Component, Prefix}` 驱动的 UNC / 正斜杠 UNC / `VerbatimDisk` 判定）；`cargo build -p zpack` `rc=0`；`exdevai check` 6/6 `rc=0`；生产代码 0 `.unwrap()` | PASS |
| macos | `darwin/arm64`（macOS Apple Silicon + USB 实体 DVD-R 刻录机实测） | `HEAD` | `exdevai verify rust`（`clippy --workspace --all-targets -- -D warnings` 0 告警 + `burn` / `burncmd` / `gopath` 全绿 `rc=0`）；实机 `zpack burn devices` 正确输出 `/dev/disk13` 与 `total_bytes`/`used_bytes`/`free_bytes`，追加态 DVD-R 刻录前拦截 `rc=1` 零激光误刻；`exdevai verify e2e` 902/902 `rc=0` | PASS |
| linux | `<待 Linux 实跑>` | `<待实跑>` | `rc=?` | PENDING |

- **写锁自检**：`exdevai scope handoffs/active/core-014-smb-unc-and-burn-staging.md --commits <sha>` → `rc=0`
- **待裁决 / 阻塞项**：无
- **建议上游同步的规则或 Spec 变更**：无
