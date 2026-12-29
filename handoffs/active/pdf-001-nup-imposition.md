---
id: pdf-001-nup-imposition
status: OPEN
owner: pdf-worker
base_commit: 60341ea
platforms_required:
  - windows
  - macos
writable_paths:
  - rust-core/src/pdf/**
  - rust-core/src/tools/pdfcmd.rs
  - rust-core/src/tools/skill.md
  - rust-core/src/contract/catalog.rs
  - rust-core/tests/golden/help/pdf.txt
  - verify/verify.sh
  - docs/cli-contract.md
  - handoffs/active/pdf-001-nup-imposition.md
readonly_specs:
  - AGENTS.md
  - SPEC.md
  - docs/cli-contract.md
---

## 1. ORDER（仅 Planner / 人类可写，Worker 只读）

### 目标

新增 `zpack pdf nup`（多页拼版）：把一份或多份 PDF 的页面按 `--grid <列x行>` 网格拼到指定纸型（缺省 A4）上，输出单一 PDF——「多页打印到一张纸 / 批量打印到一个 PDF」的离线版本，产物再用任意打印方式输出；多输入先合并再拼版。纯 Rust、零新增依赖：复用 `lopdf` 与 `pdf/` 现有的 merge / 几何（`Affine`、`best_fit`、`source_geometry`）/ 纸型 / 页码规格件，核心为 **Form XObject 拼版**（每个源页包成自带 `/Resources` 的 XObject，多页同纸时各页同名资源不冲突；`resize` 那种只在原内容流前后垫矩阵的做法一页一纸才够用）。

### 施工范围

- 引擎 `rust-core/src/pdf/nup.rs`：
  1. 每个选中页 → Form XObject：内容流解压，前垫 `q 折算矩阵 cm 裁剪框 re W n`、后垫 `Q`（`/Rotate` 折算、裁剪框裁掉框外内容，同 resize），flate2 压回；`/BBox` 取观看态裁剪框，`/Resources` 取页面有效资源（含页树继承）。
  2. 按 `cols×rows` 切片成张，每张新建页（MediaBox = 纸型）；格子几何 `cell_w = (纸宽 − 2·边距 − (cols−1)·间距) / cols`，自上而下排；`--order across|down` 定先横后竖还是先竖后横；`--each-file-new-sheet` 不跨文件拼张。
  3. 格内缩放居中：`--fit fit`（装满格子）| `shrink`（只缩不放，对应「缩小过大页面」）| `none`（原大）| `--percent N`；`--auto-rotate` 横页在竖格里转 90°（取缩放更大的摆法）。
  4. 每格 `q a 0 0 d e f cm /FmK Do Q`；`--border` 画格框，`--cut-lines` 在间距中线画虚线；`--copies N` 整张重复。
  5. 页树只挂新页，原页对象回收；多输入走现有 merge；`save_document` 落盘。
- CLI `pdfcmd.rs`：`zpack pdf nup <a.pdf> [b.pdf …] --output <输出.pdf> [--grid 2x2] [--size a4|a4l|letter|210x297mm] [--margin 0] [--gutter 0] [--order across|down] [--fit fit|shrink|none | --percent 100] [--auto-rotate] [--border] [--cut-lines] [--copies 1] [--pages 1-3,5] [--each-file-new-sheet] [--password 密码] [--quiet]`；stdout 单条 JSON 契约，`data`：`output` / `inputs` / `input_count` / `page_count` / `grid` / `paper` / `sheet_count` / `copies` / `size_bytes`；错误文案中文要点，失败不留半成品。
- `pdf -h` 金样 `tests/golden/help/pdf.txt` → `gen_catalog.py` 重生成 `contract/catalog.rs`；`tools/skill.md` 与 `docs/cli-contract.md` 同步子命令说明。
- `verify/verify.sh` 门禁用例：正常路径（单文件 2x2、多文件合并拼版、copies / border / cut-lines）+ 退化输入（零页、缺 --output、grid 非法、未知旗标）+ 退出码。

### 明确不做（Non-goals）

- 不驱动物理打印机、不调系统打印 API（产物是 PDF，跨平台）。
- v1 不搬运页面标注（Link / Widget 等，过程日志点名），不做灰度、小册子、发票 OCR 识别。
- 不动 `tools/mod.rs` / `Cargo.toml`：不加依赖、不加顶层命令，`nup` 是 `pdf` 的子命令。

### 验收门禁

- `exdevai verify rust`（clippy -D warnings / build / test workspace） → rc=0
- `exdevai verify e2e`（含 `verify.sh` 新增 nup 用例） → rc=0
- `exdevai check` → rc=0
- `exdevai scope handoffs/active/pdf-001-nup-imposition.md` → rc=0
- `rust-core/tests/cli_contract.rs` 的 `pdf -h` 金样逐字节比对通过（金样与 `catalog.rs` 同步）

### 决策边界

- 若发现 `SPEC.md` 或 `docs/*.md` 内部矛盾、或需改白名单外文件，立即停手置 `status: BLOCKED` 并在下方 `RECEIPT` 写明等裁决。

## 2. RECEIPT（仅 Worker 填报）

- **交付提交**：`<待填报>`
- **跨平台验收矩阵**：

| 平台 | 运行环境 | 验收 commit | 门禁结果 | 结论 |
|---|---|---|---|---|
| windows | `<windows/amd64>` | `<sha>` | `rc=?` | PENDING |
| macos | `<darwin/arm64>` | `<sha>` | `rc=?` | PENDING |

- **写锁自检**：`exdevai scope handoffs/active/pdf-001-nup-imposition.md` → `rc=?`
- **待裁决 / 阻塞项**：
- **建议上游同步的规则或 Spec 变更**：
