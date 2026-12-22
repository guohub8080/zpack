//! zip 容器写入：局部头 / 中央目录 / EOCD（zip64 按需）。自己写而不用 `zip` crate 的
//! `ZipWriter`——它没有「把已压缩好的字节原样入包」的口子，而分块并行的产物就是现成的 deflate 流。
//!
//! 布局取主流压缩器（Info-ZIP / 7-Zip）的写法，不用 Go 标准库的数据描述符（data descriptor）：
//! 局部头先把 CRC 与尺寸的位置留好，条目写完后回填。没有数据描述符的归档兼容性最好。
//! 修改时间同时记两份：MS-DOS 时间（本地时区、2 秒精度）与扩展时间戳（UTC 整秒）。

use std::io::{self, Seek, SeekFrom, Write};
use std::time::SystemTime;

use chrono::{Datelike, TimeZone, Timelike};

use super::tarwrite::seconds_floor;
use super::zipaes::aes_extra_field;

/// 32 位尺寸字段的哨兵：读到这个值就去 zip64 扩展字段里取
const ZIP64_SENTINEL: u32 = u32::MAX;

/// 32 位字段能表示的最大值
const MAX_UINT32: u64 = u32::MAX as u64;

/// 16 位字段能表示的最大值
const MAX_UINT16: u64 = u16::MAX as u64;

/// 预留 zip64 字段的尺寸线：预估尺寸到了这里就按 zip64 写局部头——留出 deflate 对不可压
/// 数据的膨胀余量，免得实际尺寸压线后回填不进去
const ZIP64_THRESHOLD: u64 = MAX_UINT32 - (1 << 20);

/// 局部文件头签名
const LOCAL_HEADER_SIGNATURE: u32 = 0x0403_4b50;

/// 中央目录头签名
const CENTRAL_HEADER_SIGNATURE: u32 = 0x0201_4b50;

/// EOCD 签名
const EOCD_SIGNATURE: u32 = 0x0605_4b50;

/// zip64 EOCD 记录签名
const ZIP64_EOCD_SIGNATURE: u32 = 0x0606_4b50;

/// zip64 定位器签名
const ZIP64_LOCATOR_SIGNATURE: u32 = 0x0706_4b50;

/// 局部文件头的固定长度（字节）
const LOCAL_HEADER_LEN: u64 = 30;

/// 局部头里 CRC 字段的偏移（回填 CRC 与两个尺寸从这里开始）
const CRC_FIELD_OFFSET: u64 = 14;

/// 中央目录头的固定长度（字节）
const CENTRAL_HEADER_LEN: usize = 46;

/// zip64 EOCD 记录里「本记录长度」字段的值（记录总长减去签名与长度字段）
const ZIP64_EOCD_PAYLOAD_LEN: u64 = 44;

/// 「需要此版本」：Store / Deflate
const VERSION_DEFLATE: u16 = 20;

/// 「需要此版本」：zip64
const VERSION_ZIP64: u16 = 45;

/// 「需要此版本」：WinZip AES
const VERSION_AES: u16 = 51;

/// 通用位标记：条目已加密
const FLAG_ENCRYPTED: u16 = 0x1;

/// 通用位标记：文件名是 UTF-8（EFS）
const FLAG_UTF8: u16 = 0x800;

/// 制作方的高字节 = Unix（外部属性里的权限位按 Unix 解释）
const CREATOR_UNIX_HIGH: u16 = 3 << 8;

/// zip 压缩方法：Store
pub const METHOD_STORE: u16 = 0;

/// zip 压缩方法：Deflate
pub const METHOD_DEFLATE: u16 = 8;

/// zip 压缩方法：WinZip AES（真实方法在 0x9901 扩展字段里）
pub const METHOD_AES: u16 = 99;

/// 扩展字段 ID：zip64
const EXTRA_ID_ZIP64: u16 = 0x0001;

/// 扩展字段 ID：扩展时间戳
const EXTRA_ID_TIMESTAMP: u16 = 0x5455;

/// WinZip AES 扩展字段的长度（字节）
const AES_EXTRA_LEN: u64 = 11;

/// 扩展字段头的长度（字节）：ID 2 + 长度 2
const EXTRA_HEADER_LEN: usize = 4;

/// 扩展时间戳字段的长度（字节）：头 4 + 标记 1 + u32
const TIMESTAMP_EXTRA_LEN: usize = 9;

/// MS-DOS 时间能表示的年份下限 / 上限；超出记 0（真实时间在扩展时间戳里）
const DOS_TIME_MIN_YEAR: i32 = 1980;
const DOS_TIME_MAX_YEAR: i32 = 2107;

