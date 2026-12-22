//! deflate 分块压缩与 gzip 壳：zip 的大单文件分块并行与 tar.gz 的并行 gzip 共用一套架构
//! （128KB 分块 + 跨块字典衔接 + sync-flush 缝合点 + CRC 拼合）。算法由 flate2（zlib-rs）接管，
//! 这里只写编排——Go 侧对应 `core/zip.go` 的分块函数与 `core/gzip_parallel.go`。

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::{Arc, mpsc};

use flate2::{Compress, Compression, FlushCompress, Status};

use super::workqueue::{WorkQueue, WorkerQueue};

/// 大单文件分块并行压缩的分块粒度（128KB，缝合点严格等距；pigz 同款架构）
pub const DEFLATE_CHUNK_BYTES: usize = 128 << 10;

/// 分块字典衔接长度：每块 deflate 预置前块尾部 32KB——跨块回引的依据是连续解码器的
/// 滑窗（32KB）里还留着同源字节
pub const CHUNK_DICT_BYTES: usize = 32 << 10;

/// gzip 头（RFC 1952）：magic 1F 8B + method 08 + flags 00 + mtime 00000000 + XFL 00 + OS FF
pub const GZIP_HEADER: [u8; 10] = [0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff];

/// 压缩输出缓冲的初始余量（字节）：够装下不可压数据的块头与缝合点，一般不用再扩。
/// 留到 16KB 是因为 `level=1` 的不可压数据会膨胀约 5%（zlib-rs 在滑窗滚动后不再发 stored 块），
/// 128KB 的块要多出约 7KB
const OUTPUT_HEADROOM_BYTES: usize = 16 << 10;

/// 输出缓冲写满时的增量扩容（字节）。固定增量、不按现有容量翻倍——跨调用复用的缓冲
/// 不会越用越大（曾经每次写入都把常驻缓冲翻一倍，128KB 翻 19 次就是 64GiB）
const OUTPUT_GROW_BYTES: usize = 32 << 10;

/// 输出缓冲还有余量、压缩器却不吃进时的错误文案（正常情况下到不了这里）
const DEFLATE_STALL_TEXT: &str = "deflate 压缩器无进展";

/// 工作线程异常退出的错误文案
const WORKER_LOST_TEXT: &str = "gzip 压缩线程异常退出";

/// 首个错误的留底：`io::Error` 不能克隆，包成共享指针，之后每次写入都报它
type SharedError = Arc<io::Error>;

/// 压缩档（0-9）：0 = 全 Store（stored 块）
pub type DeflateLevel = u32;

/// stored 块所在的压缩档
pub const STORE_LEVEL: DeflateLevel = 0;

/// RFC 1951 单个 stored deflate 块的最大载荷（65535 字节）
const MAX_STORED_BLOCK_BYTES: usize = u16::MAX as usize;

/// RFC 1951 非末块的 sync-flush 空 stored 块（字节对齐缝合点，尾 4 字节为 `00 00 ff ff`）
const SYNC_FLUSH_EMPTY_STORED_BLOCK: [u8; 5] = [0x00, 0x00, 0x00, 0xff, 0xff];

/// RFC 1951 末块的空 stored 块（`BFINAL = 1`, `BTYPE = 00`, `LEN = 0`, `NLEN = 0xffff`）
const FINAL_EMPTY_STORED_BLOCK: [u8; 5] = [0x01, 0x00, 0x00, 0xff, 0xff];

/// 纯 Rust 直接编码 RFC 1951 stored deflate 分块：免掉 `Compress::new(0)` 约 300 KiB 堆分配与清零，
/// 保持非末块以 `00 00 ff ff` 字节对齐缝合点收尾、末块以 `BFINAL=1` 收尾
pub fn encode_stored_deflate_chunk(chunk_data: &[u8], is_last: bool) -> Vec<u8> {
    if chunk_data.is_empty() {
        return if is_last {
            FINAL_EMPTY_STORED_BLOCK.to_vec()
        } else {
            SYNC_FLUSH_EMPTY_STORED_BLOCK.to_vec()
        };
    }
    let slice_count = chunk_data.len().div_ceil(MAX_STORED_BLOCK_BYTES);
    let seam_bytes = if is_last { 0 } else { SYNC_FLUSH_EMPTY_STORED_BLOCK.len() };
    let mut output = Vec::with_capacity(chunk_data.len() + slice_count * 5 + seam_bytes);
    for (slice_idx, slice) in chunk_data.chunks(MAX_STORED_BLOCK_BYTES).enumerate() {
        let final_bit = u8::from(is_last && slice_idx + 1 == slice_count);
        let len_u16 = slice.len() as u16;
        output.push(final_bit);
        output.extend_from_slice(&len_u16.to_le_bytes());
        output.extend_from_slice(&(!len_u16).to_le_bytes());
        output.extend_from_slice(slice);
    }
    if !is_last {
        output.extend_from_slice(&SYNC_FLUSH_EMPTY_STORED_BLOCK);
    }
    output
}

/// zlib-rs 的快速档：对高熵数据用定长 Huffman 码，压出来比原数据还长（约 5.5%）——
/// 其余档位（2-9）在块级自己会比较 stored 形态，不会膨胀
const QUICK_LEVEL: DeflateLevel = 1;

/// 分块压缩器：工作线程各持一个，记住本线程的压缩档。**每块新建底层压缩器**——
/// zlib-rs 的 `reset()` 不清滑窗，复用的实例压同一块，产出会随它之前压过什么而变
/// （长度相同、都解得回，但字节不同；带预置字典时必现），跨 `--jobs` 逐字节一致就守不住了。
/// 每块多花的是一次约 300KB 的清零分配，远小于压一块的时间
///
/// 压胀回退：`level > 0` 压出的块比原数据还长时，同一块再压成 stored 块，更短就采用它
/// （128KB 的块只多约 15 字节的块头）。stored 块只是把原数据原样搬进滑窗，连续解码器
/// 解完之后的窗口与原数据完全一致，下一块的 32KB 预置字典照样合法
pub struct ChunkDeflater {
    level: DeflateLevel,
}

impl ChunkDeflater {
    pub fn new(level: DeflateLevel) -> Self {
        ChunkDeflater { level }
    }

    /// 本压缩器的压缩档
    pub fn level(&self) -> DeflateLevel {
        self.level
    }

    /// 单次压缩整段数据（不做块级 stored 二次压缩回退）：供 `zip` 小条目整条目压缩使用，
    /// 调用方在压后 `>= 原长` 时直接丢弃并落 `METHOD_STORE`，无需白压一遍 stored 流
    pub fn compress_once(&self, data: &[u8]) -> io::Result<Vec<u8>> {
        let mut output = Vec::with_capacity(data.len() + OUTPUT_HEADROOM_BYTES);
        let mut compressor = Compress::new(Compression::new(self.level), false);
        compress_chunk(&mut compressor, data, true, &[], &mut output)?;
        Ok(output)
    }

