//! 高压档（level 7-9）小条目的 deflate 编码器：libdeflate（MIT，C，构建期由 cc 静态编入）。
//!
//! 它的近优解析 + 更好的 Huffman 让同一份数据比 zlib-rs 再小几个百分点；但它只接受
//! 「整块输入一次压完」——没有预置字典，也没有流式刷新，所以只用于整条目压缩的小条目
//! （zip 的 `EntryPlan::Buffered`）。大文件分块仍走 zlib-rs（32KB 字典衔接 + 块级 stored 回退）。
//!
//! 产出是 raw deflate 流，zip 的 Deflate 方法直接可用；压完不比原样小的照旧由调用方回退 Store。

use std::io;

use libdeflater::{CompressionLvl, Compressor};

use super::deflate::DeflateLevel;

/// 走高压编码器的最低压缩档
pub const HIGH_RATIO_MIN_LEVEL: DeflateLevel = 7;

/// zpack 压缩档 7 / 8 / 9 对应的 libdeflate 压缩档（它的档位到 12）。实测三档相对 zlib-rs
/// 同档位：源码小 4.2% / 6.9% / 4.9%，文本小 2.9% / 7.2% / 4.3%
const HIGH_RATIO_LEVELS: [i32; 3] = [9, 10, 12];

/// 压缩器报「输出缓冲不够」的文案（压缩上界是它自己给的，正常情况下到不了这里）
const BOUND_FAILURE_TEXT: &str = "deflate 高压编码器无进展";

/// 这个压缩档归不归高压编码器管
pub fn uses_high_ratio(level: DeflateLevel) -> bool {
    level >= HIGH_RATIO_MIN_LEVEL
}

/// zpack 压缩档 → libdeflate 压缩档
fn libdeflate_level(level: DeflateLevel) -> i32 {
    let level_idx = level
        .saturating_sub(HIGH_RATIO_MIN_LEVEL)
        .min(HIGH_RATIO_LEVELS.len() as u32 - 1);
    HIGH_RATIO_LEVELS[level_idx as usize]
}

/// zpack 1-9 档映射到 libdeflate 档位（1-6 原档提速并免每文件重建压缩器；7/8/9 走高压 9/10/12）
fn small_entry_libdeflate_level(level: DeflateLevel) -> i32 {
    if uses_high_ratio(level) {
        libdeflate_level(level)
    } else {
        level.clamp(1, HIGH_RATIO_MIN_LEVEL - 1) as i32
    }
}

/// 可复用的整条目小文件压缩器（全档位 1-9 走 libdeflate + 复用草稿缓冲）：
/// 工作线程各持一个，压海量小文件零压缩器重建、压不动回退 Store 时零输出分配
pub struct SmallEntryDeflater {
    level: DeflateLevel,
    compressor: Compressor,
    scratch: Vec<u8>,
}

impl SmallEntryDeflater {
    pub fn new(level: DeflateLevel) -> Self {
        let lib_level = CompressionLvl::new(small_entry_libdeflate_level(level))
            .unwrap_or_else(|_| CompressionLvl::default());
        SmallEntryDeflater {
            level,
            compressor: Compressor::new(lib_level),
            scratch: Vec::new(),
        }
    }

    /// 本压缩器的 zpack 压缩档
    pub fn level(&self) -> DeflateLevel {
        self.level
    }

    /// 整条目压缩：仅当压完严格小于原文长度时返回 `Some(compressed)`；压不动返回 `None`（零拷贝回退 Store）
    pub fn compress_if_smaller(&mut self, data: &[u8]) -> io::Result<Option<Vec<u8>>> {
        let bound = self.compressor.deflate_compress_bound(data.len());
        if self.scratch.len() < bound {
            self.scratch.resize(bound, 0);
        }
        let written = self
            .compressor
            .deflate_compress(data, &mut self.scratch[..bound])
            .map_err(|_| io::Error::other(BOUND_FAILURE_TEXT))?;
        if written >= data.len() {
            return Ok(None);
        }
        Ok(Some(self.scratch[..written].to_vec()))
    }
}

/// 可复用的高压档压缩器：工作线程各持一个，同档位的条目共用（压缩器状态按档位建，不用复位）
pub struct HighRatioDeflater {
    level: DeflateLevel,
    compressor: Compressor,
}

impl HighRatioDeflater {
    pub fn new(level: DeflateLevel) -> Self {
        let lib_level =
            CompressionLvl::new(libdeflate_level(level)).unwrap_or_else(|_| CompressionLvl::best());
        HighRatioDeflater {
            level,
            compressor: Compressor::new(lib_level),
        }
    }

    /// 本压缩器的 zpack 压缩档
    pub fn level(&self) -> DeflateLevel {
        self.level
    }