/// MS-DOS 只读位（不可写的文件置上）
const DOS_READONLY: u32 = 0x1;

/// Unix 普通文件类型位（外部属性的高 16 位）
const UNIX_REGULAR_FILE: u32 = 0o100_000;

/// 归档注释的长度上限（EOCD 里的 16 位字段）
pub const MAX_COMMENT_BYTES: usize = u16::MAX as usize;

/// 条目的固定元信息（局部头与中央目录共用）
#[derive(Clone, Debug)]
pub struct EntryMeta {
    /// 包内名（合法 UTF-8，`/` 风格）
    pub name: Vec<u8>,
    /// Store / Deflate；加密条目这里是内层的真实方法
    pub method: u16,
    /// WinZip AES 加密条目
    pub encrypted: bool,
    /// 权限位
    pub perm: u32,
    /// 修改时间
    pub modified: SystemTime,
}

impl EntryMeta {
    /// 「需要此版本」
    fn version_needed(&self, zip64: bool) -> u16 {
        if self.encrypted {
            VERSION_AES
        } else if zip64 {
            VERSION_ZIP64
        } else {
            VERSION_DEFLATE
        }
    }

    /// 写进头里的方法码：加密条目是 99
    fn header_method(&self) -> u16 {
        if self.encrypted {
            METHOD_AES
        } else {
            self.method
        }
    }

    fn flags(&self) -> u16 {
        FLAG_UTF8 | if self.encrypted { FLAG_ENCRYPTED } else { 0 }
    }
}

/// 进行中的一个条目：回填 CRC / 尺寸要用的位置信息
#[derive(Debug)]
pub struct EntrySlot {
    meta: EntryMeta,
    /// 局部头在文件里的偏移
    local_offset: u64,
    /// 局部头有没有按 zip64 写
    zip64: bool,
}

/// 中央目录的一条记录
#[derive(Clone, Debug)]
struct CentralRecord {
    meta: EntryMeta,
    crc: u32,
    uncompressed: u64,
    compressed: u64,
    local_offset: u64,
}

/// zip 写入器：`begin_entry` → `write_data`… → `end_entry` 逐条写，`finish` 收尾
pub struct ZipStore<W: Write + Seek> {
    output: W,
    /// 当前写偏移（回填之后要跳回来）
    position: u64,
    comment: Vec<u8>,
    records: Vec<CentralRecord>,
}

impl<W: Write + Seek> ZipStore<W> {
    /// 从输出当前位置接着写（新建的文件从 0 起）。注释超长报错——Go 是静默丢掉
    pub fn new(mut output: W, comment: &[u8]) -> io::Result<Self> {
        if comment.len() > MAX_COMMENT_BYTES {
            return Err(io::Error::other(format!(
                "归档注释过长: {} 字节（上限 {MAX_COMMENT_BYTES}）",
                comment.len()
            )));
        }
        let position = output.stream_position()?;
        Ok(ZipStore {
            output,
            position,
            comment: comment.to_vec(),
            records: Vec::new(),
        })
    }

    /// 一次性写完已知全部元信息与数据的条目（局部头 + 载荷顺序写出，零 `seek` 回填）。
    /// 供整条目在内存中压好的小文件使用：产出与 `begin_entry` + `write_data` + `end_entry`
    /// 逐字节一致，但省掉每条 2 次 `lseek` 与 12 字节小回写
    pub fn write_complete_entry(
        &mut self,
        meta: EntryMeta,
        crc: u32,
        uncompressed: u64,
        data: &[u8],
    ) -> io::Result<()> {
        if meta.name.len() > MAX_UINT16 as usize {
            return Err(io::Error::other(format!(
                "条目名过长: {} 字节（zip 上限 {MAX_UINT16}）",
                meta.name.len()
            )));
        }
        let compressed = data.len() as u64;
        let zip64 = uncompressed >= MAX_UINT32 || compressed >= MAX_UINT32;
        let (dos_time, dos_date) = dos_time(meta.modified);
        let mut extra: Vec<u8> = Vec::new();
        if meta.encrypted {
            extra.extend_from_slice(&aes_extra_field(meta.method));
        }
        if zip64 {
            extra.extend_from_slice(&zip64_extra_fields(&[uncompressed, compressed]));
        }
        extra.extend_from_slice(&timestamp_field(meta.modified));

        let mut header =
            Vec::with_capacity((LOCAL_HEADER_LEN as usize) + meta.name.len() + extra.len());
        put_u32(&mut header, LOCAL_HEADER_SIGNATURE);
        put_u16(&mut header, meta.version_needed(zip64));
        put_u16(&mut header, meta.flags());
        put_u16(&mut header, meta.header_method());
        put_u16(&mut header, dos_time);
        put_u16(&mut header, dos_date);
        put_u32(&mut header, crc);
        put_u32(
            &mut header,
            if zip64 {
                ZIP64_SENTINEL
            } else {
                compressed as u32
            },
        );
        put_u32(
            &mut header,
            if zip64 {
                ZIP64_SENTINEL
            } else {
                uncompressed as u32
            },
        );
        put_u16(&mut header, meta.name.len() as u16);
        put_u16(&mut header, extra.len() as u16);
        header.extend_from_slice(&meta.name);
        header.extend_from_slice(&extra);
        let local_offset = self.position;
        self.write_raw(&header)?;
        if !data.is_empty() {
            self.write_raw(data)?;
        }
        self.records.push(CentralRecord {
            meta,
            crc,
            uncompressed,
            compressed,
            local_offset,
        });
        Ok(())
    }

