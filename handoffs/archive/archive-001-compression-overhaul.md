---
id: archive-001-compression-overhaul
status: CLOSED
owner: archive-worker
base_commit: 5ff764c
platforms_required:
  - macos
  - windows
  - linux
writable_paths:
  - Cargo.lock
  - rust-core/Cargo.toml
  - rust-core/src/archive/**
  - rust-core/src/tools/compresscmd.rs
  - rust-core/src/tools/benchcmd.rs
  - rust-cli/tests/**
  - verify/**
  - handoffs/active/archive-001-compression-overhaul.md
readonly_specs:
  - AGENTS.md
  - SPEC.md
  - docs/cli-contract.md
  - docs/rust-migration.md
---

## 1. ORDER（仅 Planner / 人类可写，Worker 只读）

### 目标

修复 `rust-core/src/archive/deflate.rs` 在实测 `zpack bench --size 20MB` 中暴露的 **2 个致命 Bug**（`zip --level 1` 随机大文件流损坏、`tar.gz` 单流 >2.4MB 触发 64GiB OOM 崩溃），并系统性消除当前压缩管线相对 macOS Bandizip 与 360Zip 的 **5 处吞吐与策略短板**，在不破坏 CLI JSON 契约与跨 `--jobs` 逐字节确定性的前提下实现稳定性、多核吞吐与 HSA 智能直通全面反超。

---

### 背景与已定位根因（审计实测结论，施工前必读）

在基线 `e13924f` 上实跑 `zpack bench --size 20MB` 暴露两处必现故障，根因均位于 `rust-core/src/archive/deflate.rs:66-101` 的 `run_deflate`：

1. **【P0 致命 Bug 1】`zip --level 1` 压缩高熵/随机大文件产出损坏归档（`corrupt deflate stream`）**
   - **复现**：`zpack bench --size 20MB` 首行即报：`zip lvl=1 解压失败: 解压失败: 写出 src/random.bin 失败: corrupt deflate stream`。
   - **根因**：`deflate_chunk`（`deflate.rs:42`）预分配 `Vec::with_capacity(chunk_data.len() + 1024)`；`level=1` 压缩 128KB 不可压随机数据时膨胀超过 `+1024` 字节将缓冲写满。进入 `FlushCompress::Sync` 分支（`deflate.rs:79-83`）时，代码**先将 `flush_applied = true`** 再调 `compress_vec(&[], output, FlushCompress::Sync)`；因可用容量不足，`compress_vec` 未能吐完同步块并触发 `output.reserve(...)`，但下一轮循环见 `flush_applied == true` 直接 `return Ok(())`，**丢掉了 `00 00 ff ff` 字节对齐缝合点**，导致后续分块拼接成非法 deflate 流。
2. **【P0 致命 Bug 2】单流 `GzipStream`（`tar.gz` 单线程）写满约 2.4MB 直接 64GiB OOM 崩溃**
   - **复现**：`zpack bench --size 20MB` 执行到 `tar.gz lvl=6` 时直接崩溃：`memory allocation of 68719476736 bytes failed`（栈顶 `deflate.rs:96`）。
   - **根因**：`GzipStream::write`（`deflate.rs:410`）复用 `self.scratch`（初始容量 128KB）调用 `run_deflate(..., FlushCompress::None, &mut self.scratch)`。当 `buf` 消费完毕（`consumed == input.len()`）后，`run_deflate` 仍会以空输入 `&[]` 再调一次 `FlushCompress::None`，必然返回 `produced == 0 && total_in == before_in`，触发 `output.reserve(output.capacity().max(OUTPUT_GROW_BYTES))`。每次 `write`（每 128KB）都将常驻的 `self.scratch` 容量翻倍（`128KB × 2^19 = 64GiB`），第 19 次写入即 OOM。

---

### 具体施工要求

#### 1. 彻底修复 `deflate.rs::run_deflate` 的三态刷新与缓冲扩容语义（P0）
- **`FlushCompress::None`**：只要 `consumed == input.len()` 立即 `return Ok(())`，严禁对空切片做无意义的 `None` 空刷。
- **`FlushCompress::Sync`**：输入全部消费后，循环调用 `compress_vec(&[], output, FlushCompress::Sync)`；若调用前 `output.len() == output.capacity()` 先扩容，调用后只要 `output.len() == output.capacity()`（说明 spare capacity 被写满，压缩器内部可能仍留有未吐完的同步刷新尾字节）必须继续扩容并再次调用 `FlushCompress::Sync`，直至调用后 `output.len() < output.capacity()`（确认包括 `00 00 ff ff` 在内的同步块已完整刷出）。
- **`FlushCompress::Finish`**：输入消费完后持续以 `Finish` 刷新，容量满则扩容，直到 `Status::StreamEnd`。
- **有界扩容**：禁止对跨调用复用的 `Vec` 执行 `output.reserve(output.capacity())` 指数翻倍；改为有界增量扩容（例如 `OUTPUT_GROW_BYTES = 32 << 10` 或按未消费输入长度 + 余量估算），并在 `GzipStream` 中确保 `self.scratch` 容量恒定有界（≤ 数百 KB）。

#### 2. 消除大文件每 128KB 重复 `File::open` + 二次 `Seek` + 重建 256KB `Compress` 实例（P1）
- **单次打开顺序读盘喂块**：
  - 当前 `zipwrite.rs:804-834` (`compress_chunk_unit`) 每个 128KB 分块都重新 `File::open` 并 `seek` 两次（读 128KB 块 + 单独回退读 32KB 字典），1GB 文件在 Windows 上产生 8,192 次 `CreateFileW`（反复触发杀软钩子）与 16,384 次 `Seek`。
  - 改为对 `EntryPlan::Chunked` 条目**仅打开一次源文件句柄**顺序读取 128KB 数据块，在读取端内存中滑动保留上一块尾部最多 `32KB`（`CHUNK_DICT_BYTES`）字典字节，将 `(chunk_data, dict_bytes)` 一并派发给工作线程（在飞窗口有界，总驻留内存仅数 MB）。
  - 必须保留「源文件在压缩期间变短 / 被截断」时的明确报错语义（读取总字节数与规划期不一致时报错并清理半成品，绝不写出坏 CRC）。
- **工作线程内复用 `flate2::Compress`**：
  - 当前 `deflate.rs:42` 每压一个 128KB 块或小文件都 `Compress::new(...)` 重新分配并清零约 256KB 内部哈希表与滑窗。
  - 改为在 `zip` 与 `ParallelGzip` 的每个工作线程内常驻复用 `Compress` 实例（通过 `Compress::reset()` + `set_dictionary()` 复位；若同一线程遇到 HSA 降档到 `level 0` 与常规 `level` 切换，可在线程局部按需持有常规 `level` 与 `level 0` 两个实例各自 `reset()`），彻底消除每块 256KB 堆分配。

#### 3. 解锁多核上限 + 共享队列动态抢占（消除静态轮转队头阻塞）+ 死守逐字节确定性（P1）
- **放开 8 核硬锁**：
  - 将 `zipwrite.rs` 的 `COMPRESS_MAX_WORKERS` 与 `tarwrite.rs` 的 `GZIP_MAX_WORKERS` 从 `8` 提升至 `64`（对齐 `compresscmd.rs` 已冻结的 `--jobs 1..=64` 契约范围）。
  - 将 `compresscmd.rs` 的缺省并发上限 `DEFAULT_JOBS_CAP` 从 `8` 提升至 `32`（即未传 `--jobs` 时取 `cpu_count().clamp(1, 32)`，让 16~28 线程现代桌面 CPU 默认跑满）。
- **共享有界队列抢占派单**：
  - 将 `zipwrite.rs` 与 `deflate.rs::ParallelGzip` 中「每线程独立 channel + `idx % worker_count` 静态取模轮转」改为**有界共享任务队列**（用标准库 `Arc<(Mutex<VecDeque<...>>, Condvar)>` 即可，不引入外部重依赖），空闲工作线程主动抢单，消除大小文件或冷热块混排时的队头阻塞。
- **严守跨 `--jobs` 逐字节确定性铁律**：
  - 保留 `HSA_DECISION_LAG = 8` 常量及其快照索引 `group.snapshots[chunk_idx - HSA_DECISION_LAG]` **完全不变**（确保第 247 块触发降档的既有确定性行为与单测 `incompressible_prefix_downgrades_to_store` 100% 兼容）。
  - 优化 `zipwrite.rs::fill_window` 的等待栅栏：**仅当** `entry.hsa_eligible && !group.downgraded && chunk_idx >= HSA_DECISION_LAG` 且 `(chunk_idx - HSA_DECISION_LAG + 1) as u64 * DEFLATE_CHUNK_BYTES as u64 >= HSA_MIN_UNCOMP_BYTES`（即真正进入 30MiB 决策临界区且尚未降档）时，才要求等待 `written_chunks() >= chunk_idx - HSA_DECISION_LAG + 1`；在 30MiB 之前（`hsa_downgrade_due` 恒为 `false`）以及 `group.downgraded == true` 之后（后续块恒为 `level 0`），放开栅栏允许最多 `worker_count + WINDOW_EXTRA_SLOTS` 满并发派单。

#### 4. 非空小条目压胀自动回退 `METHOD_STORE` + 扩充现代高压缩格式静态 HSA 表（P1）
- **小文件压胀回退 Store**：
  - 在 `zipwrite.rs::compress_buffered_unit` 中，当 `level > 0`、未命中静态 `decide_store` 且**源文件非空（`!raw.is_empty()`）**时，若 `deflate_all(&raw, level)` 产出的压缩后长度 **`>= raw.len()`**，丢弃膨胀的 deflate 结果并回退为 `(METHOD_STORE, raw)`（对齐 Bandizip / 360Zip / 7-Zip）。
  - **注意既有测试兼容**：`raw.is_empty()`（0 字节空文件）保持现有 `METHOD_DEFLATE`（2 字节空 deflate 流）不变；`zipwrite.rs` 单测 `mixed_directory_is_deterministic_and_round_trips` 中 `proj/sub/b.bin` 是 70KB 伪随机不可压数据，回退生效后其方法会从 `Deflated` 变为更优的 `Stored`，请同步更新该条单测断言并注明原因。
- **扩充静态 HSA 扩展名与魔数佐证（`INCOMPRESSIBLE_EXTENSIONS` + `MAGIC_SNIFFS`）**：
  - 所有新增后缀**必须配齐对应魔数佐证规则**（防止把改错后缀的纯文本误判为 Store）：
    - ZIP 容器派生格式（偏移 0 魔数 `PK\x03\x04`）：`.docx`、`.xlsx`、`.pptx`、`.apk`、`.ipa`、`.epub`、`.whl`
    - ISO BMFF 现代图像（偏移 4 魔数 `ftyp`）：`.heic`、`.heif`、`.avif`
    - JPEG XL：`.jxl`（偏移 0 裸码流 `\xff\x0a` 或容器头 `\x00\x00\x00\x0cJXL ` 双规则任一命中）
    - WebM / Opus / 压缩归档：`.webm`（偏移 0 `\x1aE\xdf\xa3`）、`.opus`（偏移 0 `OggS`）、`.lz4`（偏移 0 `\x04\x22\x4d\x18`）、`.cab`（偏移 0 `MSCF`）、`.wim` / `.esd`（偏移 0 `MSWIM\0\0\0` 或 `WLPWM\0\0\0`）。

#### 5. 开启 `tar.zst` 原生多线程 + 优化 WinZip AES-256 批量块加密（P1）
- **`tar.zst` 多线程压缩**：
  - 在 `rust-core/Cargo.toml` 为 `zstd` 启用 `"zstdmt"` 特性（基于现有同源 `zstd-sys` 静态编译，**严禁引入任何非系统动态库依赖**）。
  - 在 `tarwrite.rs::build_sink` 的 `Format::TarZst` 分支中，当 `jobs > 1` 时调用 `encoder.multithread(jobs.min(64) as u32)` 开启多线程压缩；在 `benchcmd.rs` 中补充或标注 `tar.zst` 并行基准行（注意保持 `bench` 输出 JSON 字段结构兼容 `docs/cli-contract.md`）。
- **WinZip AES-256（`zipaes.rs`）块级批量加密**：
  - 优化 `rust-core/src/archive/zipaes.rs::AesEncoder::encrypt`：改变当前逐字节判断分支 + 单块 `encrypt_block` 的慢路径，按 16 字节块（或一次批量生成多块密钥流）对对齐区间做成批 XOR，仅首尾零头走逐字节处理；
  - 严格保持小端 CTR 计数器自增与 HMAC-SHA1 密文认证码逐字节等价（现有 `zipaes` 与 `zipwrite` 加密测试、篡改密文测试必须 100% 全过）。

#### 6. 必补门禁与回归单测
- `rust-core/src/archive/deflate.rs`：
  1. `level = 0..=9` 全档位对 **≥ 512KB 高熵伪随机数据** 执行 128KB 分块 + 32KB 字典 + `Sync` 缝合与往返解压测试，断言非末块恒以 `[0x00, 0x00, 0xff, 0xff]` 结尾且解压逐字节一致（覆盖 Bug 1）；
  2. `GzipStream` 连续分块写入 **≥ 6MB 随机 + 文本数据**（≥ 48 次 `write`）往返测试，并断言内部 `scratch.capacity()` 不随写入次数指数增长（覆盖 Bug 2）。
- `rust-core/src/archive/zipwrite.rs`：
  1. 跨 `--jobs 1`、`--jobs 4`、`--jobs 16` 对「大可压文件 + >31MiB 随机前缀触发 HSA 降档文件 + 小随机文件回退 Store + 加密文件」混合输入断言**输出归档逐字节完全一致**；
  2. 新增 `.docx` / `.heic` / `.jxl` / `.webm` 等真魔数直通 `Stored`、伪造魔数仍走 `Deflated` 的单测；
  3. 非空不可压小文件自动回退 `Stored`、0 字节空文件保持 `Deflated` 的单测。
- 端到端实跑 `zpack bench --size 50MB`（建议同时记录 `--release` 下吞吐数据写入下方 `RECEIPT`），确认全程 `exit 0`、零 `解压失败`、零内存异常。

---

### 明确不做（Non-goals）

- **不改任何 CLI 对外 JSON 信封结构、旗标语义或已冻结的错误文案**（详见 `docs/cli-contract.md`；例如 `--jobs` 越界报错仍为 `--jobs 需要 1-64 的整数，收到: ...`）。
- **不引入非系统动态依赖**（macOS `otool -L` / Windows `dumpbin` 维持零第三方动态库）。
- **本单不引入 `libdeflate` 新依赖，也不改动 Windows 7-Zip C++ 静态产线**（已拆分至后续规划工单 `archive-002`）。
- **不修改任何 GUI 目录（`gui-tauri/`、`rust-gui/`、`rust-gui-engine/`）**，也不修改只读规格 `AGENTS.md` / `SPEC.md`。

### 验收门禁

- `exdevai verify rust -- cargo test -p rust-core -p zpack` → `rc=0`
- `exdevai verify rust -- cargo clippy -p rust-core -p zpack --all-targets -- -D warnings` → `rc=0`
- `cargo build --release -p zpack` 后执行 `./target/release/zpack bench --size 50MB` → `rc=0`（stdout `is_success: true`，stderr 零 `解压失败`）
- （macOS / Linux 环境必跑）`ZPACK_BIN="$PWD/target/debug/zpack" bash verify/verify.sh` → `rc=0`
- `exdevai check` → `rc=0`
- `exdevai scope handoffs/active/archive-001-compression-overhaul.md` → `rc=0`
- 跨平台诚实验收原则：若仅在单一平台（如仅 Windows 或仅 macOS）完成实跑验证，交付时状态必须置为 `status: PARTIAL_VERIFIED` 并如实填写矩阵，严禁伪造未实跑平台的 `PASS`。

### 决策边界

- 若发现 `verify/verify.sh` 或历史差分用例对某扩展名的压缩方法有硬编码冲突、或需修改 `writable_paths` 之外的文件，立即停手置 `status: BLOCKED` 并在下方 `RECEIPT` 写明等 Planner / 人类裁决。

## 2. RECEIPT（仅 Worker 填报）

- **交付提交**：`8cc217e`（ORDER 1–4 + AES 批量加密 + 单测）、`03098cf`（ORDER 5a：tar.zst 多线程、worker 上限 64、缺省 `--jobs` 32、bench 并行行）、`41a0428`（ORDER 6：端到端回归测试）。验收 commit 为 `41a0428`；本回执单独提交。仅在本地 `main` 上提交，未 push。
- **跨平台验收矩阵**：

| 平台 | 运行环境 | 验收 commit | 门禁结果 | 结论 |
|---|---|---|---|---|
| macos | 未实跑（接手机器只有 Windows） | — | 未跑（`verify.sh` 也未跑） | PENDING |
| windows | `windows/amd64`：Win11 26200 x64、28 线程、rustc 1.100.0（`stable-x86_64-pc-windows-msvc`）、exdevai 0.5.0 | `41a0428` | test `rc=101`；clippy `rc=101`；`build --release` `rc=0`；`bench --size 50MB` `rc=0`（`is_success:true`，stderr 零 `解压失败`）；`verify.sh` 不适用（仅 macOS/Linux）；`exdevai check` `rc=0`；`exdevai scope` `rc=0` | PARTIAL |
| linux | 未实跑（接手机器只有 Windows） | — | 未跑（`verify.sh` 也未跑） | PENDING |

  Windows 行里两道红门禁的实情（与同机基线 `b23d242` 对比：不比绝对数，比失败集合）：
  - **test**：`cargo test -p rust-core -p zpack --no-fail-fast` 在**未改动的基线上就是** `rc=101`——40 个平台性失败（无符号链接特权、系统错误文案本地化、路径分隔符、夹具根目录名判定），修后失败集合与基线**逐项相同**；通过数 502 → 523（新增 21 个全绿）。本单相关的 deflate / zipwrite / tarwrite / zipaes / workqueue / benchcmd / `bench_clean` 测试全过。
  - **clippy**：`-D warnings` 在 rustc 1.100.0 上**基线就是** `rc=101`。全目标不带 `-D` 扫一遍共 17 条告警，全部落在存量位置，**本单改动新增 0 条**（`-D` 模式下打印的诊断 23 → 17 条）；其中 9 条在写锁外，见待裁决 2。
  - **动态依赖**：修前修后 Release 的导入表相同（16 个，全为 Windows 出厂 DLL）——`zstdmt` 进的是同一份静态 libzstd。

- **基准实测摘要（`zpack bench --size 50MB` Release 数据）**：

  修复版 `41a0428` 共跑 8 次（同一提交的两次 Release 构建产物）：每次都 `rc=0`、`is_success:true`、11 行齐全、零 `解压失败`、临时目录清干净，全程 10–14 秒（其中 tar.xz 一行 7–10 秒）。zip / tar.zst / tar.xz 各行是单线程（`--jobs 1`），「并行」两行取缺省 `--jobs`（本机 28）。本机没构建官方 7-Zip 静态库，所以没有 7z 行。

  下表是首跑的数。本机的绝对吞吐随机器状态波动很大：8 次里 zip lvl=6 的压缩在 68–150 MB/s 之间、tar.gz 并行在 462–920 MB/s 之间、tar.xz 在 4.9–7.2 MB/s 之间，比值每次都一样。所以绝对值别过度解读——下面的修前 / 修后对照是同场景交错跑的，那一组才说明问题。

  | 行 | 级别 | 压缩 MB/s | 解压 MB/s | 比值 |
  |---|---|---|---|---|
  | zip | 1 | 256.8 | 613.9 | 53.32% |
  | zip | 6 | 150.1 | 1356.8 | 50.34% |
  | zip | 9 | 138.7 | 1345.1 | 50.20% |
  | tar.gz | 1 | 250.9 | 414.6 | 53.31% |
  | tar.gz | 6 | 147.7 | 1545.0 | 50.33% |
  | tar.gz | 9 | 134.0 | 1437.8 | 50.19% |
  | tar.gz 并行 | 6 | 920.3 | 1498.4 | 50.38% |
  | tar | 0 | 2431.8 | 1467.5 | 100.00% |
  | tar.zst | 6 | 1534.3 | 1585.9 | 50.01% |
  | tar.xz | 6 | 7.2 | 250.1 | 50.01% |
  | tar.zst 并行 | 6 | 1643.8 | 1575.6 | 50.01% |

  同机基线 `b23d242` 的 Release 跑同一条命令，两个 P0 原样复现：`zip lvl=1 解压失败: … corrupt deflate stream`；随后在 `tar.gz lvl=6` 处 `memory allocation of 68719476736 bytes failed` 进程 abort（`rc=127`、stdout 0 字节、临时目录残留）。

  修前 / 修后吞吐对照（两个 Release 二进制、同一台机器、level 6、各跑一次的墙钟时间）：

  | 场景 | `--jobs` | 修前 `b23d242` | 修后 `41a0428` | 产物 |
  |---|---|---|---|---|
  | 256MB 半可压单文件 → zip | 1 / 8 / 32 | 0.85s / 0.31s / 0.31s | 0.37s / 0.20s / 0.20s | sha256 修前 = 修后 = 跨 jobs 一致 |
  | 384MB 高可压单文件 → zip | 1 / 8 / 32 | 1.04s / 0.38s / 0.40s | 0.37s / 0.25s / 0.26s | 同上 |
  | 同上 → tar.gz 单流 | 1 | 9.8s 后 64GiB OOM abort，留半成品 | 0.82s，`rc=0` | — |
  | 同上 → tar.gz 并行 | 8 / 32 | 0.42s / 0.39s | 0.29s / 0.23s | sha256 修前 = 修后一致 |
  | 同上 → tar.zst | 1 | 0.32s | 0.34s | sha256 修前 = 修后一致（38258 字节） |
  | 同上 → tar.zst | 8 / 32 | 0.33s / 0.34s（单线程字节） | 0.23s / 0.25s（多线程字节） | 不同：38024 字节，libzstd 作业切分 |
  | 4000 × 16KB 小文件 → zip | 1 / 8 / 32 | 2.37s / 0.69s / 0.73s | 0.86s / 0.41s / 0.38s | sha256 修前 = 修后 = 跨 jobs 一致 |
  | 缺省 `--jobs`（上限 8 → 32）→ zip | 缺省 | 0.49s / 0.36s / 0.71s | 0.18s / 0.23s / 0.38s | sha256 一致 |

  最后一行的三个数依次是 256MB 半可压 / 384MB 高可压 / 4000 小文件三种语料。

- **写锁自检**：`exdevai scope handoffs/active/archive-001-compression-overhaul.md` → `rc=0`。改动只在 `rust-core/src/archive/**`（deflate.rs / zipwrite.rs / zipaes.rs / tarwrite.rs / mod.rs / 新增 workqueue.rs）、`rust-core/src/tools/compresscmd.rs`、`rust-core/src/tools/benchcmd.rs`、`rust-core/Cargo.toml`、`rust-cli/tests/bench_clean.rs`（新增）与本工单；`Cargo.lock`、`verify/**` 未动；写锁外零改动，未触发 BLOCKED 边界。
- **待裁决 / 阻塞项**：
  1. **test 门禁在 Windows 上拿不到 `rc=0`**，且与本单无关：基线就有 40 个平台性失败。要 `rc=0` 需在 macOS / Linux 上实跑，或另开工单让这批测试平台感知。
  2. **clippy 门禁在 rustc 1.100.0 上拿不到 `rc=0`**，且大头在写锁外：9 条存量分别是 `process.rs:41` / `:237`、`burn/mod.rs:137` / `:805` / `:817`、`burn/windows.rs:553`、`office/process.rs:96`、`pdf/dests.rs:124`、`pdf/merge.rs:96`；其中 `chunks_exact_to_as_chunks`（wimread / dests / merge 三处）、`type_complexity`、`needless_bool`、`cloned_ref_to_slice_refs` 是跨平台的新 lint，macOS 上大概率同样红。写锁内另有 8 条存量（Windows 专属死代码为主：`containertests.rs:2189`、`tarlenient.rs:306`、`tarwrite.rs:627`、`writeout.rs:23`、`zipwrite.rs:1502` / `:1588`、`rust-cli/tests/toolprocess.rs:246`，以及跨平台的 `wimread.rs:298`），与 ORDER 无关，本单没动。请裁决：另开清债工单，或调整门禁。
  3. **`verify.sh` 未跑**（只在 macOS / Linux 可跑）。已逐条读过：对压缩方法的硬断言只有「jpg 魔数 Store 直通」，其余是往返 / 退出码 / 同 `--jobs` 确定性，与本单的 Store 回退、HSA 扩表、共享队列不冲突。
  4. **三处对外行为变化**（都在 ORDER 里，提请同步文档）：非空小条目压胀时改落 `Stored`，这类归档的字节与旧版不同（更小）；`tar.zst` 在 `--jobs > 1` 时产物字节与单线程不同，由 libzstd 的作业切分决定——**不承诺跨 `--jobs` 逐字节一致**（zip 与 tar.gz 仍然承诺）；缺省 `--jobs` 上限 8 → 32。
  5. **顺手修的第三处缺陷**（不在 ORDER 里，但同一根因）：并行 gzip 的输入恰为 128KB 整倍数时没有任何块被标成末块，产出的流缺 final 块、解压报 incomplete deflate stream；现在 `finish()` 在缓冲为空时补派一个空的末块。单测 `parallel_gzip_output_is_independent_of_worker_count` 覆盖。
  6. **性能观察**（未处理）：level 1 压不可压数据会膨胀约 5.5%（zlib-rs 的 level-1 快速路径），在 30MiB 的 HSA 降档之前一直如此——上表 zip lvl=1 的比值因此比 lvl=6 差约 3 个点；并行在 8 → 32 线程几乎不再提速，我的推断是派单端（单线程顺序读盘 + 按序落盘）成了瓶颈，未做剖析证实。
- **建议上游同步的规则或 Spec 变更**：
  1. `docs/cli-contract.md`：缺省 `--jobs` 改为 `min(核数, 32)`（原 8）；`tar.zst` 在 `--jobs > 1` 时多线程压缩，产物不保证跨 `--jobs` 一致；`bench` 多一行 `tar.zst 并行`（字段结构不变）。
  2. `SPEC.md` 的 zip 写入小节：写明「非空条目 deflate 后不小于原长即落 `Stored`，空文件保持 `Deflated`」；HSA 扩展名表补 docx / xlsx / pptx / apk / ipa / epub / whl、heic / heif / avif、jxl、webm、opus、lz4、cab、wim / esd 及各自的魔数佐证规则。
  3. `AGENTS.md` 环境事实：Rust 仓库在 Windows 实测机上的门禁基线（40 个平台性测试失败、17 条 clippy 存量），以及「编译用 `cargo +stable-x86_64-pc-windows-msvc`」；验收时按「与基线失败集合之差」判断。
  4. 后续工单候选：分块管线里的块级 stored 回退（让 level 1–9 对不可压块不膨胀）；派单端并行化。
  5. 约定：引擎里需要随机数的入口留可注入的种子缝（本单是 `zipwrite` 测试里的 `with_seeded_rng`），否则「跨 `--jobs` 逐字节一致」对带密码的归档没法测。
