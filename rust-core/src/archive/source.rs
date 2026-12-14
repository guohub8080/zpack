//! 归档源：普通文件，或 .001 顺序分卷拼接成的一个逻辑单文件。提取器只见源、不见文件布局
//! ——zip 这类随机访问读取器要定点读，tar 这类顺序流每遍要一条从头开始的读流。
//!
//! 这是 `core/format.go` 的 `archiveSource` 与 `core/split.go` 的 `joinedSegments` 的移植；
//! 错误文案（`无法读取归档: open …`、`分卷首卷不存在: …`）即对外 `error_info`。

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

use super::stream::StreamFailure;
use crate::contract::gopath;

/// 顺序分卷的首卷后缀（base.001 起，逐段递增到缺号为止）
const SPLIT_FIRST_SUFFIX: &str = ".001";

/// 归档源：普通文件或分卷拼接流
pub struct ArchiveSource {
    /// 报错与命名用的路径（分卷时是首卷路径）
    pub display_path: String,
    backing: Backing,
}

enum Backing {
    File(File),
    Joined(JoinedSegments),
}

impl ArchiveSource {
    /// 打开普通文件为归档源
    pub fn open_file(archive_path: &str) -> Result<Self, String> {
        let backing_file =
            open_path(archive_path).map_err(|open_err| format!("无法读取归档: {open_err}"))?;
        Ok(ArchiveSource {
            display_path: archive_path.to_string(),
            backing: Backing::File(backing_file),
        })
    }

    /// 打开解压源：路径是顺序分卷首卷（base.001）→ 各段拼接为逻辑单文件；否则按普通文件打开
    pub fn open_extract_source(archive_path: &str) -> Result<Self, String> {
        if is_split_first_path(archive_path) {
            let joined = JoinedSegments::discover(archive_path)?;
            return Ok(ArchiveSource {
                display_path: archive_path.to_string(),
                backing: Backing::Joined(joined),
            });
        }
        Self::open_file(archive_path)
    }

    /// 再开一条覆盖同一份字节的源（嗅探内层、tar 的预扫与解出两遍、并行解压的工作线程
    /// 各要一份互不干扰的读位置）
    pub fn open_stream(&self) -> Result<Self, String> {
        if self.is_joined() {
            return ArchiveSource::open_extract_source(&self.display_path);
        }
        ArchiveSource::open_file(&self.display_path)
    }

    /// 是否分卷拼接源
    pub fn is_joined(&self) -> bool {
        matches!(self.backing, Backing::Joined(_))
    }

    /// 源总大小（分卷 = 各段之和）
    pub fn size(&self) -> u64 {
        match &self.backing {
            Backing::Joined(joined) => joined.total_size,
            Backing::File(file) => file.metadata().map(|info| info.len()).unwrap_or(0),
        }
    }

    /// 定点读（嗅探用）：返回读到的字节数，到源尾为止
    pub fn read_at(&mut self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        match &mut self.backing {
            Backing::Joined(joined) => joined.read_at(buf, offset),
            Backing::File(file) => {
                file.seek(SeekFrom::Start(offset))?;
                read_fill(file, buf)
            }
        }
    }
}

impl Read for ArchiveSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.backing {
            Backing::File(file) => file.read(buf),
            Backing::Joined(joined) => joined.read(buf),
        }
    }
}

impl Seek for ArchiveSource {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        match &mut self.backing {
            Backing::File(file) => file.seek(position),
            Backing::Joined(joined) => joined.seek(position),
        }
    }
}

/// 路径是否像顺序分卷首卷（base.001，大小写不敏感）
pub fn is_split_first_path(archive_path: &str) -> bool {
    gopath::base(archive_path)
        .to_lowercase()
        .ends_with(SPLIT_FIRST_SUFFIX)
}

/// 名字若以 .001 结尾则剥掉（分卷命名归一到内层名，供输出文件 / 包层根目录命名）
pub fn strip_split_suffix(name: &str) -> String {
    if is_split_first_path(name) {
        return name[..name.len() - SPLIT_FIRST_SUFFIX.len()].to_string();
    }
    name.to_string()
}

/// 去掉 .001 后缀得到分卷基名
fn trim_split_suffix(archive_path: &str) -> &str {
    &archive_path[..archive_path.len() - SPLIT_FIRST_SUFFIX.len()]
}