    /// 写局部头。`size_hint` 是预估的未压缩尺寸：到了 zip64 的尺寸线就预留 64 位字段
    /// （条目写完后按实际尺寸回填）
    pub fn begin_entry(&mut self, meta: EntryMeta, size_hint: u64) -> io::Result<EntrySlot> {
        if meta.name.len() > MAX_UINT16 as usize {
            return Err(io::Error::other(format!(
                "条目名过长: {} 字节（zip 上限 {MAX_UINT16}）",
                meta.name.len()
            )));
        }
        let zip64 = size_hint >= ZIP64_THRESHOLD;
        let (dos_time, dos_date) = dos_time(meta.modified);
        let mut extra: Vec<u8> = Vec::new();
        if meta.encrypted {
            extra.extend_from_slice(&aes_extra_field(meta.method));
        }
        if zip64 {
            extra.extend_from_slice(&zip64_extra_fields(&[0, 0]));
        }
        extra.extend_from_slice(&timestamp_field(meta.modified));

        let mut header =
            Vec::with_capacity((LOCAL_HEADER_LEN as usize) + meta.name.len() + extra.len());
        put_u32(&mut header, LOCAL_HEADER_SIGNATURE);
        put_u16(&mut header, meta.version_needed(zip64));
        put_u16(&mut header, meta.flags());
        put_u16(&mut header, meta.header_method());
        put_u16(&mut header, dos_time);
        put_u16(&mut header, dos_date);
        // CRC / 尺寸先留零，end_entry 回填
        put_u32(&mut header, 0);
        put_u32(&mut header, if zip64 { ZIP64_SENTINEL } else { 0 });
        put_u32(&mut header, if zip64 { ZIP64_SENTINEL } else { 0 });
        put_u16(&mut header, meta.name.len() as u16);
        put_u16(&mut header, extra.len() as u16);
        header.extend_from_slice(&meta.name);
        header.extend_from_slice(&extra);
        let local_offset = self.position;
        self.write_raw(&header)?;
        Ok(EntrySlot {
            meta,
            local_offset,
            zip64,
        })
    }

    /// 追加条目数据
    pub fn write_data(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.write_raw(bytes)
    }

    /// 条目写完：回填 CRC 与真实尺寸，登记中央目录记录。
    /// 没按 zip64 写、实际尺寸却触及或超出 32 位哨兵值（`0xFFFF_FFFF`）：回填不进去，报错
    pub fn end_entry(
        &mut self,
        slot: EntrySlot,
        crc: u32,
        uncompressed: u64,
        compressed: u64,
    ) -> io::Result<()> {
        if !slot.zip64 && (uncompressed >= MAX_UINT32 || compressed >= MAX_UINT32) {
            return Err(io::Error::other(format!(
                "文件在压缩期间被改动，尺寸超出了 32 位范围: {}",
                String::from_utf8_lossy(&slot.meta.name)
            )));
        }
        let data_end = self.position;
        self.output
            .seek(SeekFrom::Start(slot.local_offset + CRC_FIELD_OFFSET))?;
        let mut patch = Vec::with_capacity(12);
        put_u32(&mut patch, crc);
        put_u32(
            &mut patch,
            if slot.zip64 {
                ZIP64_SENTINEL
            } else {
                compressed as u32
            },
        );
        put_u32(
            &mut patch,
            if slot.zip64 {
                ZIP64_SENTINEL
            } else {
                uncompressed as u32
            },
        );
        self.output.write_all(&patch)?;
        if slot.zip64 {
            // 局部头扩展字段的顺序：AES（如有）→ zip64 两个尺寸 → 时间戳
            let aes_len = if slot.meta.encrypted {
                AES_EXTRA_LEN
            } else {
                0
            };
            let sizes_offset = slot.local_offset
                + LOCAL_HEADER_LEN
                + slot.meta.name.len() as u64
                + aes_len
                + EXTRA_HEADER_LEN as u64;
            self.output.seek(SeekFrom::Start(sizes_offset))?;
            let mut sizes = Vec::with_capacity(16);
            put_u64(&mut sizes, uncompressed);
            put_u64(&mut sizes, compressed);
            self.output.write_all(&sizes)?;
        }
        self.output.seek(SeekFrom::Start(data_end))?;
        self.records.push(CentralRecord {
            meta: slot.meta,
            crc,
            uncompressed,
            compressed,
            local_offset: slot.local_offset,
        });
        Ok(())
    }

