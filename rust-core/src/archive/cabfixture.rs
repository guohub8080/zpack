//! 测试夹具：手拼 cab 柜（CFHEADER / CFFOLDER / CFFILE / CFDATA）。压缩块由成熟 crate 的编码器造
//! （MSZIP → flate2，LZX / Quantum → ms-compress），读取侧的容器逻辑靠它回环验证；
//! 差分用的多柜夹具也由这里出（`containertests::write_cab_fixtures`）。

use flate2::{Compress, Compression, FlushCompress, Status};
use ms_compress::lzx_encode::CabinetLzxEncoder;
use ms_compress::quantum::QuantumEncoder;

/// CFHEADER.flags：带上一柜 / 下一柜的文件名
const FLAG_PREV_CABINET: u16 = 0x0001;
const FLAG_NEXT_CABINET: u16 = 0x0002;

/// 一个数据块解出的上限
const BLOCK_OUTPUT_MAX: usize = 32_768;

/// MSZIP 块的预置字典长度
const MSZIP_DICTIONARY_BYTES: usize = 32_768;

/// CFHEADER 的字节数
const CABINET_HEADER_BYTES: usize = 36;

/// cbCabinet 在头里的偏移
const CABINET_SIZE_OFFSET: usize = 8;

/// CFFILE.iFolder：文件从上一柜续来
pub const FOLDER_CONTINUED_FROM_PREV: u16 = 0xFFFD;

/// CFFILE.attribs：存档位 / 只读 / 目录 / 文件名是 UTF-8
pub const ATTRIB_ARCHIVE: u16 = 0x0020;
pub const ATTRIB_READONLY: u16 = 0x0001;
pub const ATTRIB_DIRECTORY: u16 = 0x0010;
pub const ATTRIB_NAME_UTF8: u16 = 0x0080;

/// typeCompress 低字节的算法
pub const METHOD_NONE: u16 = 0x0000;
pub const METHOD_MSZIP: u16 = 0x0001;
pub const METHOD_QUANTUM: u16 = 0x0002;
pub const METHOD_LZX: u16 = 0x0003;

/// 一个数据块：块里的压缩数据与解出尺寸（解出尺寸为 0 的是「续到下一柜」的标记块）
#[derive(Clone)]
pub struct Block {
    pub packed: Vec<u8>,
    pub unpacked: usize,
}

/// 一个文件夹（CFFOLDER）
pub struct Folder {
    pub type_compress: u16,
    pub blocks: Vec<Block>,
}

/// 一个文件记录（CFFILE）
pub struct FileEntry {
    pub size: u32,
    pub folder: u16,
    pub offset: u32,
    pub attributes: u16,
    pub name: Vec<u8>,
}

/// 一柜的完整描述
pub struct CabinetSpec {
    pub set_id: u16,
    pub cabinet_number: u16,
    /// 上一柜 / 下一柜的文件名（设了就带对应的 flag；盘标留空）
    pub prev_cabinet: Option<Vec<u8>>,
    pub next_cabinet: Option<Vec<u8>>,
    pub folders: Vec<Folder>,
    pub files: Vec<FileEntry>,
}

/// 普通文件记录（存档位）
pub fn file_entry(name: &[u8], folder: u16, offset: usize, data_len: usize) -> FileEntry {
    FileEntry {
        size: data_len as u32,
        folder,
        offset: offset as u32,
        attributes: ATTRIB_ARCHIVE,
        name: name.to_vec(),
    }
}

/// LZX 的 typeCompress：算法 + 窗口位数（高字节）
pub fn lzx_type_compress(window_bits: u8) -> u16 {
    METHOD_LZX | (u16::from(window_bits) << 8)
}

/// Quantum 的 typeCompress：算法 + 等级（位 5–7）+ 窗口位数（高字节）
pub fn quantum_type_compress(window_bits: u8, level: u8) -> u16 {
    METHOD_QUANTUM | (u16::from(level) << 5) | (u16::from(window_bits) << 8)
}