/// 打开文件；失败文案对齐 Go 的 `fs.PathError`（`open <路径>: <原因>`）
pub fn open_path(path: &str) -> Result<File, String> {
    File::open(path).map_err(|open_err| gopath::go_path_error("open", path, &open_err))
}

/// 尽量读满缓冲（`io.ReadFull` 的宽松版：读多少算多少，EOF 不算错）
pub fn read_fill(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        match reader.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(count) => total += count,
            Err(read_err) if read_err.kind() == io::ErrorKind::Interrupted => {}
            Err(read_err) => {
                return if total == 0 { Err(read_err) } else { Ok(total) };
            }
        }
    }
    Ok(total)
}

/// 按偏移读满一段：读到源尾还不满即 `unexpected EOF`（与 `io.ReadFull` / `io.ReadAt` 的口径相同）
pub fn read_exact_at(source: &mut ArchiveSource, buf: &mut [u8], offset: u64) -> io::Result<()> {
    let mut filled = 0usize;
    while filled < buf.len() {
        let read_len = source.read_at(&mut buf[filled..], offset + filled as u64)?;
        if read_len == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "unexpected EOF",
            ));
        }
        filled += read_len;
    }
    Ok(())
}

/// 区段读流：把归档里的一串（偏移, 长度）区段首尾相接当成一条流，读满声明的总长为止。
/// 区段按声明读不满（归档先到尾）、或者区段都读完了还不够总长，都算归档不完整——
/// 不报这一下的话，截短的归档会静默解出短文件。ar / asar / iso 的文件数据都走它
pub struct RangesReader {
    source: ArchiveSource,
    ranges: Vec<(u64, u64)>,
    /// 声明的总长（区段长度之和可以大于它：末尾的填充不读）
    total_len: u64,
    range_idx: usize,
    range_position: u64,
    delivered: u64,
    /// 归档不完整时的文案
    truncated_detail: &'static str,
}

impl RangesReader {
    /// `ranges` 是各段在归档里的（偏移, 长度）；空段读的时候跳过
    pub fn new(
        source: ArchiveSource,
        ranges: Vec<(u64, u64)>,
        total_len: u64,
        truncated_detail: &'static str,
    ) -> Self {
        RangesReader {
            source,
            ranges,
            total_len,
            range_idx: 0,
            range_position: 0,
            delivered: 0,
            truncated_detail,
        }
    }

    fn truncated(&self) -> io::Error {
        io::Error::other(StreamFailure {
            text: self.truncated_detail.to_string(),
        })
    }
}

impl Read for RangesReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.delivered >= self.total_len || buf.is_empty() {
            return Ok(0);
        }
        while let Some(&(range_offset, range_len)) = self.ranges.get(self.range_idx) {
            if self.range_position >= range_len {
                self.range_idx += 1;
                self.range_position = 0;
                continue;
            }
            // 一次读不越过本区段的尾（区段之后是别的数据），也不越过声明的总长
            let remaining = (range_len - self.range_position).min(self.total_len - self.delivered);
            let capped_len = buf.len().min(remaining as usize);
            let read_len = self
                .source
                .read_at(&mut buf[..capped_len], range_offset + self.range_position)?;
            self.range_position += read_len as u64;
            self.delivered += read_len as u64;
            // 读到源尾还不满：归档在区段中间被截了
            return if read_len < capped_len {
                Err(self.truncated())
            } else {
                Ok(read_len)
            };
        }
        Err(self.truncated())
    }
}

/// 顺序分卷拼接视图：多段文件的逻辑单文件（随机访问 + 顺序流 + 总大小）
struct JoinedSegments {
    segment_paths: Vec<String>,
    segment_sizes: Vec<u64>,
    /// 每段在逻辑流中的起始偏移（0 起）
    offsets: Vec<u64>,
    total_size: u64,
    /// 各段的打开句柄（首次读到才打开，之后复用）
    handles: Vec<Option<File>>,
    /// 顺序流的当前位置
    position: u64,
}