    /// 写中央目录与 EOCD（条目多 / 尺寸大时带 zip64 记录），批量攒缓冲落盘后交回输出
    pub fn finish(mut self) -> io::Result<W> {
        let central_start = self.position;
        let mut used_zip64 = false;
        let mut central_batch = Vec::with_capacity(
            self.records
                .len()
                .saturating_mul(CENTRAL_HEADER_LEN + 48)
                .min(1 << 20),
        );
        for record_idx in 0..self.records.len() {
            let record = &self.records[record_idx];
            let needs_zip64 = record.uncompressed >= MAX_UINT32
                || record.compressed >= MAX_UINT32
                || record.local_offset >= MAX_UINT32;
            used_zip64 |= needs_zip64;
            let EntryMeta {
                name,
                method,
                encrypted,
                perm,
                modified,
            } = &record.meta;
            let version_needed = if *encrypted {
                VERSION_AES
            } else if needs_zip64 {
                VERSION_ZIP64
            } else {
                VERSION_DEFLATE
            };
            let (dos_time, dos_date) = dos_time(*modified);
            let mut extra: Vec<u8> = Vec::new();
            if *encrypted {
                extra.extend_from_slice(&aes_extra_field(*method));
            }
            if needs_zip64 {
                // 顺序固定：未压缩尺寸 → 压缩尺寸 → 局部头偏移，只放超出 32 位的那些
                let mut values: Vec<u64> = Vec::new();
                if record.uncompressed >= MAX_UINT32 {
                    values.push(record.uncompressed);
                }
                if record.compressed >= MAX_UINT32 {
                    values.push(record.compressed);
                }
                if record.local_offset >= MAX_UINT32 {
                    values.push(record.local_offset);
                }
                extra.extend_from_slice(&zip64_extra_fields(&values));
            }
            extra.extend_from_slice(&timestamp_field(*modified));
            // 外部属性：Unix 的普通文件类型位 + 权限位；不可写的再置 MS-DOS 只读位
            let external_attrs = ((UNIX_REGULAR_FILE | perm) << 16)
                | if perm & 0o200 == 0 { DOS_READONLY } else { 0 };

            put_u32(&mut central_batch, CENTRAL_HEADER_SIGNATURE);
            put_u16(&mut central_batch, CREATOR_UNIX_HIGH | version_needed);
            put_u16(&mut central_batch, version_needed);
            put_u16(
                &mut central_batch,
                FLAG_UTF8 | if *encrypted { FLAG_ENCRYPTED } else { 0 },
            );
            put_u16(&mut central_batch, if *encrypted { METHOD_AES } else { *method });
            put_u16(&mut central_batch, dos_time);
            put_u16(&mut central_batch, dos_date);
            put_u32(&mut central_batch, record.crc);
            put_u32(&mut central_batch, record.compressed.min(MAX_UINT32) as u32);
            put_u32(
                &mut central_batch,
                record.uncompressed.min(MAX_UINT32) as u32,
            );
            put_u16(&mut central_batch, name.len() as u16);
            put_u16(&mut central_batch, extra.len() as u16);
            put_u16(&mut central_batch, 0); // 条目注释长度
            put_u16(&mut central_batch, 0); // 起始磁盘号
            put_u16(&mut central_batch, 0); // 内部属性
            put_u32(&mut central_batch, external_attrs);
            put_u32(&mut central_batch, record.local_offset.min(MAX_UINT32) as u32);
            central_batch.extend_from_slice(name);
            central_batch.extend_from_slice(&extra);
            if central_batch.len() >= (1 << 20) {
                self.write_raw(&central_batch)?;
                central_batch.clear();
            }
        }
        if !central_batch.is_empty() {
            self.write_raw(&central_batch)?;
            central_batch.clear();
        }
        let central_size = self.position - central_start;
        let entry_count = self.records.len() as u64;

        if used_zip64
            || entry_count >= MAX_UINT16
            || central_size >= MAX_UINT32
            || central_start >= MAX_UINT32
        {
            let zip64_eocd_offset = self.position;
            let mut zip64 = Vec::with_capacity(76);
            put_u32(&mut zip64, ZIP64_EOCD_SIGNATURE);
            put_u64(&mut zip64, ZIP64_EOCD_PAYLOAD_LEN);
            put_u16(&mut zip64, VERSION_ZIP64); // 制作方版本
            put_u16(&mut zip64, VERSION_ZIP64); // 需要此版本
            put_u32(&mut zip64, 0); // 本磁盘号
            put_u32(&mut zip64, 0); // 中央目录起始磁盘号
            put_u64(&mut zip64, entry_count);
            put_u64(&mut zip64, entry_count);
            put_u64(&mut zip64, central_size);
            put_u64(&mut zip64, central_start);
            put_u32(&mut zip64, ZIP64_LOCATOR_SIGNATURE);
            put_u32(&mut zip64, 0); // zip64 EOCD 所在磁盘号
            put_u64(&mut zip64, zip64_eocd_offset);
            put_u32(&mut zip64, 1); // 磁盘总数
            self.write_raw(&zip64)?;
        }

        let mut eocd = Vec::with_capacity(22 + self.comment.len());
        put_u32(&mut eocd, EOCD_SIGNATURE);
        put_u16(&mut eocd, 0); // 本磁盘号
        put_u16(&mut eocd, 0); // 中央目录起始磁盘号
        put_u16(&mut eocd, entry_count.min(MAX_UINT16) as u16);
        put_u16(&mut eocd, entry_count.min(MAX_UINT16) as u16);
        put_u32(&mut eocd, central_size.min(MAX_UINT32) as u32);
        put_u32(&mut eocd, central_start.min(MAX_UINT32) as u32);
        put_u16(&mut eocd, self.comment.len() as u16);
        eocd.extend_from_slice(&self.comment);
        self.write_raw(&eocd)?;
        self.output.flush()?;
        Ok(self.output)
    }

