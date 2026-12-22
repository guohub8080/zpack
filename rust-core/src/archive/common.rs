//! 格式间共享的管线逻辑：排除判定、路径安全（穿越 / GBK 修复）、智能解压定根、进度报告。
//! `core/common.go` 的移植——错误文案即对外 `error_info`。
//!
//! 条目名一律是 [`GoStr`]（任意字节串）：归档里的名字可能不是合法 UTF-8，Go 原样带着走，
//! 这里也不做有损转换。

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use unicode_normalization::{IsNormalized, UnicodeNormalization as _};

use super::glob::match_glob;
use crate::contract::LogLine;
use crate::contract::gopath;
use crate::contract::gostr::GoStr;

/// 进度日志的最小间隔（过程信息，可被调用方整体忽略）
const PROGRESS_INTERVAL: Duration = Duration::from_secs(5);

/// 进度条宽度（格数）
const PROGRESS_BAR_WIDTH: usize = 30;

/// 系统垃圾文件：默认排除，不入包
const DEFAULT_EXCLUDED_NAMES: &[&str] = &[".DS_Store", "__MACOSX", "Thumbs.db", "desktop.ini"];

/// 过程日志的线程安全出口（进度条与并行解压的线程都往这里发）
pub type LogSink = Arc<dyn Fn(&LogLine) + Send + Sync>;

/// 发一行过程日志；`None` 出口 = 静默（`--quiet` 与不需要日志的调用方）
pub fn report_log(log: &super::Logger, message: impl Into<String>) {
    if let Some(log) = log {
        crate::contract::emit_log(log.as_ref(), message.into());
    }
}

/// 是否命中默认垃圾清单、`._` 前缀（macOS 资源叉）或用户排除名单。
/// `rel_path` 恒为 `/` 风格
pub fn is_excluded_path(rel_path: &[u8], is_dir: bool, exclude_items: &[String]) -> bool {
    let name = match rel_path.iter().rposition(|&byte| byte == b'/') {
        Some(slash_idx) => &rel_path[slash_idx + 1..],
        None => rel_path,
    };
    if name.starts_with(b"._") {
        return true;
    }
    if DEFAULT_EXCLUDED_NAMES
        .iter()
        .any(|default_name| default_name.as_bytes().eq_ignore_ascii_case(name))
    {
        return true;
    }
    exclude_items.iter().any(|exclude_item| {
        match_glob(
            &crate::contract::gostr::decode_lossy(rel_path),
            is_dir,
            exclude_item,
        )
    })
}

/// 防路径穿越（zip-slip / tar-slip 同源）：反斜杠归一后含绝对路径、盘符或 `..` 段一律拒绝
pub fn is_unsafe_entry_path(entry_name: &[u8]) -> bool {
    let slash_name: Vec<u8> = entry_name
        .iter()
        .copied()
        .map(|byte| if byte == b'\\' { b'/' } else { byte })
        .collect();
    if slash_name.first() == Some(&b'/') {
        return true;
    }
    slash_name.split(|&byte| byte == b'/').any(|segment| {
        segment == b".." || (segment.len() == 2 && segment[1] == b':') // Windows 盘符（C:）
    })
}

/// 条目名解码：EFS 置位按 UTF-8 原样；未置位且非有效 UTF-8 按 GBK 解码。
/// 返回 (解码后的名字, 是否做了 GBK 转换)。tar / 7z / rar 没有 EFS 位，传 `efs_set=false`
/// 走同一启发式
pub fn decode_entry_name(entry_name: &[u8], efs_set: bool) -> (GoStr, bool) {
    if efs_set || std::str::from_utf8(entry_name).is_ok() {
        return (GoStr::from_bytes(entry_name), false);
    }
    (GoStr::from_utf8(super::gbk::decode_gbk(entry_name)), true)
}