    /// 压缩一个分块（语义同 [`deflate_chunk`]）
    pub fn compress(
        &self,
        chunk_data: &[u8],
        is_last: bool,
        dictionary: &[u8],
    ) -> io::Result<Vec<u8>> {
        if self.level == STORE_LEVEL {
            return Ok(encode_stored_deflate_chunk(chunk_data, is_last));
        }
        let mut output = Vec::with_capacity(chunk_data.len() + OUTPUT_HEADROOM_BYTES);
        let mut compressor = Compress::new(Compression::new(self.level), false);
        compress_chunk(
            &mut compressor,
            chunk_data,
            is_last,
            dictionary,
            &mut output,
        )?;
        if chunk_data.is_empty() || output.len() <= chunk_data.len() {
            // stored 形态至少是「原长 + 块头」：压出来没超过原长的块不可能被它比下去，不用比
            return Ok(output);
        }
        let stored_output = encode_stored_deflate_chunk(chunk_data, is_last);
        Ok(if stored_output.len() < output.len() {
            stored_output
        } else {
            output
        })
    }
}

/// 用一个压缩器压一个分块：预置字典、收尾（先复位一次：对新建的实例是空操作）
fn compress_chunk(
    compressor: &mut Compress,
    chunk_data: &[u8],
    is_last: bool,
    dictionary: &[u8],
    output: &mut Vec<u8>,
) -> io::Result<()> {
    // 复位 = 新建实例的状态；字典要在复位之后、动工之前预置
    compressor.reset();
    if !dictionary.is_empty() {
        compressor.set_dictionary(dictionary)?;
    }
    run_deflate(compressor, chunk_data, closing_flush(is_last), output)
}

/// 分块收尾的 flush：末块以 final 块收尾，其余以 sync flush 收尾
fn closing_flush(is_last: bool) -> FlushCompress {
    if is_last {
        FlushCompress::Finish
    } else {
        FlushCompress::Sync
    }
}

/// 压缩一个分块：`dictionary` 非空时预置（raw deflate 模式字典不入流，连续解码器滑窗含
/// 同源字节故距离引用合法）；非末块以 sync flush 收尾（空 stored 块，字节对齐的缝合点
/// `00 00 ff ff`），末块以 final 块收尾。各块的输出按序拼接即一条完整的 deflate 流
pub fn deflate_chunk(
    chunk_data: &[u8],
    level: DeflateLevel,
    is_last: bool,
    dictionary: &[u8],
) -> io::Result<Vec<u8>> {
    ChunkDeflater::new(level).compress(chunk_data, is_last, dictionary)
}

/// 压缩整段数据成一条 raw deflate 流（小条目整条目压缩用）
pub fn deflate_all(data: &[u8], level: DeflateLevel) -> io::Result<Vec<u8>> {
    deflate_chunk(data, level, true, &[])
}

/// 把 `input` 全部喂给压缩器，再施加 `final_flush`。三种收尾各有各的完成判据：
///
/// - [`FlushCompress::None`]：输入吃完即返回——不对空切片做无意义的空刷；
/// - [`FlushCompress::Sync`]（及 Full / Block）：输入吃完后刷出收尾块。调用之后缓冲
///   **恰好写满** = 压缩器内部可能还留着没吐完的尾字节（含缝合点 `00 00 ff ff`）：扩容后
///   用同一个 flush 再调，直到某次调用之后留有余量，才算收尾块完整刷出；
/// - [`FlushCompress::Finish`]：刷到 `Status::StreamEnd` 为止，容量满则扩容。
///
/// 扩容一律是固定增量（`OUTPUT_GROW_BYTES`），不按现有容量翻倍
pub fn run_deflate(
    compressor: &mut Compress,
    input: &[u8],
    final_flush: FlushCompress,
    output: &mut Vec<u8>,
) -> io::Result<()> {
    let mut consumed = 0usize;
    while consumed < input.len() {
        let before_in = compressor.total_in();
        let status = compressor.compress_vec(&input[consumed..], output, FlushCompress::None)?;
        let eaten = (compressor.total_in() - before_in) as usize;
        consumed += eaten;
        match status {
            Status::StreamEnd => return Ok(()),
            // 没进 = 输出缓冲满了（压缩器只在 spare capacity 上写）：扩容再来
            _ if output.len() == output.capacity() => grow_output(output),
            Status::Ok | Status::BufError if eaten > 0 => {}
            Status::Ok | Status::BufError => return Err(io::Error::other(DEFLATE_STALL_TEXT)),
        }
    }
    match final_flush {
        FlushCompress::None => Ok(()),
        FlushCompress::Finish => loop {
            reserve_spare(output);
            if compressor.compress_vec(&[], output, FlushCompress::Finish)? == Status::StreamEnd {
                return Ok(());
            }
        },
        draining_flush => loop {
            reserve_spare(output);
            compressor.compress_vec(&[], output, draining_flush)?;
            if output.len() < output.capacity() {
                return Ok(());
            }
        },
    }
}

/// 缓冲写满：按固定增量扩一点
fn grow_output(output: &mut Vec<u8>) {
    output.reserve_exact(OUTPUT_GROW_BYTES);
}

/// 保证缓冲里至少还有一格余量（写满了就扩）
fn reserve_spare(output: &mut Vec<u8>) {
    if output.len() == output.capacity() {
        grow_output(output);
    }
}

/// 分块 CRC 拼合：按序喂入各块的 CRC 与字节数，得到整条数据的 CRC32（zlib crc32_combine
/// 的公开算法，crc32fast 内置）——免二次读盘
#[derive(Debug)]
pub struct CombinedCrc {
    hasher: crc32fast::Hasher,
    len: u64,
}

impl CombinedCrc {
    pub fn new() -> Self {
        CombinedCrc {
            hasher: crc32fast::Hasher::new(),
            len: 0,
        }
    }

    /// 并入下一块
    pub fn push(&mut self, chunk_crc: u32, chunk_len: usize) {
        self.hasher
            .combine(&crc32fast::Hasher::new_with_initial_len(
                chunk_crc,
                chunk_len as u64,
            ));
        self.len += chunk_len as u64;
    }

    /// 整条数据到目前为止的 (CRC32, 字节数)
    pub fn finish(&self) -> (u32, u64) {
        (self.hasher.clone().finalize(), self.len)
    }
}

impl Default for CombinedCrc {
    fn default() -> Self {
        Self::new()
    }
}

/// 从留底复制出一个报错用的 `io::Error`（显示文案与类别同原错误）
fn shared_error(shared: &SharedError) -> io::Error {
    io::Error::new(shared.kind(), Arc::clone(shared))
}

/// 一块原始数据的 CRC32
pub fn chunk_crc(chunk_data: &[u8]) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(chunk_data);
    hasher.finalize()
}

/// gzip 尾：CRC32 + ISIZE（各 4 字节小端）
pub fn gzip_footer(crc: u32, total_len: u64) -> [u8; 8] {
    let mut footer = [0u8; 8];
    footer[..4].copy_from_slice(&crc.to_le_bytes());
    footer[4..].copy_from_slice(&(total_len as u32).to_le_bytes());
    footer
}

/// 共享任务队列的容量余量（线程数之外再排几件）：在飞的块数有界（线程数 × 2 上下），
/// 内存不随输入涨
const QUEUE_EXTRA_SLOTS: usize = 2;