    /// 顺序写并推进写偏移
    fn write_raw(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.output.write_all(bytes)?;
        self.position += bytes.len() as u64;
        Ok(())
    }
}

fn put_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// zip64 扩展字段：`values` 依次是 64 位的字段值（局部头的两个尺寸 / 中央目录的超限字段）
fn zip64_extra_fields(values: &[u64]) -> Vec<u8> {
    let mut field = Vec::with_capacity(EXTRA_HEADER_LEN + values.len() * 8);
    put_u16(&mut field, EXTRA_ID_ZIP64);
    put_u16(&mut field, (values.len() * 8) as u16);
    for value in values {
        put_u64(&mut field, *value);
    }
    field
}

/// 扩展时间戳字段（0x5455）：修改时间的 Unix 秒（UTC）
fn timestamp_field(modified: SystemTime) -> [u8; TIMESTAMP_EXTRA_LEN] {
    let mut field = [0u8; TIMESTAMP_EXTRA_LEN];
    field[..2].copy_from_slice(&EXTRA_ID_TIMESTAMP.to_le_bytes());
    field[2..4].copy_from_slice(&5u16.to_le_bytes());
    field[4] = 1; // 标记：修改时间存在
    // 1970 年前的时间按 u32 回绕（Go 的 uint32 截断同款）
    field[5..].copy_from_slice(&(seconds_floor(modified) as u32).to_le_bytes());
    field
}