/// 条目名的反斜杠归一（`strings.ReplaceAll(name, "\\", "/")`）：zip 里常见 Windows 风格分隔符
pub fn to_slash_name(name: &GoStr) -> Vec<u8> {
    name.iter()
        .copied()
        .map(|name_byte| if name_byte == b'\\' { b'/' } else { name_byte })
        .collect()
}

/// Unicode NFC 规范化：macOS APFS/HFS+ 常产出 NFD 组合字符，统一规整为 NFC 防跨平台乱码或撞名。
/// ASCII 与已是 NFC 的合法 UTF-8 走快路径零重分配；非合法 UTF-8 字节串原样保留
pub fn normalize_nfc_bytes(raw_bytes: &[u8]) -> GoStr {
    if raw_bytes.is_ascii() {
        return GoStr::from_bytes(raw_bytes);
    }
    let Ok(text) = std::str::from_utf8(raw_bytes) else {
        return GoStr::from_bytes(raw_bytes);
    };
    if unicode_normalization::is_nfc_quick(text.chars()) == IsNormalized::Yes {
        return GoStr::from_bytes(raw_bytes);
    }
    let normalized: String = text.nfc().collect();
    GoStr::from_utf8(normalized)
}

/// 预扫重名判定键：在 Windows / macOS 这类大小写不敏感宿主文件系统上按 NFC + 小写折叠判重，
/// 防止并行解压向同一底层文件竞态写入；Linux 上保持 NFC 区分大小写
pub fn duplicate_check_key(clean_name: &GoStr) -> GoStr {
    duplicate_check_key_for(clean_name, cfg!(any(windows, target_os = "macos")))
}

/// [`duplicate_check_key`] 的可测内核：按指定大小写敏感度生成重名键
pub fn duplicate_check_key_for(clean_name: &GoStr, case_insensitive: bool) -> GoStr {
    let nfc_name = normalize_nfc_bytes(clean_name.as_bytes());
    if !case_insensitive {
        return nfc_name;
    }
    match nfc_name.as_str() {
        Some(text) => GoStr::from_utf8(text.to_lowercase()),
        None => GoStr::from_bytes(
            nfc_name
                .as_bytes()
                .iter()
                .map(u8::to_ascii_lowercase)
                .collect::<Vec<u8>>(),
        ),
    }
}

/// 条目名解码后的归一（反斜杠归一 + Clean + NFC 规范化）；根占位条目（`.`）返回空串
pub fn clean_entry_name(decoded_name: &GoStr) -> GoStr {
    let cleaned = gopath::clean_bytes(&to_slash_name(decoded_name));
    if cleaned == b"." {
        GoStr::default()
    } else {
        normalize_nfc_bytes(&cleaned)
    }
}

/// 预扫后的归档条目（格式中立：zip / tar 解压共用智能解压判定）
#[derive(Clone, Debug)]
pub struct ScannedEntry {
    pub clean_name: GoStr,
    pub is_dir_entry: bool,
}

/// 智能解压判定（unar 语义）：全部条目共享同一顶层目录名 → 返回该名字（单根，解到
/// 当前目录恰好只出现一个新目录）；根上有散装文件或多个根 → 返回空串（调用方应包一层
/// 根目录防散落）
pub fn single_root_name(entries: &[ScannedEntry]) -> GoStr {
    let mut single_root: &[u8] = b"";
    let mut has_entry = false;
    for entry in entries {
        if entry.clean_name.is_empty() {
            continue;
        }
        // 顶层段 = 首个 `/` 之前的部分（Go 的 strings.Cut）
        let (first_segment, rest) = match entry.clean_name.iter().position(|&byte| byte == b'/') {
            Some(slash_pos) => (
                &entry.clean_name[..slash_pos],
                Some(&entry.clean_name[slash_pos + 1..]),
            ),
            None => (entry.clean_name.as_bytes(), None),
        };
        if !entry.is_dir_entry && rest.is_none() {
            return GoStr::default(); // 根上有散装文件：解开会散落一地
        }
        if single_root.is_empty() {
            single_root = first_segment;
        } else if single_root != first_segment {
            return GoStr::default();
        }
        has_entry = true;
    }
    if !has_entry {
        return GoStr::default();
    }
    GoStr::from_bytes(single_root)
}