/// 并行 gzip 写入器（`io::Write`）：tar 数据 → 128KB 分块并行 deflate → 单个 gzip 成员
/// （头 + 各块 raw deflate 按序拼接 + 尾）。不做字典衔接：gzip 是一个连续流，这里图的是
/// 多核加速，比值损失 <0.1%（pigz -i 独立模式同方案）。`--jobs 1` 用 [`GzipStream`]
pub struct ParallelGzip<W: Write> {
    output: W,
    /// 当前未满块的缓冲
    buffer: Vec<u8>,
    /// 有界共享任务队列：空闲线程先到先得，没有轮转派单的队头阻塞
    jobs: WorkQueue<ChunkJob>,
    results: mpsc::Receiver<DeliveredChunk>,
    /// 在飞块数上限（已派出尚未写出的总块数，含排队 + 压缩中 + 乱序缓存）：防止慢块之后
    /// 已完成的后续块在无界通道 / `ready` 里无限堆积
    max_in_flight: usize,
    /// 已派出的块数 / 已收回的块数 / 下一个要写出的块序号
    dispatched_count: usize,
    received_count: usize,
    next_write_idx: usize,
    /// 乱序到达的结果（按序号排）
    ready: BTreeMap<usize, Result<ChunkOutput, SharedError>>,
    crc: CombinedCrc,
    /// 首个错误：写出失败后记住，后续写入一律报它
    failed: Option<SharedError>,
}

/// 派给工作线程的一个分块
struct ChunkJob {
    chunk_idx: usize,
    data: Vec<u8>,
    is_last: bool,
}

/// 工作线程交回的一个分块：块序号 + 压缩字节 + 原始数据的 CRC / 字节数
struct ChunkOutput {
    compressed: Vec<u8>,
    crc: u32,
    raw_len: usize,
}

/// 工作线程交回一件活：块序号 + 产物（或这一块的失败）
type DeliveredChunk = (usize, Result<ChunkOutput, SharedError>);

impl<W: Write> ParallelGzip<W> {
    /// 起工作线程并写出 gzip 头。`worker_count` 至少 1（传 0 也按 1 算）
    pub fn new(mut output: W, worker_count: usize, level: DeflateLevel) -> io::Result<Self> {
        output.write_all(&GZIP_HEADER)?;
        let worker_count = worker_count.max(1);
        let max_in_flight = worker_count * 2 + QUEUE_EXTRA_SLOTS;
        let jobs = WorkQueue::new(worker_count + QUEUE_EXTRA_SLOTS);
        let (result_sender, results) = mpsc::channel::<DeliveredChunk>();
        for _ in 0..worker_count {
            let thread_jobs = jobs.worker_handle();
            let thread_results = result_sender.clone();
            std::thread::spawn(move || gzip_worker(thread_jobs, thread_results, level));
        }
        // 工作线程各留一个克隆，原句柄在这里丢掉：全部线程结束时接收端才报 Disconnected
        drop(result_sender);
        Ok(ParallelGzip {
            output,
            buffer: Vec::with_capacity(DEFLATE_CHUNK_BYTES),
            jobs,
            results,
            max_in_flight,
            dispatched_count: 0,
            received_count: 0,
            next_write_idx: 0,
            ready: BTreeMap::new(),
            crc: CombinedCrc::new(),
            failed: None,
        })
    }

    /// 派出一个分块。先写出已到达的块；若在飞块数触及上限则阻塞等待至少一块落盘，
    /// 确保通道与 `ready` 映射的内存驻留恒定有界
    fn dispatch(&mut self, data: Vec<u8>, is_last: bool) -> io::Result<()> {
        self.write_ready(false)?;
        while self.dispatched_count - self.next_write_idx >= self.max_in_flight {
            let Ok((chunk_idx, delivered)) = self.results.recv() else {
                return Err(io::Error::other(WORKER_LOST_TEXT));
            };
            self.received_count += 1;
            self.ready.insert(chunk_idx, delivered);
            self.flush_contiguous_ready()?;
        }
        self.jobs.push(ChunkJob {
            chunk_idx: self.dispatched_count,
            data,
            is_last,
        });
        self.dispatched_count += 1;
        Ok(())
    }

    /// 将 `ready` 中从 `next_write_idx` 起已连续就绪的块依次写出
    fn flush_contiguous_ready(&mut self) -> io::Result<()> {
        while let Some(delivered) = self.ready.remove(&self.next_write_idx) {
            let chunk = delivered.map_err(|failure| shared_error(&failure))?;
            self.output.write_all(&chunk.compressed)?;
            self.crc.push(chunk.crc, chunk.raw_len);
            self.next_write_idx += 1;
        }
        Ok(())
    }

    /// 按序写出已到达的块。`drain_all` = 等到已派出的块全部到齐（收尾用）
    fn write_ready(&mut self, drain_all: bool) -> io::Result<()> {
        loop {
            // 收尾时已派出的块必须全部到齐；通道先关 = 有线程半路退出了
            let arrived = if drain_all && self.received_count < self.dispatched_count {
                self.results.recv().ok()
            } else {
                self.results.try_recv().ok()
            };
            let Some((chunk_idx, delivered)) = arrived else {
                break;
            };
            self.received_count += 1;
            self.ready.insert(chunk_idx, delivered);
        }
        self.flush_contiguous_ready()?;
        // 收尾时到齐的块缺了中间某块（或通道先关）：有线程压到一半退出了。
        // 平时不管——多个线程乱序交活是常态，前面的块还在飞
        if drain_all && self.next_write_idx < self.dispatched_count {
            return Err(io::Error::other(WORKER_LOST_TEXT));
        }
        Ok(())
    }

    /// 收尾：冲末块 → 等全部块写出 → gzip 尾
    pub fn finish(&mut self) -> io::Result<()> {
        if let Some(failed_err) = &self.failed {
            return Err(shared_error(failed_err));
        }
        if !self.buffer.is_empty() {
            let last_chunk = std::mem::take(&mut self.buffer);
            self.dispatch(last_chunk, true)?;
        } else {
            // 输入是空的，或恰好是整块数：到现在为止没有哪一块是末块——补一个空的 final 块收尾
            // （整块数的输入曾经就这么漏掉 final 块，整条流不完整）
            self.dispatch(Vec::new(), true)?;
        }
        // 关派单队列：排着的活做完，线程收工
        self.jobs.close();
        self.write_ready(true)?;
        let (crc, total_len) = self.crc.finish();
        self.output.write_all(&gzip_footer(crc, total_len))?;
        self.output.flush()
    }

    /// 收尾后交回底层写入器
    pub fn into_inner(self) -> W {
        self.output
    }
}

/// 工作线程：从共享队列抢单，压一块交一块（压缩失败也交回——写入端等到的是明确的失败，
/// 不是永远等不来的那一片）。线程里常驻一个压缩器，逐块复位复用
fn gzip_worker(
    jobs: WorkerQueue<ChunkJob>,
    results: mpsc::Sender<DeliveredChunk>,
    level: DeflateLevel,
) {
    let deflater = ChunkDeflater::new(level);
    while let Some(job) = jobs.pop() {
        let chunk_idx = job.chunk_idx;
        // 工作线程 panic 不能让写入端干等（别的线程还活着，通道不会关）：接住，按这一块失败交回
        let delivered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let compressed = deflater.compress(&job.data, job.is_last, &[])?;
            Ok(ChunkOutput {
                compressed,
                crc: chunk_crc(&job.data),
                raw_len: job.data.len(),
            })
        }))
        .unwrap_or_else(|_| Err(io::Error::other(WORKER_LOST_TEXT)));
        if results
            .send((chunk_idx, delivered.map_err(Arc::new)))
            .is_err()
        {
            return;
        }
    }
}