impl JoinedSegments {
    /// 从首卷路径逐段探测 .001/.002/.003… 直到缺号；只含首卷本身也成立
    /// （单段的 .001 可能是独立切分产物，内层识别交给后续魔数嗅探）
    fn discover(first_volume_path: &str) -> Result<Self, String> {
        let base = trim_split_suffix(first_volume_path);
        let mut segment_paths = Vec::new();
        for volume_idx in 1.. {
            let volume_name = format!("{base}.{volume_idx:03}");
            match std::fs::metadata(&volume_name) {
                Err(_) => break, // 缺号即终止（允许只有 .001 一段）
                Ok(info) if info.is_dir() => {
                    return Err(format!("分卷段是目录而非文件: {volume_name}"));
                }
                Ok(_) => segment_paths.push(volume_name),
            }
        }
        if segment_paths.is_empty() {
            return Err(format!("分卷首卷不存在: {first_volume_path}"));
        }
        let mut segments = JoinedSegments {
            segment_paths,
            segment_sizes: Vec::new(),
            offsets: Vec::new(),
            total_size: 0,
            handles: Vec::new(),
            position: 0,
        };
        for segment_path in &segments.segment_paths {
            let info = std::fs::metadata(segment_path).map_err(|stat_err| {
                format!(
                    "无法读取分卷段: {}",
                    gopath::go_path_error("stat", segment_path, &stat_err)
                )
            })?;
            segments.offsets.push(segments.total_size);
            segments.segment_sizes.push(info.len());
            segments.total_size += info.len();
            segments.handles.push(None);
        }
        Ok(segments)
    }

    /// 偏移落在哪一段（段数小，线性查找够用）
    fn locate_segment(&self, offset: u64) -> Option<usize> {
        (0..self.offsets.len())
            .rev()
            .find(|&segment_idx| offset >= self.offsets[segment_idx])
    }

    fn segment_file(&mut self, segment_idx: usize) -> io::Result<&mut File> {
        if self.handles[segment_idx].is_none() {
            let opened = open_path(&self.segment_paths[segment_idx]).map_err(io::Error::other)?;
            self.handles[segment_idx] = Some(opened);
        }
        Ok(self.handles[segment_idx].as_mut().expect("上面刚放进句柄"))
    }

    /// 逻辑流定点读：定位偏移所在段后转发（可能跨段拼接）
    fn read_at(&mut self, buf: &mut [u8], mut offset: u64) -> io::Result<usize> {
        if offset >= self.total_size {
            return Ok(0);
        }
        let mut total_read = 0;
        while total_read < buf.len() {
            let segment_idx = self
                .locate_segment(offset)
                .expect("偏移在总长内必落在某一段");
            let in_segment_offset = offset - self.offsets[segment_idx];
            let remaining_in_segment = self.segment_sizes[segment_idx] - in_segment_offset;
            let chunk_end =
                total_read + (remaining_in_segment as usize).min(buf.len() - total_read);
            let segment_file = self.segment_file(segment_idx)?;
            segment_file.seek(SeekFrom::Start(in_segment_offset))?;
            let read_len = read_fill(segment_file, &mut buf[total_read..chunk_end])?;
            total_read += read_len;
            offset += read_len as u64;
            if read_len == 0 {
                break;
            }
        }
        Ok(total_read)
    }
}

impl Read for JoinedSegments {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read_len = self.read_at(buf, self.position)?;
        self.position += read_len as u64;
        Ok(read_len)
    }
}

