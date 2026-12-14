//! deflate 分块压缩与 gzip 壳：zip 的大单文件分块并行与 tar.gz 的并行 gzip 共用一套架构
//! （128KB 分块 + 跨块字典衔接 + sync-flush 缝合点 + CRC 拼合）。算法由 flate2（zlib-rs）接管，
//! 这里只写编排——Go 侧对应 `core/zip.go` 的分块函数与 `core/gzip_parallel.go`。

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::{Arc, mpsc};

use flate2::{Compress, Compression, FlushCompress, Status};

/// 大单文件分块并行压缩的分块粒度（128KB，缝合点严格等距；pigz 同款架构）
pub const DEFLATE_CHUNK_BYTES: usize = 128 << 10;

/// 分块字典衔接长度：每块 deflate 预置前块尾部 32KB——跨块回引的依据是连续解码器的
/// 滑窗（32KB）里还留着同源字节
pub const CHUNK_DICT_BYTES: usize = 32 << 10;

/// gzip 头（RFC 1952）：magic 1F 8B + method 08 + flags 00 + mtime 00000000 + XFL 00 + OS FF
pub const GZIP_HEADER: [u8; 10] = [0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff];

/// 驱动 deflate 时输出缓冲不够就扩到这个量（字节）
const OUTPUT_GROW_BYTES: usize = 4096;

/// 工作线程异常退出的错误文案
const WORKER_LOST_TEXT: &str = "gzip 压缩线程异常退出";

/// 首个错误的留底：`io::Error` 不能克隆，包成共享指针，之后每次写入都报它
type SharedError = Arc<io::Error>;

/// 压缩档（0-9）：0 = 全 Store（stored 块）
pub type DeflateLevel = u32;

/// 压缩一个分块：`dictionary` 非空时预置（raw deflate 模式字典不入流，连续解码器滑窗含
/// 同源字节故距离引用合法）；非末块以 sync flush 收尾（空 stored 块，字节对齐的缝合点
/// `00 00 ff ff`），末块以 final 块收尾。各块的输出按序拼接即一条完整的 deflate 流
pub fn deflate_chunk(
    chunk_data: &[u8],
    level: DeflateLevel,
    is_last_chunk: bool,
    dictionary: &[u8],
) -> io::Result<Vec<u8>> {
    let mut compressor = Compress::new(Compression::new(level), false);
    if !dictionary.is_empty() {
        compressor.set_dictionary(dictionary)?;
    }
    let mut output = Vec::with_capacity(chunk_data.len() + 1024);
    run_deflate(
        &mut compressor,
        chunk_data,
        if is_last_chunk {
            FlushCompress::Finish
        } else {
            FlushCompress::Sync
        },
        &mut output,
    )?;
    Ok(output)
}

/// 压缩整段数据成一条 raw deflate 流（小条目整条目压缩用）
pub fn deflate_all(data: &[u8], level: DeflateLevel) -> io::Result<Vec<u8>> {
    deflate_chunk(data, level, true, &[])
}

