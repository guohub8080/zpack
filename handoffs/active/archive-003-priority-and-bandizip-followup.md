---
id: archive-003-priority-and-bandizip-followup
status: DRAFT
owner: archive-worker
base_commit: 73c4eca
depends_on:
  - archive-002-high-ratio-deflate-and-win7z
platforms_required:
  - macos
  - windows
  - linux
writable_paths:
  - rust-core/src/archive/**
  - rust-core/src/process.rs
  - rust-core/src/tools/compresscmd.rs
  - rust-core/tests/**
  - rust-cli/tests/**
  - handoffs/active/archive-003-priority-and-bandizip-followup.md
readonly_specs:
  - AGENTS.md
  - SPEC.md
  - docs/cli-contract.md
  - docs/rust-migration.md
---

## 1. ORDER（仅 Planner / 人类可写，Worker 只读）

### 目标

承接 `archive-002`（含 `1b6590a` 已落地的 7z `-mmt=` 透传与 13 项魔数直存扩展），将 **360Zip 逆向遗留待拍板项** 与 **macOS Bandizip 逆向回馈项** 统一收口到本草稿单，待人类拍板并完成 `archive-002` 跨平台结单后转为 `OPEN` 施工。

---

### 待拍板议题与候选施工内容

#### 1. 长任务低优先级 / 防前台卡顿调度（借鉴 360Zip `CPUOptm`）
- **背景**：360Zip 静态逆向（见私有研究仓 `guohub-org/compress-reverse-research` 的 `01-360zip/report.md`）证实其“智能 CPU 优化”为启动 5 秒一次性定时器，超时后调用 `SetPriorityClass(IDLE_PRIORITY_CLASS)`，任务结束恢复 `NORMAL_PRIORITY_CLASS`。
- **发单前需人类拍板**：
  1. **触发语义**：做成显式 CLI 开关（如 `compress` / `extract` 增加 `--low-priority`），还是大任务超过 5 秒默认自动降优先级（另配关闭旗标）？
  2. **跨平台优先级档位**：Windows 采用 `BELOW_NORMAL_PRIORITY_CLASS` 还是 `IDLE_PRIORITY_CLASS`；macOS 采用 `QOS_CLASS_UTILITY` 还是 `setpriority(PRIO_PROCESS, 0, 10)`；Linux 采用 `nice`？
  3. **GUI 联动**：如需在桌面端暴露开关，等 `gui-001` 结单后另拆 GUI 写锁单，或在本单转 `OPEN` 时补充白名单。

#### 2. macOS Bandizip 逆向结果回馈 `zpack` 归档引擎
- **前置输入**：在 macOS 完成 `guohub-org/compress-reverse-research` 的 `02-bandizip-macos/report.md` 并更新 `comparisons/zpack-matrix.md`。
- **待按实测结论决定是否纳入**：
  1. **ZIP 分块 / HSA 参数与静态魔数表**：核对 `0x40001`、128KiB 分块、`0x1e00000`（30MiB）/ 99% / `%PDF` 及不可压扩展名与魔数佐证是否有更优细节可吸收；
  2. **macOS 平台专属细节**：文件名 Unicode `NFD → NFC` 规范化、Apple Silicon P/E 核默认 `--jobs` 策略、`__MACOSX` / `._*` / `.DS_Store` 过滤规则核查；
  3. **编解码器与 7z / zstd 参数**：核对 Bandizip macOS 是否有更优压缩档位或编码器策略。

---

### 发单（`DRAFT → OPEN`）前置条件

1. `archive-002-high-ratio-deflate-and-win7z` 完成 macOS / Linux 验收并结单归档至 `handoffs/archive/`（解除与本单的写锁重叠）；
2. 人类完成上述「待拍板议题」定案，补齐具体施工规格，必要时同步更新 `docs/cli-contract.md` / `SPEC.md`；
3. 改 `status: OPEN` 并运行 `exdevai handoff sync-base handoffs/active/archive-003-priority-and-bandizip-followup.md`。

---

### 明确不做（Non-goals）

- **不照抄** 360Zip 的 `mt <= 4` 硬上限与 7z 强砍字典（`2M/4M/8M`）：64 位 `zpack` 保持官方 7-Zip 默认大字典与 `1..=64` 线程能力。
- **不照抄** 无魔数纯扩展名直存，严禁将 `.wav`、`.ram`、未压缩 `FWS` SWF、`.pdf`、`.iso` 纳入静态 Store。
- **绝不触碰** RAR 写入或专有二进制代码拷贝。
- 在 `DRAFT` 状态下严禁任何 Worker 提前动手改代码。

### 验收门禁（转 `OPEN` 施工后执行）

- `exdevai verify rust` → `rc=0`
- 新增 CLI 旗标（若拍板新增）须在 `verify/` 与 `rust-cli/tests/` 补齐正常路径 + 退化输入 + 退出码用例 → `rc=0`
- `exdevai check` → `rc=0`
- `exdevai scope handoffs/active/archive-003-priority-and-bandizip-followup.md` → `rc=0`

### 决策边界

- 本单当前为 `DRAFT` 待拍板草稿；若涉及修改 `docs/cli-contract.md`、`SPEC.md` 或 `gui-tauri/**`，须在转 `OPEN` 前由 Planner / 人类先定契约或拆分写锁。

## 2. RECEIPT（仅 Worker 填报）

- **交付提交**：`<待转 OPEN 施工后填报>`
- **跨平台验收矩阵**：

| 平台 | 运行环境 | 验收 commit | 门禁结果 | 结论 |
|---|---|---|---|---|
| macos |  |  |  | PENDING |
| windows |  |  |  | PENDING |
| linux |  |  |  | PENDING |

- **写锁自检**：`exdevai scope` → `rc=?`
- **待裁决 / 阻塞项**：当前为 `DRAFT`，等待人类拍板「长任务降优先级方案」与 macOS Bandizip 逆向实测结论。
- **建议上游同步的规则或 Spec 变更**：