/// 智能解压定根（zip / tar 共用）：显式目录直接用；单根归档落当前目录（条目自带根目录）；
/// 散装归档包一层以归档基名命名的根目录（防解压散落一地）
pub fn resolve_target_root(
    output_dir_path: &str,
    archive_path: &str,
    entries: &[ScannedEntry],
) -> Result<String, String> {
    if !output_dir_path.is_empty() {
        return Ok(output_dir_path.to_string());
    }
    let current_dir = gopath::current_dir_go()
        .map_err(|cwd_err| format!("获取当前目录失败: {}", gopath::go_io_error_text(&cwd_err)))?;
    if !single_root_name(entries).is_empty() {
        return Ok(current_dir);
    }
    let base_name = gopath::base(&super::source::strip_split_suffix(archive_path));
    Ok(gopath::join(&[
        &current_dir,
        &super::format::archive_base_name(&base_name),
    ]))
}

/// 智能解压定根 + 建目录，返回绝对路径
pub fn prepare_extract_root(
    output_dir_path: &str,
    display_path: &str,
    root_entries: &[ScannedEntry],
) -> Result<String, String> {
    let target_root = resolve_target_root(output_dir_path, display_path, root_entries)?;
    let absolute_target_root = gopath::abs(&target_root).unwrap_or(target_root);
    super::writeout::ensure_directory(std::ffi::OsStr::new(absolute_target_root.as_str()))
        .map_err(|mkdir_err| format!("创建输出目录失败: {mkdir_err}"))?;
    Ok(absolute_target_root)
}

/// 并行管线进度计数（工作线程原子更新，报告线程周期经日志出口输出）。
/// 压缩侧跟踪输入字节（读盘量）、解压侧跟踪输出字节（写盘量）——速度与剩余时间据此计算
pub struct ProgressReporter {
    done_files: AtomicI64,
    done_bytes: AtomicI64,
    total_files: i64,
    /// 总字节（压缩 = 输入总量；解压 = 输出总量；0 = 不展示百分比）
    total_bytes: i64,
    /// 压缩侧：总输入字节（源文件大小之和，用于输入进度）
    input_bytes: AtomicI64,
    /// `None` = 静默（库形态调用方不需要日志）
    log: Option<LogSink>,
    start_time: Instant,
}

impl ProgressReporter {
    pub fn new(total_files: i64, total_bytes: i64, log: Option<LogSink>) -> Arc<Self> {
        Arc::new(ProgressReporter {
            done_files: AtomicI64::new(0),
            done_bytes: AtomicI64::new(0),
            total_files,
            total_bytes,
            input_bytes: AtomicI64::new(0),
            log,
            start_time: Instant::now(),
        })
    }

    /// 压缩侧设定总输入字节
    pub fn set_input_bytes(&self, total: i64) {
        self.input_bytes.store(total, Ordering::SeqCst);
    }

    pub fn add_done_file(&self) {
        self.done_files.fetch_add(1, Ordering::SeqCst);
    }

    pub fn add_done_bytes(&self, count: i64) {
        self.done_bytes.fetch_add(count, Ordering::SeqCst);
    }

    pub fn done_files(&self) -> i64 {
        self.done_files.load(Ordering::SeqCst)
    }

    pub fn done_bytes(&self) -> i64 {
        self.done_bytes.load(Ordering::SeqCst)
    }