/// 把 `input` 全部喂给压缩器，再施加 `final_flush`（Finish 到流结束为止；Sync / None 只施加一次）
pub fn run_deflate(
    compressor: &mut Compress,
    input: &[u8],
    final_flush: FlushCompress,
    output: &mut Vec<u8>,
) -> io::Result<()> {
    let mut consumed = 0usize;
    let mut flush_applied = false;
    loop {
        let flush = if consumed < input.len() {
            FlushCompress::None
        } else if final_flush == FlushCompress::Finish {
            FlushCompress::Finish
        } else if flush_applied {
            return Ok(());
        } else {
            flush_applied = true;
            final_flush
        };
        let before_in = compressor.total_in();
        let before_out = compressor.total_out();
        let status = compressor.compress_vec(&input[consumed..], output, flush)?;
        consumed += (compressor.total_in() - before_in) as usize;
        let produced = compressor.total_out() - before_out;
        match status {
            Status::StreamEnd => return Ok(()),
            // 没进没出 = 输出缓冲满了（压缩器只在 spare capacity 上写）：扩容再来
            Status::Ok | Status::BufError
                if produced == 0 && compressor.total_in() == before_in =>
            {
                output.reserve(output.capacity().max(OUTPUT_GROW_BYTES));
            }
            Status::Ok | Status::BufError => {}
        }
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

/// 并行 gzip 写入器（`io::Write`）：tar 数据 → 128KB 分块并行 deflate → 单个 gzip 成员
/// （头 + 各块 raw deflate 按序拼接 + 尾）。不做字典衔接：gzip 是一个连续流，这里图的是
/// 多核加速，比值损失 <0.1%（pigz -i 独立模式同方案）。`--jobs 1` 用 [`GzipStream`]
pub struct ParallelGzip<W: Write> {
    output: W,
    /// 当前未满块的缓冲
    buffer: Vec<u8>,
    /// 各工作线程的派单通道（轮转派单：第 k 块给第 k % 线程数 个线程）
    worker_senders: Vec<mpsc::SyncSender<ChunkJob>>,
    results: mpsc::Receiver<ChunkOutput>,
    /// 已派出的块数 / 已收回的块数 / 下一个要写出的块序号
    dispatched_count: usize,
    received_count: usize,
    next_write_idx: usize,
    /// 乱序到达的结果（按序号排）
    ready: BTreeMap<usize, ChunkOutput>,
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
    chunk_idx: usize,
    compressed: Vec<u8>,
    crc: u32,
    raw_len: usize,
}

impl<W: Write> ParallelGzip<W> {
    /// 起工作线程并写出 gzip 头。`worker_count` 至少 1（传 0 也按 1 算）
    pub fn new(mut output: W, worker_count: usize, level: DeflateLevel) -> io::Result<Self> {
        output.write_all(&GZIP_HEADER)?;
        let (result_sender, results) = mpsc::channel::<ChunkOutput>();
        let mut worker_senders = Vec::new();
        for _ in 0..worker_count.max(1) {
            // 每个线程至多排一件活：在飞的块数有界（线程数 × 2），内存不随输入涨
            let (job_sender, job_receiver) = mpsc::sync_channel::<ChunkJob>(1);
            let thread_results = result_sender.clone();
            std::thread::spawn(move || gzip_worker(job_receiver, thread_results, level));
            worker_senders.push(job_sender);
        }
        // 工作线程各留一个克隆，原句柄在这里丢掉：全部线程结束时接收端才报 Disconnected
        drop(result_sender);
        Ok(ParallelGzip {
            output,
            buffer: Vec::with_capacity(DEFLATE_CHUNK_BYTES),
            worker_senders,
            results,
            dispatched_count: 0,
            received_count: 0,
            next_write_idx: 0,
            ready: BTreeMap::new(),
            crc: CombinedCrc::new(),
            failed: None,
        })
    }

    /// 派出一个分块（阻塞到对应线程腾出位置）
    fn dispatch(&mut self, data: Vec<u8>, is_last: bool) -> io::Result<()> {
        let chunk_idx = self.dispatched_count;
        self.dispatched_count += 1;
        let job = ChunkJob {
            chunk_idx,
            data,
            is_last,
        };
        let sender = &self.worker_senders[chunk_idx % self.worker_senders.len()];
        sender
            .send(job)
            .map_err(|_| io::Error::other(WORKER_LOST_TEXT))
    }

    /// 按序写出已到达的块。`drain_all` = 等到已派出的块全部到齐（收尾用）
    fn write_ready(&mut self, drain_all: bool) -> io::Result<()> {
        loop {
            // 收尾时已派出的块必须全部到齐；通道先关 = 有线程半路退出了
            let received = if drain_all && self.received_count < self.dispatched_count {
                self.results.recv().ok()
            } else {
                self.results.try_recv().ok()
            };
            match received {
                Some(chunk) => {
                    self.received_count += 1;
                    self.ready.insert(chunk.chunk_idx, chunk);
                }
                None => break,
            }
        }
        while let Some(chunk) = self.ready.remove(&self.next_write_idx) {
            self.output.write_all(&chunk.compressed)?;
            self.crc.push(chunk.crc, chunk.raw_len);
            self.next_write_idx += 1;
        }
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
        } else if self.dispatched_count == 0 {
            // 空输入：写一个空的 final deflate 块
            self.dispatch(Vec::new(), true)?;
        }
        // 关派单通道：线程做完手头的活就退出
        self.worker_senders.clear();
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

/// 工作线程：压一块交一块（压缩失败即退出——线程收发端断开，写入端报异常退出）
fn gzip_worker(
    jobs: mpsc::Receiver<ChunkJob>,
    results: mpsc::Sender<ChunkOutput>,
    level: DeflateLevel,
) {
    for job in jobs {
        // 工作线程 panic 不能让写入端干等（别的线程还活着，通道不会关）：接住，按失败退出
        let compressed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            deflate_chunk(&job.data, level, job.is_last, &[])
        }))
        .unwrap_or(Err(io::Error::other(WORKER_LOST_TEXT)));
        let Ok(compressed) = compressed else {
            return;
        };
        let output = ChunkOutput {
            chunk_idx: job.chunk_idx,
            compressed,
            crc: chunk_crc(&job.data),
            raw_len: job.data.len(),
        };
        if results.send(output).is_err() {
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
/// 只用一个核）
pub struct GzipStream<W: Write> {
    output: W,
    compressor: Compress,
    scratch: Vec<u8>,
    crc: crc32fast::Hasher,
    total_len: u64,
}

impl<W: Write> GzipStream<W> {
    pub fn new(mut output: W, level: DeflateLevel) -> io::Result<Self> {
        output.write_all(&GZIP_HEADER)?;
        Ok(GzipStream {
            output,
            compressor: Compress::new(Compression::new(level), false),
            scratch: Vec::with_capacity(DEFLATE_CHUNK_BYTES),
            crc: crc32fast::Hasher::new(),
            total_len: 0,
        })
    }

    /// 收尾：final 块 + gzip 尾
    pub fn finish(&mut self) -> io::Result<()> {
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
}

impl<W: Write> Write for GzipStream<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.crc.update(buf);
        self.total_len += buf.len() as u64;
        self.scratch.clear();
        run_deflate(
            &mut self.compressor,
            buf,
            FlushCompress::None,
            &mut self.scratch,
        )?;
        self.output.write_all(&self.scratch)?;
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
}