impl<W: Write> Write for ParallelGzip<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(failed_err) = &self.failed {
            return Err(shared_error(failed_err));
        }
        let total = buf.len();
        let mut rest = buf;
        let mut outcome = Ok(());
        while !rest.is_empty() {
            let space = DEFLATE_CHUNK_BYTES - self.buffer.len();
            let take = space.min(rest.len());
            self.buffer.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.buffer.len() == DEFLATE_CHUNK_BYTES {
                let full_chunk = std::mem::take(&mut self.buffer);
                self.buffer = Vec::with_capacity(DEFLATE_CHUNK_BYTES);
                outcome = self.dispatch(full_chunk, false);
                if outcome.is_err() {
                    break;
                }
            }
        }
        if outcome.is_ok() {
            outcome = self.write_ready(false);
        }
        match outcome {
            Ok(()) => Ok(total),
            Err(write_err) => {
                self.failed = Some(Arc::new(write_err));
                Err(shared_error(self.failed.as_ref().expect("刚留底")))
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.write_ready(false)
    }
}

/// 单流 gzip 写入器（`io::Write`）：连续 deflate 流，滑窗满额利用（比值比并行版好一点点，
/// 只用一个核）。
///
/// 压缩档 2-9 是一条不间断的连续流。压缩档 1（zlib-rs 的快速档）按 128KB 的块逐块压缩、
/// 块间以 sync 缝合点相接，好逐块判断压没压胀并回退 stored 块——否则 128KB 的高熵数据
/// 会压出约 5.5% 的膨胀（快速档用定长 Huffman 码，不像其余档位在块级自选 stored 块）
pub struct GzipStream<W: Write> {
    output: W,
    level: DeflateLevel,
    compressor: Compress,
    /// 按块逐块压缩时攒数据的缓冲（仅压缩档 1）：满一块压一块
    buffer: Vec<u8>,
    /// 最近写过的原始数据尾部（至多 [`CHUNK_DICT_BYTES`]）：回退 stored 块之后重建压缩器的
    /// 预置字典
    tail: Vec<u8>,
    /// stored 回退用的 level 0 压缩器（仅压缩档 1；遇压胀才建）
    stored_compressor: Option<Compress>,
    /// stored 回退的产出缓冲（复用，容量恒定）
    stored_scratch: Vec<u8>,
    scratch: Vec<u8>,
    crc: crc32fast::Hasher,
    total_len: u64,
}

impl<W: Write> GzipStream<W> {
    pub fn new(mut output: W, level: DeflateLevel) -> io::Result<Self> {
        output.write_all(&GZIP_HEADER)?;
        let chunked = level == QUICK_LEVEL;
        Ok(GzipStream {
            output,
            level,
            compressor: Compress::new(Compression::new(level), false),
            buffer: Vec::with_capacity(if chunked { DEFLATE_CHUNK_BYTES } else { 0 }),
            tail: Vec::new(),
            stored_compressor: None,
            stored_scratch: Vec::new(),
            scratch: Vec::with_capacity(DEFLATE_CHUNK_BYTES + OUTPUT_HEADROOM_BYTES),
            crc: crc32fast::Hasher::new(),
            total_len: 0,
        })
    }

    /// 收尾：final 块 + gzip 尾
    pub fn finish(&mut self) -> io::Result<()> {
        if self.level == QUICK_LEVEL && !self.buffer.is_empty() {
            // 按块压缩：最后不满一块的数据先以 sync 缝合点收尾
            let piece = std::mem::take(&mut self.buffer);
            self.compress_quick_piece(&piece)?;
        }
        self.scratch.clear();
        run_deflate(
            &mut self.compressor,
            &[],
            FlushCompress::Finish,
            &mut self.scratch,
        )?;
        self.output.write_all(&self.scratch)?;
        let footer = gzip_footer(self.crc.clone().finalize(), self.total_len);
        self.output.write_all(&footer)?;
        self.output.flush()
    }

    /// 收尾后交回底层写入器
    pub fn into_inner(self) -> W {
        self.output
    }

    /// 压缩档 1 的一块：先按快速档压、以 sync 缝合点收尾；压出来的比原数据还长就丢掉，
    /// 改压 stored 块。压缩器已经吃掉这一块，回退时要复位并用原数据尾部重建滑窗——
    /// 与连续解码器解完 stored 块之后的窗口一致
    fn compress_quick_piece(&mut self, piece: &[u8]) -> io::Result<()> {
        self.scratch.clear();
        run_deflate(
            &mut self.compressor,
            piece,
            FlushCompress::Sync,
            &mut self.scratch,
        )?;
        // 尾部要赶在重建滑窗之前记下这一块
        self.tail.extend_from_slice(piece);
        if self.tail.len() > CHUNK_DICT_BYTES {
            let excess = self.tail.len() - CHUNK_DICT_BYTES;
            self.tail.drain(..excess);
        }
        if self.scratch.len() > piece.len() {
            let stored_compressor = self
                .stored_compressor
                .get_or_insert_with(|| Compress::new(Compression::new(STORE_LEVEL), false));
            stored_compressor.reset();
            self.stored_scratch.clear();
            run_deflate(
                stored_compressor,
                piece,
                FlushCompress::Sync,
                &mut self.stored_scratch,
            )?;
            if self.stored_scratch.len() < self.scratch.len() {
                self.compressor.reset();
                self.compressor.set_dictionary(&self.tail)?;
                return self.output.write_all(&self.stored_scratch);
            }
        }
        self.output.write_all(&self.scratch)
    }
}