/// 拼出一柜的字节
pub fn build_cabinet(spec: &CabinetSpec) -> Vec<u8> {
    let flags = (u16::from(spec.prev_cabinet.is_some()) * FLAG_PREV_CABINET)
        | (u16::from(spec.next_cabinet.is_some()) * FLAG_NEXT_CABINET);
    let mut files_blob = Vec::new();
    for file in &spec.files {
        files_blob.extend_from_slice(&file.size.to_le_bytes());
        files_blob.extend_from_slice(&file.offset.to_le_bytes());
        files_blob.extend_from_slice(&file.folder.to_le_bytes());
        files_blob.extend_from_slice(&[0; 4]); // 日期 + 时间
        files_blob.extend_from_slice(&file.attributes.to_le_bytes());
        files_blob.extend_from_slice(&file.name);
        files_blob.push(0);
    }
    // 文件名 \0 + 空盘标 \0
    let link_len =
        |link: &Option<Vec<u8>>| link.as_ref().map_or(0, |link_name| link_name.len() + 2);
    let files_offset = CABINET_HEADER_BYTES
        + 8 * spec.folders.len()
        + link_len(&spec.prev_cabinet)
        + link_len(&spec.next_cabinet);
    let mut folder_records = Vec::new();
    let mut data_blob = Vec::new();
    for folder in &spec.folders {
        let first_block_offset = files_offset + files_blob.len() + data_blob.len();
        folder_records.extend_from_slice(&(first_block_offset as u32).to_le_bytes());
        folder_records.extend_from_slice(&(folder.blocks.len() as u16).to_le_bytes());
        folder_records.extend_from_slice(&folder.type_compress.to_le_bytes());
        for block in &folder.blocks {
            data_blob.extend_from_slice(&0u32.to_le_bytes()); // 校验和：读取方不校验
            data_blob.extend_from_slice(&(block.packed.len() as u16).to_le_bytes());
            data_blob.extend_from_slice(&(block.unpacked as u16).to_le_bytes());
            data_blob.extend_from_slice(&block.packed);
        }
    }
    let mut cabinet = Vec::new();
    cabinet.extend_from_slice(b"MSCF");
    cabinet.extend_from_slice(&0u32.to_le_bytes()); // reserved1
    cabinet.extend_from_slice(&[0; 4]); // cbCabinet，末尾回填
    cabinet.extend_from_slice(&[0; 4]); // reserved2
    cabinet.extend_from_slice(&(files_offset as u32).to_le_bytes());
    cabinet.extend_from_slice(&0u32.to_le_bytes()); // reserved3
    cabinet.extend_from_slice(&[3, 1]); // 版本 1.3
    cabinet.extend_from_slice(&(spec.folders.len() as u16).to_le_bytes());
    cabinet.extend_from_slice(&(spec.files.len() as u16).to_le_bytes());
    cabinet.extend_from_slice(&flags.to_le_bytes());
    cabinet.extend_from_slice(&spec.set_id.to_le_bytes());
    cabinet.extend_from_slice(&spec.cabinet_number.to_le_bytes());
    for link_name in [&spec.prev_cabinet, &spec.next_cabinet]
        .into_iter()
        .flatten()
    {
        cabinet.extend_from_slice(link_name);
        cabinet.push(0);
        cabinet.push(0);
    }
    cabinet.extend_from_slice(&folder_records);
    cabinet.extend_from_slice(&files_blob);
    cabinet.extend_from_slice(&data_blob);
    let cabinet_size = (cabinet.len() as u32).to_le_bytes();
    cabinet[CABINET_SIZE_OFFSET..CABINET_SIZE_OFFSET + 4].copy_from_slice(&cabinet_size);
    cabinet
}

/// 不压缩：按 `block_size` 切块，数据原样
pub fn none_blocks(data: &[u8], block_size: usize) -> Vec<Block> {
    data.chunks(block_size.max(1))
        .map(|chunk| Block {
            packed: chunk.to_vec(),
            unpacked: chunk.len(),
        })
        .collect()
}

/// 一条 raw deflate 流。flate2 的 `compress` 不给输出向量扩容，输出缓冲按 zlib 的
/// compressBound 上界一次备足，压到流尾才停
pub fn deflate_stream(chunk: &[u8], dictionary: &[u8], level: Compression) -> Vec<u8> {
    let mut compressor = Compress::new(level, false);
    if !dictionary.is_empty() {
        compressor
            .set_dictionary(dictionary)
            .expect("设置 MSZIP 预置字典");
    }
    let output_bound =
        chunk.len() + (chunk.len() >> 12) + (chunk.len() >> 14) + (chunk.len() >> 25) + 13;
    let mut stream = vec![0u8; output_bound];
    loop {
        let status = compressor
            .compress(chunk, &mut stream, FlushCompress::Finish)
            .expect("deflate 编码");
        let output_len = compressor.total_out() as usize;
        if status == Status::StreamEnd {
            stream.truncate(output_len);
            return stream;
        }
        assert!(output_len < stream.len(), "deflate 输出缓冲不够");
    }
}

/// MSZIP：每块一条独立的 raw deflate 流，预置字典是前一块输出的尾部 32K
pub fn mszip_blocks(data: &[u8], block_size: usize) -> Vec<Block> {
    let mut dictionary: Vec<u8> = Vec::new();
    data.chunks(block_size.max(1))
        .map(|chunk| {
            let deflate_stream = deflate_stream(chunk, &dictionary, Compression::best());
            dictionary.extend_from_slice(chunk);
            if dictionary.len() > MSZIP_DICTIONARY_BYTES {
                dictionary.drain(..dictionary.len() - MSZIP_DICTIONARY_BYTES);
            }
            let mut packed = b"CK".to_vec();
            packed.extend_from_slice(&deflate_stream);
            Block {
                packed,
                unpacked: chunk.len(),
            }
        })
        .collect()
}