    /// 整条目一次压完，产出 raw deflate 流
    pub fn compress(&mut self, data: &[u8]) -> io::Result<Vec<u8>> {
        let bound = self.compressor.deflate_compress_bound(data.len());
        let mut output = vec![0u8; bound];
        let written = self
            .compressor
            .deflate_compress(data, &mut output)
            .map_err(|_| io::Error::other(BOUND_FAILURE_TEXT))?;
        output.truncate(written);
        Ok(output)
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

    /// 源码模样的语料：标识符与关键字反复出现
    fn source_like(len: usize) -> Vec<u8> {
        let mut text = Vec::with_capacity(len + 96);
        let mut line_idx = 0usize;
        while text.len() < len {
            text.extend_from_slice(
                format!(
                    "    let value_{line_idx} = entries[first + {line_idx}].name.as_bytes().len();\n"
                )
                .as_bytes(),
            );
            line_idx += 1;
        }
        text.truncate(len);
        text
    }

    fn inflate_raw(raw: &[u8]) -> Vec<u8> {
        let mut decoded = Vec::new();
        flate2::read::DeflateDecoder::new(raw)
            .read_to_end(&mut decoded)
            .unwrap();
        decoded
    }

    fn entry_sizes(data: &[u8], level: DeflateLevel) -> (usize, usize) {
        let zlib_len = super::super::deflate::deflate_all(data, level)
            .unwrap()
            .len();
        let mut deflater = HighRatioDeflater::new(level);
        (zlib_len, deflater.compress(data).unwrap().len())
    }

    /// 档位映射：只有 7-9 归它管，越界按最高档
    #[test]
    fn level_mapping() {
        assert!(!uses_high_ratio(6));
        assert!(uses_high_ratio(7));
        assert_eq!([7, 8, 9, 12, 99].map(libdeflate_level), [9, 10, 12, 12, 12]);
        for level in [7, 8, 9] {
            assert_eq!(HighRatioDeflater::new(level).level(), level);
        }
    }

    /// 产出是合法的 raw deflate 流：空输入、可压数据、高熵数据都解回原样；同输入产出确定；
    /// 压缩器复用时前后两条互不串味
    #[test]
    fn raw_deflate_round_trips() {
        let mut deflater = HighRatioDeflater::new(9);
        let empty = deflater.compress(&[]).unwrap();
        assert_eq!(inflate_raw(&empty), Vec::<u8>::new());
        assert!(empty.len() <= 8, "{}", empty.len());

        let first = sample(200_003, 17);
        let second = random_bytes(150_000, 5);
        let compressed_first = deflater.compress(&first).unwrap();
        let compressed_second = deflater.compress(&second).unwrap();
        assert_eq!(inflate_raw(&compressed_first), first);
        assert_eq!(inflate_raw(&compressed_second), second);
        // 同输入产出确定
        assert_eq!(deflater.compress(&first).unwrap(), compressed_first);
        assert_eq!(
            HighRatioDeflater::new(9).compress(&first).unwrap(),
            compressed_first
        );
    }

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

    /// 高压档确实比 zlib-rs 同档位压得小（文本与源码模样的语料；极易压的合成语料差距最小，
    /// 也在 0.5% 以上）；高熵数据不比原样大多少
    #[test]
    fn beats_zlib_at_the_same_level() {
        let corpora = [sample(256 * 1024, 3), source_like(256 * 1024)];
        for data in &corpora {
            for level in [7, 8, 9] {
                let (zlib_len, high_ratio_len) = entry_sizes(data, level);
                assert!(
                    high_ratio_len * 1000 < zlib_len * 995,
                    "level {level}: zlib {zlib_len}，libdeflate {high_ratio_len}"
                );
            }
        }
        let random = random_bytes(256 * 1024, 9);
        let (zlib_len, high_ratio_len) = entry_sizes(&random, 9);
        assert!(high_ratio_len <= random.len() + 64, "{high_ratio_len}");
        assert!(high_ratio_len <= zlib_len, "{high_ratio_len} vs {zlib_len}");
    }

    /// 全档位可复用小条目压缩器：1-9 档均可压往返且跨条目复用确定，不可压数据返回 `None` 零拷贝回退 Store
    #[test]
    fn small_entry_deflater_reuses_buffer_and_skips_incompressible() {
        let text = source_like(64 * 1024);
        let random = random_bytes(64 * 1024, 42);
        for level in 1..=9 {
            let mut deflater = SmallEntryDeflater::new(level);
            let first = deflater
                .compress_if_smaller(&text)
                .unwrap()
                .expect("可压源码不应回退 Store");
            assert_eq!(inflate_raw(&first), text, "level {level}");
            assert!(
                deflater.compress_if_smaller(&random).unwrap().is_none(),
                "level {level}: 高熵随机数据应返回 None 直接回退 Store"
            );
            let second = deflater.compress_if_smaller(&text).unwrap().unwrap();
            assert_eq!(second, first, "level {level}: 复用实例必须逐字节确定");
        }
    }
}