impl<W: Write> Write for GzipStream<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.crc.update(buf);
        self.total_len += buf.len() as u64;
        // 一次至多喂一个分块、压完就交给底层写入器：输出缓冲恒定有界，不随单次写入的大小涨
        let mut rest = buf;
        if self.level == QUICK_LEVEL {
            // 按块压缩：攒满一块压一块，不满的留给 finish
            while !rest.is_empty() {
                let space = DEFLATE_CHUNK_BYTES - self.buffer.len();
                let take = space.min(rest.len());
                self.buffer.extend_from_slice(&rest[..take]);
                rest = &rest[take..];
                if self.buffer.len() == DEFLATE_CHUNK_BYTES {
                    let piece = std::mem::take(&mut self.buffer);
                    self.compress_quick_piece(&piece)?;
                    self.buffer = Vec::with_capacity(DEFLATE_CHUNK_BYTES);
                }
            }
            return Ok(buf.len());
        }
        while !rest.is_empty() {
            let take = rest.len().min(DEFLATE_CHUNK_BYTES);
            self.scratch.clear();
            run_deflate(
                &mut self.compressor,
                &rest[..take],
                FlushCompress::None,
                &mut self.scratch,
            )?;
            self.output.write_all(&self.scratch)?;
            rest = &rest[take..];
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use super::*;

    /// 低位随机、高位缓慢变化的可压语料（确定性）
    fn sample(len: usize, seed: u32) -> Vec<u8> {
        let mut state = seed | 1;
        (0..len)
            .map(|position| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if position % 7 == 0 {
                    (state >> 24) as u8
                } else {
                    b'a'.wrapping_add((position % 3) as u8)
                }
            })
            .collect()
    }

    /// 确定的伪随机字节（xorshift64 的低字节：不可压）
    fn random_bytes(len: usize, seed: u64) -> Vec<u8> {
        let mut state = seed | 1;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect()
    }

    fn inflate_raw(raw: &[u8]) -> Vec<u8> {
        let mut decoded = Vec::new();
        flate2::read::DeflateDecoder::new(raw)
            .read_to_end(&mut decoded)
            .unwrap();
        decoded
    }

    fn inflate_gzip(raw: &[u8]) -> Vec<u8> {
        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(raw)
            .read_to_end(&mut decoded)
            .unwrap();
        decoded
    }

    /// 分块 + 字典衔接 + sync flush 缝合点：拼接后是一条完整的 deflate 流
    #[test]
    fn chunked_deflate_with_dictionary_round_trips() {
        let data = sample(300_000, 7);
        let chunk_len = 100_000;
        let mut stream = Vec::new();
        let mut offset = 0;
        while offset < data.len() {
            let end = (offset + chunk_len).min(data.len());
            let is_last = end == data.len();
            let dict_start = offset.saturating_sub(CHUNK_DICT_BYTES);
            let chunk =
                deflate_chunk(&data[offset..end], 6, is_last, &data[dict_start..offset]).unwrap();
            if !is_last {
                // 缝合点：空 stored 块的 LEN / NLEN
                assert!(
                    chunk.ends_with(&[0x00, 0x00, 0xff, 0xff]),
                    "末尾 {:?}",
                    &chunk[chunk.len() - 8..]
                );
            }
            stream.extend_from_slice(&chunk);
            offset = end;
        }
        assert_eq!(inflate_raw(&stream), data);

        // 无字典、level 0、空输入都成立
        let no_dict = [
            deflate_chunk(&data[..50_000], 6, false, &[]).unwrap(),
            deflate_chunk(&data[50_000..], 6, true, &[]).unwrap(),
        ]
        .concat();
        assert_eq!(inflate_raw(&no_dict), data);
        let stored = deflate_all(&data, 0).unwrap();
        assert_eq!(inflate_raw(&stored), data);
        assert!(stored.len() > data.len() && stored.len() < data.len() + 1_000);
        assert_eq!(inflate_raw(&deflate_all(&[], 6).unwrap()), Vec::<u8>::new());
        // 字典衔接确有收益：第二块整块是前一块尾部的重复（在 32KB 滑窗内），带字典时几百字节就压完
        let mut random_state: u64 = 0x9e37_79b9_7f4a_7c15;
        let random: Vec<u8> = (0..60_000)
            .map(|_| {
                random_state ^= random_state << 13;
                random_state ^= random_state >> 7;
                random_state ^= random_state << 17;
                (random_state >> 33) as u8
            })
            .collect();
        let second = deflate_chunk(&random[30_000..], 6, true, &random[28_000..]).unwrap();
        let second_alone = deflate_chunk(&random[30_000..], 6, true, &[]).unwrap();
        // 每个匹配最长 258 字节：3 万字节约 120 个匹配
        assert!(second.len() < 1_000, "{}", second.len());
        assert!(second_alone.len() > 29_000, "{}", second_alone.len());
    }

    /// P0 回归（流损坏）：全档位压高熵数据，128KB 分块 + 32KB 字典 + sync 缝合——非末块必须以
    /// 同步刷新标记收尾，拼接后解回逐字节一致。曾经 `level=1` 下输出缓冲写满时同步块
    /// 没刷完就被当成刷完了，缝合点丢失、整条流损坏
    #[test]
    fn chunk_seams_survive_every_level_on_incompressible_data() {
        let data = random_bytes(5 * DEFLATE_CHUNK_BYTES + 3_001, 0x51ed_270b);
        for level in 0..=9 {
            let mut stream = Vec::new();
            let mut offset = 0;
            let mut chunk_idx = 0;
            while offset < data.len() {
                let end = (offset + DEFLATE_CHUNK_BYTES).min(data.len());
                let is_last = end == data.len();
                let dict_start = offset.saturating_sub(CHUNK_DICT_BYTES);
                let chunk = deflate_chunk(
                    &data[offset..end],
                    level,
                    is_last,
                    &data[dict_start..offset],
                )
                .unwrap();
                if !is_last {
                    assert!(
                        chunk.ends_with(&[0x00, 0x00, 0xff, 0xff]),
                        "level {level} 第 {chunk_idx} 块的缝合点丢了: 末尾 {:02x?}",
                        &chunk[chunk.len() - 8..]
                    );
                }
                stream.extend_from_slice(&chunk);
                offset = end;
                chunk_idx += 1;
            }
            assert_eq!(inflate_raw(&stream), data, "level {level}");
        }
    }

    /// 输出缓冲从一开始就满（容量 0）也得把活干完：输入吃完、收尾块齐全
    #[test]
    fn run_deflate_grows_from_an_empty_buffer() {
        for final_flush in [FlushCompress::Sync, FlushCompress::Finish] {
            let mut compressor = Compress::new(Compression::new(1), false);
            let mut output = Vec::new();
            run_deflate(
                &mut compressor,
                &random_bytes(200_000, 77),
                final_flush,
                &mut output,
            )
            .unwrap();
            // 扩容是固定增量，不是翻倍
            assert!(output.capacity() <= output.len() + OUTPUT_GROW_BYTES);
            let mut stream = output;
            if final_flush == FlushCompress::Sync {
                // 流还没收尾：补一个 final 块
                let mut tail = Vec::with_capacity(OUTPUT_GROW_BYTES);
                while compressor
                    .compress_vec(&[], &mut tail, FlushCompress::Finish)
                    .unwrap()
                    != Status::StreamEnd
                {
                    tail.reserve(OUTPUT_GROW_BYTES);
                }
                stream.extend_from_slice(&tail);
            }
            assert_eq!(
                inflate_raw(&stream),
                random_bytes(200_000, 77),
                "{final_flush:?}"
            );
        }
    }

    /// P0 回归（64GiB OOM）：单流 gzip 一次至多喂一个分块，输出缓冲恒定有界——连续写
    /// ≥6MB 随机 + 文本（≥48 次写入）、或一口喂一大块，`scratch` 容量都不随写入涨
    #[test]
    fn stream_gzip_scratch_stays_bounded() {
        let bound = DEFLATE_CHUNK_BYTES + 2 * OUTPUT_GROW_BYTES;
        let mut writer = GzipStream::new(Vec::new(), 6).unwrap();
        let initial_capacity = writer.scratch.capacity();
        assert!(initial_capacity <= bound);
        let mut data = Vec::new();
        for piece_idx in 0..96 {
            let piece = if piece_idx % 2 == 0 {
                random_bytes(DEFLATE_CHUNK_BYTES, piece_idx as u64 + 1)
            } else {
                sample(DEFLATE_CHUNK_BYTES, piece_idx as u32 + 1)
            };
            writer.write_all(&piece).unwrap();
            data.extend_from_slice(&piece);
        }
        let settled_capacity = writer.scratch.capacity();
        assert_eq!(data.len(), 96 * DEFLATE_CHUNK_BYTES);
        writer.finish().unwrap();
        assert_eq!(inflate_gzip(&writer.into_inner()), data);
        assert!(
            settled_capacity <= bound,
            "写 96 次之后 scratch 容量 {settled_capacity}，起步 {initial_capacity}"
        );
        assert!(
            settled_capacity <= initial_capacity + OUTPUT_GROW_BYTES,
            "常驻缓冲不该涨: {initial_capacity} → {settled_capacity}"
        );

        // 一口喂一大块：同样不把缓冲撑大
        let big = random_bytes(6 * 1024 * 1024 + 7, 99);
        let mut writer = GzipStream::new(Vec::new(), 9).unwrap();
        writer.write_all(&big).unwrap();
        assert!(writer.scratch.capacity() <= bound);
        writer.finish().unwrap();
        assert_eq!(inflate_gzip(&writer.into_inner()), big);
    }

    /// 同一个分块压缩器连着压不同的块（档位、字典、末块标记都换着来）：产出与逐块新建实例
    /// 逐字节相同
    #[test]
    fn reused_deflater_matches_fresh_instances() {
        let data = random_bytes(3 * DEFLATE_CHUNK_BYTES, 0x1234_5678);
        let text = sample(DEFLATE_CHUNK_BYTES / 2, 42);
        let chunks: Vec<(&[u8], bool, &[u8])> = vec![
            (&data[..DEFLATE_CHUNK_BYTES], false, &[]),
            (
                &data[DEFLATE_CHUNK_BYTES..2 * DEFLATE_CHUNK_BYTES],
                false,
                &data[64..64 + CHUNK_DICT_BYTES],
            ),
            (&text, true, &[]),
            (&[], true, &[]),
            (&data[..70_000], false, &text[..1_000]),
            (&data[70_000..], true, &data[..CHUNK_DICT_BYTES]),
        ];
        for level in 0..=9 {
            let deflater = ChunkDeflater::new(level);
            assert_eq!(deflater.level(), level);
            for (chunk_data, is_last, dictionary) in &chunks {
                assert_eq!(
                    deflater.compress(chunk_data, *is_last, dictionary).unwrap(),
                    deflate_chunk(chunk_data, level, *is_last, dictionary).unwrap(),
                    "level {level}: 同一个压缩器的产出变了"
                );
            }
        }
    }

    /// CRC 拼合与整条一次算的结果一致
    #[test]
    fn crc_combine_matches_one_shot() {
        let data = sample(70_000, 3);
        let mut combined = CombinedCrc::new();
        for piece in data.chunks(9_999) {
            combined.push(chunk_crc(piece), piece.len());
        }
        assert_eq!(combined.finish(), (chunk_crc(&data), data.len() as u64));
        let mut empty = CombinedCrc::new();
        empty.push(0, 0);
        assert_eq!(empty.finish(), (0, 0));
    }

    /// 收尾并取出压缩结果
    fn gzip_bytes<W: Write>(mut writer: ParallelGzip<W>) -> W {
        writer.finish().unwrap();
        writer.into_inner()
    }

    /// 并行 gzip：乱七八糟的写入尺寸 → 单个合法 gzip 成员；空输入也成立
    #[test]
    fn parallel_gzip_round_trips() {
        let data = sample(1_000_003, 11);
        for worker_count in [1, 3, 8] {
            let mut writer = ParallelGzip::new(Vec::new(), worker_count, 6).unwrap();
            for piece in data.chunks(97_531) {
                writer.write_all(piece).unwrap();
            }
            let compressed = gzip_bytes(writer);
            assert_eq!(&compressed[..10], &GZIP_HEADER);
            assert_eq!(inflate_gzip(&compressed), data);
            // 同输入产出确定
            let mut again = ParallelGzip::new(Vec::new(), worker_count, 6).unwrap();
            again.write_all(&data).unwrap();
            assert_eq!(gzip_bytes(again), compressed);
        }
        let compressed = gzip_bytes(ParallelGzip::new(Vec::new(), 2, 9).unwrap());
        assert_eq!(compressed.len(), 10 + 8 + 2);
        assert_eq!(inflate_gzip(&compressed), Vec::<u8>::new());
        // 只写一次小块（未满块缓冲）也要以 final 块收尾
        let mut writer = ParallelGzip::new(Vec::new(), 2, 6).unwrap();
        writer.write_all(b"tiny").unwrap();
        assert_eq!(inflate_gzip(&gzip_bytes(writer)), b"tiny");
    }

    /// 并行 gzip 抢单：块数远多于线程数、线程数多过块数、一口喂完一整块，都解得回去，
    /// 且与线程数无关产出逐字节一致（块边界与各块内容不随谁压而变）
    #[test]
    fn parallel_gzip_output_is_independent_of_worker_count() {
        let mut data = random_bytes(5 * DEFLATE_CHUNK_BYTES + 999, 0x0bad_f00d);
        data.extend(sample(2 * DEFLATE_CHUNK_BYTES, 5));
        let mut reference: Option<Vec<u8>> = None;
        for worker_count in [1, 2, 7, 33] {
            let mut writer = ParallelGzip::new(Vec::new(), worker_count, 4).unwrap();
            for piece in data.chunks(30_003) {
                writer.write_all(piece).unwrap();
            }
            let compressed = gzip_bytes(writer);
            assert_eq!(inflate_gzip(&compressed), data);
            match &reference {
                None => reference = Some(compressed),
                Some(expected) => assert_eq!(&compressed, expected, "{worker_count} 个线程"),
            }
        }
        // 不可压的大块也一样（每块膨胀、产物比输入长）
        let random = random_bytes(4 * DEFLATE_CHUNK_BYTES, 60_551);
        let mut one_writer = ParallelGzip::new(Vec::new(), 1, 6).unwrap();
        one_writer.write_all(&random).unwrap();
        let one = gzip_bytes(one_writer);
        let mut many_writer = ParallelGzip::new(Vec::new(), 16, 6).unwrap();
        many_writer.write_all(&random).unwrap();
        let many = gzip_bytes(many_writer);
        assert_eq!(one, many);
        assert_eq!(inflate_gzip(&many), random);
    }

    /// 底层写入器中途失败：错误留底，之后的写入与收尾都报同一个错（不 panic、不挂死）
    #[test]
    fn parallel_gzip_remembers_write_failure() {
        struct FailingWriter {
            write_calls: usize,
        }
        impl Write for FailingWriter {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.write_calls += 1;
                // gzip 头（第一次写）写得进去，之后写数据就失败
                if self.write_calls == 1 {
                    Ok(buf.len())
                } else {
                    Err(io::Error::other("磁盘满了"))
                }
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut writer = ParallelGzip::new(FailingWriter { write_calls: 0 }, 2, 6).unwrap();
        let chunk = random_bytes(DEFLATE_CHUNK_BYTES, 8);
        // 结果哪一次写出到是不定的：写到它浮出来为止
        let mut failure = None;
        for _ in 0..64 {
            if let Err(write_err) = writer.write_all(&chunk) {
                failure = Some(write_err);
                break;
            }
        }
        assert_eq!(
            failure.expect("底层写入失败必须浮出来").to_string(),
            "磁盘满了"
        );
        assert_eq!(
            writer.write_all(b"more").unwrap_err().to_string(),
            "磁盘满了"
        );
        assert_eq!(writer.finish().unwrap_err().to_string(), "磁盘满了");
    }

    /// 单流 gzip：连续流同样成合法成员，带 flush
    #[test]
    fn stream_gzip_round_trips() {
        let data = sample(500_000, 5);
        let mut writer = GzipStream::new(Vec::new(), 9).unwrap();
        for piece in data.chunks(131_071) {
            writer.write_all(piece).unwrap();
            writer.flush().unwrap();
        }
        writer.finish().unwrap();
        assert_eq!(inflate_gzip(&writer.into_inner()), data);
        let mut single = GzipStream::new(Vec::new(), 0).unwrap();
        single.write_all(&data).unwrap();
        single.finish().unwrap();
        assert_eq!(inflate_gzip(&single.into_inner()), data);
    }

    /// stored 形态的块头（每 65535 字节 5 字节）+ 缝合点，留足余量：一个 128KB 的块压完最多比原数据多这么多
    const STORED_OVERHEAD_BYTES: usize = 64;

    /// 块级 stored 回退：快速档（level 1）压高熵分块不再膨胀——非末块照样以缝合点收尾，
    /// 拼起来解回原数据；回退成 stored 块之后，解码器的滑窗还是原数据，下一块的 32KB
    /// 预置字典照样可用
    #[test]
    fn stored_fallback_removes_quick_level_expansion() {
        let random = random_bytes(3 * DEFLATE_CHUNK_BYTES + 5_001, 0x1a2b_3c4d);
        let deflater = ChunkDeflater::new(QUICK_LEVEL);
        let mut stream = Vec::new();
        let mut first_chunk = Vec::new();
        let mut offset = 0;
        while offset < random.len() {
            let end = (offset + DEFLATE_CHUNK_BYTES).min(random.len());
            let is_last = end == random.len();
            let dict_start = offset.saturating_sub(CHUNK_DICT_BYTES);
            let chunk = deflater
                .compress(&random[offset..end], is_last, &random[dict_start..offset])
                .unwrap();
            if !is_last {
                assert!(
                    chunk.ends_with(&[0x00, 0x00, 0xff, 0xff]),
                    "偏移 {offset} 的块缝合点丢了: 末尾 {:02x?}",
                    &chunk[chunk.len() - 8..]
                );
            }
            assert!(
                chunk.len() <= end - offset + STORED_OVERHEAD_BYTES,
                "偏移 {offset} 的高熵块还在膨胀: {}",
                chunk.len()
            );
            if offset == 0 {
                first_chunk = chunk.clone();
            }
            stream.extend_from_slice(&chunk);
            offset = end;
        }
        assert_eq!(inflate_raw(&stream), random);

        // 回退确实发生了：快速档自己压首块会膨胀（钉住回退的必要性），分块压缩器给出的是更短的 stored 形态
        let head = &random[..DEFLATE_CHUNK_BYTES];
        let mut bare = Compress::new(Compression::new(QUICK_LEVEL), false);
        let mut expanded = Vec::new();
        compress_chunk(&mut bare, head, false, &[], &mut expanded).unwrap();
        assert!(
            expanded.len() > head.len() + head.len() / 32,
            "快速档的膨胀: {} 字节",
            expanded.len()
        );
        assert_ne!(first_chunk, expanded);
        assert!(first_chunk.len() < expanded.len());

        // 回退之后的字典衔接：首块高熵（落 stored），次块是首块尾部 16000 字节的循环——
        // 只有字典在才压得动（次块比一个周期长一点，自己内部没什么可回引的），而它引用的
        // 字典正是 stored 块搬进滑窗的原数据。周期要明显小于 32KB：deflate 的匹配距离上限是
        // 32768 - 262，恰为 32768 的周期够不着
        let repeat_period = CHUNK_DICT_BYTES / 2;
        let repeated: Vec<u8> = head[DEFLATE_CHUNK_BYTES - repeat_period..]
            .iter()
            .copied()
            .cycle()
            .take(repeat_period + 4_000)
            .collect();
        let mut stream = deflate_chunk(head, QUICK_LEVEL, false, &[]).unwrap();
        assert!(stream.len() <= head.len() + STORED_OVERHEAD_BYTES);
        let dictionary = &head[DEFLATE_CHUNK_BYTES - CHUNK_DICT_BYTES..];
        let second = deflate_chunk(&repeated, 6, true, dictionary).unwrap();
        assert!(second.len() < 1_000, "第二块压出 {} 字节", second.len());
        stream.extend_from_slice(&second);
        let mut expected = head.to_vec();
        expected.extend_from_slice(&repeated);
        assert_eq!(inflate_raw(&stream), expected);
        // 没有字典时这一块基本压不动（上面的收益确实来自字典）
        let second_alone = deflate_chunk(&repeated, 6, true, &[]).unwrap();
        assert!(
            second_alone.len() > repeated.len() * 3 / 4,
            "{}",
            second_alone.len()
        );

        // 可压数据不走回退：产出就是快速档自己的（不白压第二遍）
        let text = sample(200_000, 9);
        let mut bare = Compress::new(Compression::new(QUICK_LEVEL), false);
        let mut text_direct = Vec::new();
        compress_chunk(&mut bare, &text, false, &[], &mut text_direct).unwrap();
        assert_eq!(
            ChunkDeflater::new(QUICK_LEVEL)
                .compress(&text, false, &[])
                .unwrap(),
            text_direct
        );
    }

    /// 带行号的重复文本（每行略有不同，逐块稳定可压）
    fn numbered_text(len: usize) -> Vec<u8> {
        let mut text = Vec::with_capacity(len + 64);
        let mut line_idx = 0usize;
        while text.len() < len {
            text.extend_from_slice(
                format!("第 {line_idx} 行 the quick brown fox jumps over the lazy dog 中文内容\n")
                    .as_bytes(),
            );
            line_idx += 1;
        }
        text.truncate(len);
        text
    }

    /// 回归：分块的产出与「这个压缩器之前压过什么」无关。zlib-rs 的 `reset()` 不清滑窗——
    /// 复用实例时，带预置字典的文本块会随上一条流留在窗口里的字节变出另一种等长编码
    /// （长度相同、都解得回，字节不同），跨 `--jobs` 逐字节一致就守不住；所以每块新建压缩器。
    /// 这个用例在「工作线程复用实例」的写法下于 level 6 / 7 / 8 必现失败
    #[test]
    fn chunk_output_is_independent_of_prior_work() {
        let data = numbered_text(3 * DEFLATE_CHUNK_BYTES + 7);
        let random = random_bytes(DEFLATE_CHUNK_BYTES, 77);
        let chunk = |chunk_idx: usize| {
            &data[chunk_idx * DEFLATE_CHUNK_BYTES..(chunk_idx + 1) * DEFLATE_CHUNK_BYTES]
        };
        let dictionary = |chunk_idx: usize| {
            &data[chunk_idx * DEFLATE_CHUNK_BYTES - CHUNK_DICT_BYTES
                ..chunk_idx * DEFLATE_CHUNK_BYTES]
        };
        for level in [6, 7, 8] {
            let deflater = ChunkDeflater::new(level);
            for chunk_idx in 1..3 {
                let fresh =
                    deflate_chunk(chunk(chunk_idx), level, false, dictionary(chunk_idx)).unwrap();
                // 每块之前先在同一个压缩器上压一块高熵数据、再压一块别的文本
                deflater.compress(&random, false, &[]).unwrap();
                deflater.compress(chunk(chunk_idx - 1), false, &[]).unwrap();
                assert_eq!(
                    deflater
                        .compress(chunk(chunk_idx), false, dictionary(chunk_idx))
                        .unwrap(),
                    fresh,
                    "level {level} 第 {chunk_idx} 块"
                );
            }
        }
    }

    /// 档位 2-9 对高熵分块自己会选 stored 块，不膨胀——所以只有快速档需要回退
    #[test]
    fn higher_levels_do_not_expand_on_incompressible_chunks() {
        let random = random_bytes(DEFLATE_CHUNK_BYTES + 7, 0xfeed_beef);
        for level in 2..=9 {
            for (piece, is_last) in [
                (&random[..DEFLATE_CHUNK_BYTES], false),
                (&random[DEFLATE_CHUNK_BYTES..], true),
            ] {
                let mut bare = Compress::new(Compression::new(level), false);
                let mut output = Vec::new();
                compress_chunk(&mut bare, piece, is_last, &[], &mut output).unwrap();
                assert!(
                    output.len() <= piece.len() + STORED_OVERHEAD_BYTES,
                    "level {level}: {} 字节压出 {}",
                    piece.len(),
                    output.len()
                );
            }
        }
    }

    /// 单流 gzip 的快速档：按块回退 stored 块之后不再膨胀。块在内部攒满 128KB 才压，
    /// 与调用方一次写多少无关——写入尺寸换来换去，产出逐字节相同
    #[test]
    fn stream_gzip_quick_level_does_not_expand() {
        let random_len = 6 * DEFLATE_CHUNK_BYTES + 3_333;
        let mut data = random_bytes(random_len, 0x7ead_1e55);
        data.extend(sample(DEFLATE_CHUNK_BYTES, 13));
        let mut reference: Option<Vec<u8>> = None;
        for piece_len in [7usize, 1_000, DEFLATE_CHUNK_BYTES, 5, 30_003] {
            let mut writer = GzipStream::new(Vec::new(), QUICK_LEVEL).unwrap();
            for piece in data.chunks(piece_len) {
                writer.write_all(piece).unwrap();
            }
            writer.finish().unwrap();
            let compressed = writer.into_inner();
            assert_eq!(inflate_gzip(&compressed), data, "每次写 {piece_len}");
            match &reference {
                None => reference = Some(compressed),
                Some(expected) => assert_eq!(&compressed, expected, "每次写 {piece_len}"),
            }
        }
        // 高熵部分只多出块头与缝合点；可压部分自己单独压一遍，压出多少这里至多还是多少
        let text = sample(DEFLATE_CHUNK_BYTES, 13);
        let mut text_writer = GzipStream::new(Vec::new(), QUICK_LEVEL).unwrap();
        text_writer.write_all(&text).unwrap();
        text_writer.finish().unwrap();
        let text_alone_len = text_writer.into_inner().len();
        let compressible_bound = random_len + text_alone_len + 9 * STORED_OVERHEAD_BYTES;
        let compressed = reference.expect("至少跑了一轮");
        assert!(
            compressed.len() < compressible_bound,
            "高熵部分还在膨胀: {}（上限 {compressible_bound}）",
            compressed.len()
        );
        // 可压数据不动用 stored 压缩器，也压得下去
        let text = sample(1_000_000, 3);
        let mut writer = GzipStream::new(Vec::new(), QUICK_LEVEL).unwrap();
        writer.write_all(&text).unwrap();
        writer.finish().unwrap();
        assert!(writer.stored_compressor.is_none());
        let compressed = writer.into_inner();
        assert_eq!(inflate_gzip(&compressed), text);
        assert!(
            compressed.len() < text.len() / 2,
            "可压数据 {} 压出 {}",
            text.len(),
            compressed.len()
        );

        // 档位 0、2-9 的单流还是那条不间断的连续流：高熵数据同样不膨胀
        for level in (2..=9).chain([0]) {
            let mut writer = GzipStream::new(Vec::new(), level).unwrap();
            writer.write_all(&data).unwrap();
            writer.finish().unwrap();
            let compressed = writer.into_inner();
            assert_eq!(inflate_gzip(&compressed), data, "level {level}");
            // 全 Store 的档位连可压部分也是原样存
            let bound = if level == STORE_LEVEL {
                data.len() + 9 * STORED_OVERHEAD_BYTES
            } else {
                compressible_bound
            };
            assert!(
                compressed.len() < bound,
                "level {level}: {}（上限 {bound}）",
                compressed.len()
            );
        }
    }

    /// 回归：并行 gzip 在飞块数（含乱序 ready 缓存）严格受 `max_in_flight` 有界约束，
    /// 防止慢块后的已完成块在无界通道里堆积 OOM；分块缓冲派完后保持预分配容量
    #[test]
    fn parallel_gzip_bounds_in_flight_chunks() {
        let mut writer = ParallelGzip::new(Vec::new(), 2, 6).unwrap();
        let chunk_count = 48usize;
        let mut expected = Vec::with_capacity(chunk_count * DEFLATE_CHUNK_BYTES);
        for chunk_idx in 0..chunk_count {
            let block = if chunk_idx % 3 == 0 {
                sample(DEFLATE_CHUNK_BYTES, chunk_idx as u32 + 1)
            } else {
                random_bytes(DEFLATE_CHUNK_BYTES, chunk_idx as u64 + 10)
            };
            writer.write_all(&block).unwrap();
            expected.extend_from_slice(&block);
            assert!(
                writer.dispatched_count - writer.next_write_idx <= writer.max_in_flight,
                "在飞块数超限: {} > {}",
                writer.dispatched_count - writer.next_write_idx,
                writer.max_in_flight
            );
            assert!(writer.ready.len() <= writer.max_in_flight);
            assert!(writer.buffer.capacity() >= DEFLATE_CHUNK_BYTES);
        }
        writer.finish().unwrap();
        assert_eq!(inflate_gzip(&writer.into_inner()), expected);
    }

    /// 纯 Rust RFC 1951 stored 块编码：空块 / 精确 65535B / 跨多段 128KiB+ 均无损往返，
    /// 非末块尾随 `00 00 ff ff` 字节对齐缝合点，末块以 `BFINAL=1` 收尾
    #[test]
    fn encode_stored_deflate_chunk_round_trips_and_ends_with_sync_seam() {
        for length in [0usize, 1, 65_535, 65_536, DEFLATE_CHUNK_BYTES, 150_000] {
            let input = random_bytes(length, length as u64 + 7);
            let final_only = encode_stored_deflate_chunk(&input, true);
            assert_eq!(inflate_raw(&final_only), input, "single len={length}");

            let non_last = encode_stored_deflate_chunk(&input, false);
            assert!(
                non_last.ends_with(&[0x00, 0x00, 0xff, 0xff]),
                "non_last len={length} 应以 sync 缝合点结尾"
            );
            let tail = b"trailing payload after stored chunk";
            let mut stitched = non_last;
            stitched.extend_from_slice(&encode_stored_deflate_chunk(tail, true));
            let mut expected = input.clone();
            expected.extend_from_slice(tail);
            assert_eq!(inflate_raw(&stitched), expected, "stitched len={length}");
        }
    }
}