    /// 起一个周期进度报告线程；停止器 `stop()`（或离开作用域）即停
    pub fn start(self: &Arc<Self>, label: &str) -> ProgressStopper {
        let (stop_sender, stop_receiver) = mpsc::channel::<()>();
        let reporter = Arc::clone(self);
        let label = label.to_string();
        let handle = std::thread::spawn(move || {
            let mut next_tick = Instant::now() + PROGRESS_INTERVAL;
            loop {
                match stop_receiver
                    .recv_timeout(next_tick.saturating_duration_since(Instant::now()))
                {
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        reporter.tick(&label);
                        next_tick += PROGRESS_INTERVAL;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) | Ok(()) => return,
                }
            }
        });
        ProgressStopper {
            stop_sender: Some(stop_sender),
            handle: Some(handle),
        }
    }

    fn tick(&self, label: &str) {
        let Some(log) = &self.log else {
            return;
        };
        let done_files = self.done_files();
        let done_bytes = self.done_bytes();
        let elapsed = self.start_time.elapsed().as_secs_f64();
        let speed = done_bytes as f64 / elapsed;

        // 有总量 → 进度条模式；压缩侧总字节为 0 时用输入字节算百分比
        let input_bytes = self.input_bytes.load(Ordering::SeqCst);
        let total_for_percent = if self.total_bytes == 0 && input_bytes > 0 {
            input_bytes
        } else {
            self.total_bytes
        };
        let message = if total_for_percent > 0 {
            let percent = (done_bytes as f64 / total_for_percent as f64 * 100.0).min(100.0);
            let bar = render_progress_bar(percent / 100.0, PROGRESS_BAR_WIDTH);
            if speed > 0.0 && percent < 100.0 {
                let remaining_secs = (total_for_percent - done_bytes) as f64 / speed;
                format!(
                    "{label} {bar} {percent:.1}% | {}/{} | {}/s | {}/{} 文件 | 剩余 {}",
                    format_bytes(done_bytes),
                    format_bytes(total_for_percent),
                    format_bytes(speed as i64),
                    done_files,
                    self.total_files,
                    format_duration_secs(remaining_secs)
                )
            } else {
                format!(
                    "{label} {bar} {percent:.1}% | {}/{} | {}/{} 文件",
                    format_bytes(done_bytes),
                    format_bytes(total_for_percent),
                    done_files,
                    self.total_files
                )
            }
        } else {
            // 无总量 → 简单计数
            format!(
                "{label}: {}/{} 个文件，已处理 {}",
                done_files,
                self.total_files,
                format_bytes(done_bytes)
            )
        };
        log(&LogLine {
            time: chrono::Local::now(),
            message,
        });
    }
}