impl Seek for JoinedSegments {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let target = match position {
            SeekFrom::Start(offset) => offset as i64,
            SeekFrom::Current(delta) => self.position as i64 + delta,
            SeekFrom::End(delta) => self.total_size as i64 + delta,
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before the start of the archive",
            ));
        }
        self.position = target as u64;
        Ok(self.position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("zpack-source-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    /// 分卷拼接：随机访问跨段读、顺序流续段、缺号即止
    #[test]
    fn joined_segments_read() {
        let dir = temp_dir("split");
        std::fs::write(dir.join("book.001"), b"abcde").unwrap();
        std::fs::write(dir.join("book.002"), b"fgh").unwrap();
        std::fs::write(dir.join("book.004"), b"zzzz").unwrap(); // 缺号之后的段不认
        let first = dir.join("book.001").to_string_lossy().into_owned();
        let mut source = ArchiveSource::open_extract_source(&first).unwrap();
        assert!(source.is_joined());
        assert_eq!(source.size(), 8);

        let mut probe = [0u8; 5];
        assert_eq!(source.read_at(&mut probe, 3).unwrap(), 5);
        assert_eq!(&probe, b"defgh");
        assert_eq!(source.read_at(&mut probe, 6).unwrap(), 2);
        assert_eq!(&probe[..2], b"gh");
        assert_eq!(source.read_at(&mut probe, 8).unwrap(), 0);

        source.seek(SeekFrom::Start(0)).unwrap();
        let mut collected = Vec::new();
        source.read_to_end(&mut collected).unwrap();
        assert_eq!(collected, b"abcdefgh");

        assert_eq!(
            ArchiveSource::open_extract_source(&dir.join("none.001").to_string_lossy())
                .err()
                .unwrap(),
            format!("分卷首卷不存在: {}", dir.join("none.001").to_string_lossy())
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 区段读流：多段首尾相接、不越过声明的总长；归档在区段中间被截、区段凑不够总长都报不完整
    #[test]
    fn ranges_reader_joins_and_detects_truncation() {
        let dir = temp_dir("ranges");
        let path = dir.join("a.bin");
        std::fs::write(&path, b"0123456789abcdef").unwrap();
        let path_text = path.to_string_lossy().into_owned();
        let open = |ranges: Vec<(u64, u64)>, total_len: u64| {
            let source = ArchiveSource::open_file(&path_text).unwrap();
            RangesReader::new(source, ranges, total_len, "测试归档不完整")
        };

        let mut collected = Vec::new();
        open(vec![(1, 3), (5, 2), (14, 2)], 7)
            .read_to_end(&mut collected)
            .unwrap();
        assert_eq!(collected, b"12356ef");
        // 中间夹着空段；区段比声明的总长长时只读到总长（末尾的填充不读）
        let mut collected = Vec::new();
        open(vec![(2, 6), (9, 0), (9, 2)], 7)
            .read_to_end(&mut collected)
            .unwrap();
        assert_eq!(collected, b"2345679");
        // 区段伸出归档尾（归档在区段中间被截）
        let io_err = open(vec![(10, 10)], 10)
            .read_to_end(&mut collected)
            .unwrap_err();
        assert_eq!(
            super::super::stream::described_failure(&io_err).as_deref(),
            Some("测试归档不完整")
        );
        // 区段都读完了还不够总长
        let io_err = open(vec![(10, 6)], 8)
            .read_to_end(&mut collected)
            .unwrap_err();
        assert_eq!(
            super::super::stream::described_failure(&io_err).as_deref(),
            Some("测试归档不完整")
        );
        // 空文件
        let mut collected = Vec::new();
        open(vec![], 0).read_to_end(&mut collected).unwrap();
        assert!(collected.is_empty());

        // 按偏移读满
        let mut source = ArchiveSource::open_file(&path_text).unwrap();
        let mut probe = [0u8; 4];
        read_exact_at(&mut source, &mut probe, 12).unwrap();
        assert_eq!(&probe, b"cdef");
        let io_err = read_exact_at(&mut source, &mut probe, 14).unwrap_err();
        assert_eq!(io_err.kind(), io::ErrorKind::UnexpectedEof);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 普通文件的定点读、回绕与打开失败的文案
    #[test]
    fn file_source_read_at_and_errors() {
        let dir = temp_dir("file");
        let path = dir.join("a.bin");
        std::fs::write(&path, b"hello").unwrap();
        let path_text = path.to_string_lossy().into_owned();
        let mut source = ArchiveSource::open_file(&path_text).unwrap();
        assert_eq!(source.size(), 5);
        let mut probe = [0u8; 8];
        assert_eq!(source.read_at(&mut probe, 1).unwrap(), 4);
        assert_eq!(&probe[..4], b"ello");
        source.seek(SeekFrom::Start(0)).unwrap();
        let mut collected = Vec::new();
        source.read_to_end(&mut collected).unwrap();
        assert_eq!(collected, b"hello");

        let missing = dir.join("missing.zip").to_string_lossy().into_owned();
        assert_eq!(
            ArchiveSource::open_file(&missing).err().unwrap(),
            format!("无法读取归档: open {missing}: no such file or directory")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