/// LZX：每块 32K 一帧，编码器跨帧保留树与窗口
pub fn lzx_blocks(data: &[u8], window_bits: u8) -> Vec<Block> {
    let mut encoder = CabinetLzxEncoder::new(window_bits).expect("建 LZX 编码器");
    data.chunks(BLOCK_OUTPUT_MAX)
        .map(|chunk| Block {
            packed: encoder.compress_frame(chunk).expect("LZX 编码").to_vec(),
            unpacked: chunk.len(),
        })
        .collect()
}

/// Quantum：每块 32K 一帧，编码器跨帧保留模型与历史
pub fn quantum_blocks(data: &[u8], window_bits: u8, level: u8) -> Vec<Block> {
    let mut encoder = QuantumEncoder::new(window_bits, level).expect("建 Quantum 编码器");
    data.chunks(BLOCK_OUTPUT_MAX)
        .map(|chunk| Block {
            packed: encoder.compress_frame(chunk).expect("Quantum 编码"),
            unpacked: chunk.len(),
        })
        .collect()
}

/// 测试用的一组算法参数：各算法怎么切块、typeCompress 写什么
#[derive(Clone, Copy, Debug)]
pub enum CabCodec {
    None,
    MsZip,
    Lzx(u8),
    Quantum(u8, u8),
}

impl CabCodec {
    /// 把整份数据切成一个文件夹的数据块
    pub fn blocks(self, data: &[u8]) -> Vec<Block> {
        match self {
            Self::None => none_blocks(data, BLOCK_OUTPUT_MAX),
            Self::MsZip => mszip_blocks(data, BLOCK_OUTPUT_MAX),
            Self::Lzx(window_bits) => lzx_blocks(data, window_bits),
            Self::Quantum(window_bits, level) => quantum_blocks(data, window_bits, level),
        }
    }

    /// 文件夹记录里的 typeCompress
    pub fn type_compress(self) -> u16 {
        match self {
            Self::None => METHOD_NONE,
            Self::MsZip => METHOD_MSZIP,
            Self::Lzx(window_bits) => lzx_type_compress(window_bits),
            Self::Quantum(window_bits, level) => quantum_type_compress(window_bits, level),
        }
    }
}

/// 名字与属性样本：UTF-8 名（0x80）、目录条目（0x10，名字带尾反斜杠）、GBK 名（没有标记）、只读位。
/// Go 把 0x80 读成「目录名 \0 文件名」，文件名会串进下一条记录——差分用例拿它对照
pub fn names_cabinet() -> Vec<u8> {
    let blob: Vec<u8> = (0..90u32)
        .map(|byte_idx| (byte_idx * 13 + 5) as u8)
        .collect();
    build_cabinet(&CabinetSpec {
        set_id: 0x1234,
        cabinet_number: 0,
        prev_cabinet: None,
        next_cabinet: None,
        folders: vec![Folder {
            type_compress: METHOD_NONE,
            blocks: none_blocks(&blob, BLOCK_OUTPUT_MAX),
        }],
        files: vec![
            FileEntry {
                size: 30,
                folder: 0,
                offset: 0,
                attributes: ATTRIB_ARCHIVE | ATTRIB_NAME_UTF8,
                name: "中文 文件.txt".as_bytes().to_vec(),
            },
            FileEntry {
                size: 0,
                folder: 0,
                offset: 0,
                attributes: ATTRIB_DIRECTORY,
                name: b"emptydir\\".to_vec(),
            },
            // 「GBK名.txt」的 GBK 字节
            FileEntry {
                size: 40,
                folder: 0,
                offset: 30,
                attributes: ATTRIB_ARCHIVE,
                name: b"GBK\xc3\xfb.txt".to_vec(),
            },
            FileEntry {
                size: 20,
                folder: 0,
                offset: 70,
                attributes: ATTRIB_ARCHIVE | ATTRIB_READONLY,
                name: b"readonly.txt".to_vec(),
            },
        ],
    })
}

/// 把一个块劈成跨柜的两块：本柜的末块解出尺寸记 0、只带前 `cut` 字节的压缩数据；
/// 下一柜的首块带余下的压缩数据与整块的解出尺寸（LZX / Quantum 的位流在柜界处就是这样接的）
pub fn split_block_across_cabinets(block: Block, cut: usize) -> (Block, Block) {
    let remainder = block.packed[cut..].to_vec();
    (
        Block {
            packed: block.packed[..cut].to_vec(),
            unpacked: 0,
        },
        Block {
            packed: remainder,
            unpacked: block.unpacked,
        },
    )
}