/// 进度报告线程的停止器：显式 `stop()`，或离开作用域时自动停
pub struct ProgressStopper {
    stop_sender: Option<mpsc::Sender<()>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ProgressStopper {
    pub fn stop(&mut self) {
        self.stop_sender.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ProgressStopper {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 生成 Unicode 进度条
pub(crate) fn render_progress_bar(percent: f64, width: usize) -> String {
    let filled = (percent * width as f64) as usize;
    let mut bar = "█".repeat(filled);
    bar.extend(std::iter::repeat_n('░', width - filled));
    bar
}

/// 人类可读字节：整数位带一位小数（GB / MB / KB），以下原样字节数
pub fn format_bytes(bytes: i64) -> String {
    const GIGABYTE: i64 = 1 << 30;
    const MEGABYTE: i64 = 1 << 20;
    const KILOBYTE: i64 = 1 << 10;

    if bytes >= GIGABYTE {
        format!("{:.1}GB", bytes as f64 / GIGABYTE as f64)
    } else if bytes >= MEGABYTE {
        format!("{:.1}MB", bytes as f64 / MEGABYTE as f64)
    } else if bytes >= KILOBYTE {
        format!("{:.1}KB", bytes as f64 / KILOBYTE as f64)
    } else {
        format!("{bytes}B")
    }
}

/// 人类可读时长（秒数计）
pub fn format_duration_secs(secs: f64) -> String {
    let total = secs as i64;
    if total < 60 {
        return format!("{total}秒");
    }
    if total < 3600 {
        return format!("{}分{}秒", total / 60, total % 60);
    }
    format!("{}小时{}分", total / 3600, (total % 3600) / 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 默认排除与 glob 排除
    #[test]
    fn exclusion_rules() {
        assert!(is_excluded_path(b"a/.DS_Store", false, &[]));
        assert!(is_excluded_path(b"._cover.jpg", false, &[]));
        assert!(!is_excluded_path(b"keep.txt", false, &[]));
        // 不带 `/` 的模式只匹配名字本身；要排整个目录得写 `dir/*` 或 `dir/**`
        assert!(!is_excluded_path(
            b"node_modules/lib.js",
            false,
            &["node_modules".to_string()]
        ));
        assert!(is_excluded_path(
            b"node_modules/lib.js",
            false,
            &["node_modules/*".to_string()]
        ));
        assert!(is_excluded_path(
            b"node_modules/deep/lib.js",
            false,
            &["node_modules/**".to_string()]
        ));
        assert!(!is_excluded_path(
            b"src/main.go",
            false,
            &["node_modules/**".to_string()]
        ));
    }

    /// 路径穿越的各种写法
    #[test]
    fn unsafe_paths() {
        for name in [
            "../evil",
            "a/../../evil",
            "/etc/passwd",
            "C:/win",
            "C:",
            "a\\..\\b",
            "..",
            "a/C:",
            "\\\\srv\\share",
        ] {
            assert!(is_unsafe_entry_path(name.as_bytes()), "{name} 应判不安全");
        }
        // `C:x`（三个字符）不是盘符段——Windows 把它当普通名字，建文件时由系统报错
        for name in ["a/b.txt", "..hidden", "a..b", "dir/", "a/b..c/d", "a/C:x"] {
            assert!(!is_unsafe_entry_path(name.as_bytes()), "{name} 应判安全");
        }
    }

    /// EFS / UTF-8 / GBK 三种条目名
    #[test]
    fn entry_name_decoding() {
        assert_eq!(
            decode_entry_name("中.txt".as_bytes(), false),
            (GoStr::from("中.txt"), false)
        );
        assert_eq!(
            decode_entry_name(&[0xd6, 0xd0, 0x2e, 0x74, 0x78, 0x74], false),
            (GoStr::from("中.txt"), true)
        );
        // EFS 置位但字节非法：原样保留（不修）
        let (raw, converted) = decode_entry_name(&[0xff], true);
        assert_eq!((raw.as_bytes().to_vec(), converted), (vec![0xff], false));
    }

    /// 反斜杠归一 + Clean；根占位条目返回空
    #[test]
    fn entry_name_normalization() {
        assert_eq!(
            clean_entry_name(&GoStr::from("a\\b\\c.txt")).as_str(),
            Some("a/b/c.txt")
        );
        assert_eq!(
            clean_entry_name(&GoStr::from("dir//./x/..")).as_str(),
            Some("dir")
        );
        assert!(clean_entry_name(&GoStr::from(".")).is_empty());
        assert!(clean_entry_name(&GoStr::from("./")).is_empty());
    }

    /// 单根 / 散装 / 空
    #[test]
    fn smart_root_detection() {
        let entries = |items: &[(&str, bool)]| {
            items
                .iter()
                .map(|(name, is_dir)| ScannedEntry {
                    clean_name: GoStr::from(*name),
                    is_dir_entry: *is_dir,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            single_root_name(&entries(&[("root/a.txt", false), ("root/sub", true)])).as_str(),
            Some("root")
        );
        assert!(single_root_name(&entries(&[("a.txt", false), ("b.txt", false)])).is_empty());
        assert!(
            single_root_name(&entries(&[("root/a.txt", false), ("other/b.txt", false)])).is_empty()
        );
        assert!(single_root_name(&entries(&[("", false)])).is_empty());
        assert!(single_root_name(&[]).is_empty());
        // 首段是非法 UTF-8 也照常判定
        let raw_root = [ScannedEntry {
            clean_name: GoStr::from_bytes(vec![0xff, b'/', b'a']),
            is_dir_entry: false,
        }];
        assert_eq!(single_root_name(&raw_root).as_bytes(), &[0xff]);
    }

    /// 人类可读字节与时长（进度条文案）
    #[test]
    fn human_formats() {
        assert_eq!(format_bytes(999), "999B");
        assert_eq!(format_bytes(1024), "1.0KB");
        assert_eq!(format_bytes(1 << 20), "1.0MB");
        assert_eq!(format_bytes(3 * (1 << 30)), "3.0GB");
        assert_eq!(format_bytes(1_572_864), "1.5MB");
        assert_eq!(format_bytes(1536), "1.5KB");
        assert_eq!(format_bytes(-5), "-5B");
        assert_eq!(format_duration_secs(59.9), "59秒");
        assert_eq!(format_duration_secs(83.0), "1分23秒");
        assert_eq!(format_duration_secs(3661.0), "1小时1分");
        assert_eq!(format_duration_secs(-3.7), "-3秒");
        assert_eq!(render_progress_bar(0.5, 10), "█████░░░░░");
        assert_eq!(
            render_progress_bar(0.25, 30)
                .chars()
                .filter(|&c| c == '█')
                .count(),
            7
        );
    }

    /// 系统垃圾排除不区分大小写（Windows 常见 thumbs.db / Desktop.ini）
    #[test]
    fn default_exclusions_are_case_insensitive() {
        for junk in [
            b"thumbs.db".as_slice(),
            b"dir/THUMBS.DB".as_slice(),
            b"Desktop.ini".as_slice(),
            b"sub/DESKTOP.INI".as_slice(),
            b".ds_store".as_slice(),
            b"__macosx".as_slice(),
            b"a/__MACOSX".as_slice(),
        ] {
            assert!(
                is_excluded_path(junk, false, &[]),
                "{} 应命中默认垃圾排除",
                String::from_utf8_lossy(junk)
            );
        }
    }

    /// macOS NFD → NFC 规范化 + 大小写不敏感冲突键
    #[test]
    fn nfc_normalization_and_case_insensitive_duplicate_keys() {
        // 拉丁重音 `cafe\u{0301}`（NFD）→ `caf\u{00e9}`（NFC）
        let nfd = GoStr::from("dir/cafe\u{0301}.txt");
        let nfc = GoStr::from("dir/caf\u{00e9}.txt");
        assert_ne!(nfd.as_bytes(), nfc.as_bytes());
        assert_eq!(clean_entry_name(&nfd), nfc);
        // 韩文 Hangul NFD (`\u{1112}\u{1161}\u{11ab}`) → NFC (`한`)
        let hangul_nfd = GoStr::from("\u{1112}\u{1161}\u{11ab}.txt");
        assert_eq!(clean_entry_name(&hangul_nfd), GoStr::from("한.txt"));
        // 非法 UTF-8 字节原样保留不丢失
        let invalid = GoStr::from_bytes(vec![0xff, b'/', b'a']);
        assert_eq!(normalize_nfc_bytes(invalid.as_bytes()), invalid);

        // 大小写不敏感键：README.md 与 readme.md、NFD 与 NFC 均折叠为同一键
        assert_eq!(
            duplicate_check_key_for(&GoStr::from("README.md"), true),
            duplicate_check_key_for(&GoStr::from("readme.md"), true)
        );
        assert_eq!(
            duplicate_check_key_for(&nfd, false),
            duplicate_check_key_for(&nfc, false)
        );
        // Linux 大小写敏感键：README.md 与 readme.md 保持区分
        assert_ne!(
            duplicate_check_key_for(&GoStr::from("README.md"), false),
            duplicate_check_key_for(&GoStr::from("readme.md"), false)
        );
    }
}