/// MS-DOS 时间（本地时区、2 秒精度）；1980–2107 之外记 0
fn dos_time(modified: SystemTime) -> (u16, u16) {
    let Some(local) = chrono::Local
        .timestamp_opt(seconds_floor(modified), 0)
        .single()
    else {
        return (0, 0);
    };
    let year = local.year();
    if !(DOS_TIME_MIN_YEAR..=DOS_TIME_MAX_YEAR).contains(&year) {
        return (0, 0);
    }
    let dos_date = u16::try_from(
        ((year - DOS_TIME_MIN_YEAR) << 9) + ((local.month() as i32) << 5) + local.day() as i32,
    )
    .unwrap_or(0);
    let dos_time = (local.hour() << 11) + (local.minute() << 5) + (local.second() / 2);
    (dos_time as u16, dos_date)
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read as _};

    use super::*;
    use crate::archive::zipaes::AesEncoder;

    /// 2024-03-05 06:07:08 UTC（带亚秒）
    fn modified() -> SystemTime {
        SystemTime::UNIX_EPOCH + std::time::Duration::new(1_709_611_628, 987_654_321)
    }

    fn meta(name: &str, method: u16) -> EntryMeta {
        EntryMeta {
            name: name.as_bytes().to_vec(),
            method,
            encrypted: false,
            perm: 0o751,
            modified: modified(),
        }
    }

    fn deflate(data: &[u8]) -> Vec<u8> {
        super::super::deflate::deflate_all(data, 6).unwrap()
    }

    /// 用 zip crate（独立实现）打开写出的归档
    fn open(bytes: Vec<u8>) -> zip::ZipArchive<Cursor<Vec<u8>>> {
        zip::ZipArchive::new(Cursor::new(bytes)).unwrap()
    }

    /// 基本布局：Store / Deflate 条目、CRC、权限、时间、注释、EOCD 签名
    #[test]
    fn store_and_deflate_entries() {
        let mut writer = ZipStore::new(Cursor::new(Vec::new()), "归档注释".as_bytes()).unwrap();
        let payload = b"hello zip".repeat(400);
        let payload_crc = super::super::deflate::chunk_crc(&payload);

        let slot = writer
            .begin_entry(meta("目录/a.txt", METHOD_STORE), payload.len() as u64)
            .unwrap();
        writer.write_data(&payload).unwrap();
        writer
            .end_entry(
                slot,
                payload_crc,
                payload.len() as u64,
                payload.len() as u64,
            )
            .unwrap();

        let compressed = deflate(&payload);
        let slot = writer
            .begin_entry(meta("b.bin", METHOD_DEFLATE), payload.len() as u64)
            .unwrap();
        writer.write_data(&compressed).unwrap();
        writer
            .end_entry(
                slot,
                payload_crc,
                payload.len() as u64,
                compressed.len() as u64,
            )
            .unwrap();

        let bytes = writer.finish().unwrap().into_inner();
        assert_eq!(&bytes[..4], &[0x50, 0x4b, 0x03, 0x04]);
        // 没有数据描述符；EOCD 在最后，带注释
        let eocd_offset = bytes.len() - 22 - "归档注释".len();
        assert_eq!(
            &bytes[eocd_offset..eocd_offset + 4],
            &[0x50, 0x4b, 0x05, 0x06]
        );
        assert_eq!(&bytes[eocd_offset + 20..eocd_offset + 22], &[12, 0]);

        let mut archive = open(bytes);
        assert_eq!(archive.comment(), "归档注释".as_bytes());
        assert_eq!(archive.len(), 2);
        {
            let first = archive.by_name("目录/a.txt").unwrap();
            assert_eq!(first.compression(), zip::CompressionMethod::Stored);
            assert_eq!(first.unix_mode(), Some(0o100751));
            // 修改时间：扩展时间戳的 UTC 秒
            let extended = first.extra_data_fields().find_map(|field| match field {
                zip::extra_fields::ExtraField::ExtendedTimestamp(stamp) => stamp.mod_time(),
                _ => None,
            });
            assert_eq!(extended, Some(1_709_611_628));
        }
        let mut second = archive.by_name("b.bin").unwrap();
        assert_eq!(second.compression(), zip::CompressionMethod::Deflated);
        let mut restored = Vec::new();
        second.read_to_end(&mut restored).unwrap(); // 读尽时自动验 CRC
        assert_eq!(restored, payload);
    }

    /// 加密条目（WinZip AES-256 AE-2，内层 Store）：zip crate 带密码读回，错密码拒绝
    #[test]
    fn aes_entry_round_trip() {
        let mut rng = rand::rng();
        let payload: Vec<u8> = (0..9_999u32)
            .map(|position| (position * 7 % 251) as u8)
            .collect();

        let mut writer = ZipStore::new(Cursor::new(Vec::new()), b"").unwrap();
        let mut encoder = AesEncoder::new(b"pw", &mut rng);
        let slot = writer
            .begin_entry(
                EntryMeta {
                    name: b"only.bin".to_vec(),
                    method: METHOD_STORE,
                    encrypted: true,
                    perm: 0o644,
                    modified: modified(),
                },
                payload.len() as u64,
            )
            .unwrap();
        let header = encoder.header();
        writer.write_data(&header).unwrap();
        let mut ciphertext = payload.clone();
        encoder.encrypt(&mut ciphertext);
        writer.write_data(&ciphertext).unwrap();
        let auth_code = encoder.finish();
        writer.write_data(&auth_code).unwrap();
        let encrypted_len = (header.len() + ciphertext.len() + auth_code.len()) as u64;
        // AE-2：CRC 恒为 0，完整性靠认证码
        writer
            .end_entry(slot, 0, payload.len() as u64, encrypted_len)
            .unwrap();

        let bytes = writer.finish().unwrap().into_inner();
        // 局部头 30 + 名字 8，然后才是扩展字段（AES 11 + 时间戳 9）：载荷从偏移 58 起
        assert_eq!(&bytes[30..38], b"only.bin");
        assert_eq!(
            &bytes[38..49],
            &[0x01, 0x99, 7, 0, 2, 0, b'A', b'E', 3, 0, 0]
        );
        // 局部头：需要版本 51，标志位 = UTF-8 | 加密，方法 99
        assert_eq!(&bytes[4..10], &[51, 0, 1, 8, 99, 0]);

        let mut archive = open(bytes);
        {
            let mut entry = archive.by_index_decrypt(0, b"pw").unwrap();
            // zip crate 对加密条目报内层压缩法（外层方法 99 已在上面的头字节里核过）
            assert_eq!(entry.compression(), zip::CompressionMethod::Stored);
            let mut restored = Vec::new();
            entry.read_to_end(&mut restored).unwrap();
            assert_eq!(restored, payload);
        }
        assert!(
            archive.by_index_decrypt(0, b"wrong").is_err(),
            "错密码应拒绝"
        );
    }

    /// 不可写的文件置 MS-DOS 只读位；注释超长报错；时间超出 DOS 范围时 DOS 时间记 0
    #[test]
    fn readonly_comment_limit_and_dos_time() {
        let mut readonly = meta("locked.txt", METHOD_STORE);
        readonly.perm = 0o444;
        let mut writer = ZipStore::new(Cursor::new(Vec::new()), b"").unwrap();
        let slot = writer.begin_entry(readonly, 0).unwrap();
        writer.end_entry(slot, 0, 0, 0).unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        // 局部头 30 + 名字 10 + 时间戳 9；中央目录 46 + 名字 10 + 时间戳 9；EOCD 22
        assert_eq!(bytes.len(), 30 + 10 + 9 + 46 + 10 + 9 + 22);
        let central_start = 49;
        assert_eq!(
            &bytes[central_start..central_start + 4],
            &[0x50, 0x4b, 0x01, 0x02]
        );
        // 外部属性：Unix 普通文件 0444 << 16 | MS-DOS 只读位
        let external_attrs = u32::from_le_bytes(
            bytes[central_start + 38..central_start + 42]
                .try_into()
                .unwrap(),
        );
        assert_eq!(external_attrs, (0o100_444 << 16) | 1);
        // 制作方 = Unix（高字节 3），需要版本 20
        assert_eq!(
            &bytes[central_start + 4..central_start + 8],
            &[20, 3, 20, 0]
        );

        let failure =
            match ZipStore::new(Cursor::new(Vec::new()), &vec![b'x'; MAX_COMMENT_BYTES + 1]) {
                Err(failure) => failure.to_string(),
                Ok(_) => panic!("超长注释应报错"),
            };
        assert_eq!(failure, "归档注释过长: 65536 字节（上限 65535）");

        assert_eq!(dos_time(SystemTime::UNIX_EPOCH), (0, 0));
        // 2024-03-05 06:07:08：本地时区的年月日与「秒 / 2」
        let (time, date) = dos_time(modified());
        let local = chrono::Local
            .timestamp_opt(1_709_611_628, 0)
            .single()
            .unwrap();
        let expected_date = (((local.year() - 1980) << 9)
            + ((local.month() as i32) << 5)
            + local.day() as i32) as u16;
        assert_eq!(date, expected_date);
        assert_eq!(
            u32::from(time),
            (local.hour() << 11) + (local.minute() << 5) + local.second() / 2
        );
    }

    /// 预留了 zip64 字段的条目，实际尺寸没到 4GiB：按真实尺寸回填，照常读回
    #[test]
    fn zip64_local_header_with_small_data() {
        let mut writer = ZipStore::new(Cursor::new(Vec::new()), b"").unwrap();
        let slot = writer
            .begin_entry(meta("hinted", METHOD_STORE), ZIP64_THRESHOLD + 1)
            .unwrap();
        let bytes_so_far = writer.output.get_ref().clone();
        // 局部头里两个 32 位尺寸字段是哨兵值；需要版本 45
        assert_eq!(&bytes_so_far[4..6], &[45, 0]);
        assert_eq!(&bytes_so_far[18..26], &[0xff; 8]);
        // 扩展字段：zip64（20 字节，值先留零）+ 时间戳（9 字节）
        assert_eq!(&bytes_so_far[30 + 6..30 + 10], &[1, 0, 16, 0]);
        assert_eq!(&bytes_so_far[30 + 6 + 20..30 + 6 + 22], &[0x55, 0x54]);
        writer.write_data(b"small").unwrap();
        writer
            .end_entry(slot, super::super::deflate::chunk_crc(b"small"), 5, 5)
            .unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        assert_eq!(
            &bytes[30 + 10..30 + 26],
            &[5, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0]
        );
        // 没有条目真的超过 32 位：不出 zip64 的 EOCD 记录
        assert_eq!(
            &bytes[bytes.len() - 22..bytes.len() - 18],
            &[0x50, 0x4b, 0x05, 0x06]
        );
        let mut archive = open(bytes);
        let mut entry = archive.by_name("hinted").unwrap();
        let mut restored = Vec::new();
        entry.read_to_end(&mut restored).unwrap();
        assert_eq!(restored, b"small");
    }

    /// 回归：未预留 zip64 时精确等于 `0xFFFF_FFFF`（哨兵值）必须报错，防止局部头写哨兵却无 zip64 扩展；
    /// 超过 65535 字节的条目名显式报错，不静默截断 u16
    #[test]
    fn rejects_exact_u32_max_without_zip64_and_oversized_name() {
        let mut writer = ZipStore::new(Cursor::new(Vec::new()), b"").unwrap();
        let slot = writer.begin_entry(meta("edge.bin", METHOD_STORE), 100).unwrap();
        assert!(!slot.zip64);
        let failure = writer
            .end_entry(slot, 0, MAX_UINT32, 100)
            .unwrap_err()
            .to_string();
        assert!(failure.contains("超出了 32 位范围"), "{failure}");

        let mut writer2 = ZipStore::new(Cursor::new(Vec::new()), b"").unwrap();
        let slot2 = writer2.begin_entry(meta("edge2.bin", METHOD_STORE), 100).unwrap();
        let failure2 = writer2
            .end_entry(slot2, 0, 100, MAX_UINT32)
            .unwrap_err()
            .to_string();
        assert!(failure2.contains("超出了 32 位范围"), "{failure2}");

        let mut writer3 = ZipStore::new(Cursor::new(Vec::new()), b"").unwrap();
        let mut huge_meta = meta("ok", METHOD_STORE);
        huge_meta.name = vec![b'a'; (MAX_UINT16 as usize) + 1];
        let name_err = writer3
            .begin_entry(huge_meta, 0)
            .unwrap_err()
            .to_string();
        assert!(name_err.contains("条目名过长"), "{name_err}");
    }

    /// 零 seek 完整条目写入：`write_complete_entry` 必须与 `begin_entry` + `write_data` + `end_entry` 逐字节一致
    #[test]
    fn write_complete_entry_is_byte_identical_to_begin_end() {
        let payload = b"zero-seek buffered entry payload ".repeat(120);
        let compressed = deflate(&payload);
        let crc = super::super::deflate::chunk_crc(&payload);

        let mut legacy = ZipStore::new(Cursor::new(Vec::new()), b"note").unwrap();
        let slot1 = legacy
            .begin_entry(meta("a.txt", METHOD_STORE), payload.len() as u64)
            .unwrap();
        legacy.write_data(&payload).unwrap();
        legacy
            .end_entry(slot1, crc, payload.len() as u64, payload.len() as u64)
            .unwrap();
        let slot2 = legacy
            .begin_entry(meta("b.bin", METHOD_DEFLATE), payload.len() as u64)
            .unwrap();
        legacy.write_data(&compressed).unwrap();
        legacy
            .end_entry(slot2, crc, payload.len() as u64, compressed.len() as u64)
            .unwrap();
        let legacy_bytes = legacy.finish().unwrap().into_inner();

        let mut fast = ZipStore::new(Cursor::new(Vec::new()), b"note").unwrap();
        fast.write_complete_entry(
            meta("a.txt", METHOD_STORE),
            crc,
            payload.len() as u64,
            &payload,
        )
        .unwrap();
        fast.write_complete_entry(
            meta("b.bin", METHOD_DEFLATE),
            crc,
            payload.len() as u64,
            &compressed,
        )
        .unwrap();
        let fast_bytes = fast.finish().unwrap().into_inner();
        assert_eq!(fast_bytes, legacy_bytes);
    }
}
