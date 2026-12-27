//! CLI 命令分派层：纯逻辑命令（skill / json / base64 / hash / crypto）、
//! 归档家族（compress / extract / list / test / info / convert / bench）、图片家族（image）、`zpack ffmpeg` 透传、
//! 媒体 / 音频 / office 与刻录（burn）。
//! 另有两个不在帮助里的内部命令 `__ffmpeg` / `__ffprobe`（媒体引擎起子进程用），见 `run_internal_tool`。
//!
//! 各命令面共用的小件（旗标取值、临时目录）也放在这里。

pub mod archivecmd;
pub mod audiocmd;
pub mod base64;
pub mod benchcmd;
pub mod burncmd;
pub mod compresscmd;
pub mod convertcmd;
pub mod crypto;
pub mod ebookcmd;
pub mod ffmpegcmd;
pub mod filecmd;
pub mod hash;
pub mod imagecmd;
pub mod json;
pub mod mediacmd;
pub mod mediaextras;
pub mod officecmd;
pub mod pdfcmd;
pub mod renamecmd;
pub mod skill;
pub mod suggestcmd;
#[cfg(test)]
mod testutil;

use std::path::PathBuf;

use crate::contract::Hooks;
use crate::contract::Outcome;
use crate::contract::args;
use crate::contract::gopath;
use crate::contract::gotext;
use rand::RngExt as _;

/// 临时目录的权限位（受 umask 约束）
const TEMP_DIR_MODE: u32 = 0o755;

/// `os.MkdirTemp` 最多尝试的次数
const TEMP_DIR_ATTEMPTS: u32 = 10_000;

/// 内部命令的出口（`zpack __ffmpeg …` / `zpack __ffprobe …`：媒体引擎起子进程时用，原生语义照旧）。
/// 不是内部命令返回 None——它们不进命令目录，所以不走 `dispatch`
pub fn run_internal_tool(argv: &[String]) -> Option<Outcome> {
    ffmpegcmd::run_internal_tool(argv)
}

/// 按命令路径分派
pub fn dispatch(command_path: &str, command_args: &[String], hooks: &mut Hooks) -> Outcome {
    match command_path {
        "json" => json::run(command_args, hooks),
        "skill" => skill::run(command_args),
        "base64" => base64::run(command_args, hooks),
        "hash" => hash::run(command_args),
        "crypto" => crypto::run(command_args, hooks),
        "compress" => compresscmd::run_compress(command_args, hooks),
        "convert" => convertcmd::run_convert(command_args, hooks),
        "bench" => benchcmd::run_bench(command_args, hooks),
        "extract" => archivecmd::run_extract(command_args, hooks),
        "list" => archivecmd::run_list(command_args),
        "test" => archivecmd::run_test(command_args),
        "info" => archivecmd::run_info(command_args),
        "image" => imagecmd::run_image(command_args, hooks),
        "pdf" => pdfcmd::run_pdf(command_args, hooks),
        "media" => mediacmd::run_media(command_args, hooks),
        "audio" => audiocmd::run_audio(command_args, hooks),
        "ffmpeg" => ffmpegcmd::run_ffmpeg(command_args),
        "office" => officecmd::run_office(command_args, hooks),
        "burn" => burncmd::run_burn(command_args, hooks),
        "ebook" => ebookcmd::run_ebook(command_args, hooks),
        "rename" => renamecmd::run_rename(command_args, hooks),
        "font" => officecmd::run_font(command_args),
        "subtitle" => mediacmd::run_subtitle_convert(command_args),
        "qr" => imagecmd::run_qr(command_args),
        "suggest" => suggestcmd::run_suggest(command_args),
        // 命令目录里有的命令上面都有；这条只挡「目录里加了、实现忘了写」
        _ => Outcome::error(format!("这个命令还没有 Rust 实现：{command_path}")),
    }
}

/// `strings.TrimSpace` 的文本版（去首尾 Unicode 空白）
pub(crate) fn trim_space(text: &str) -> String {
    String::from_utf8_lossy(gotext::trim_space(text.as_bytes())).into_owned()
}

/// 取 `flag_idx` 后面的旗标值；没有就按 `missing_text` 报错
pub(crate) fn require_flag_value(
    command_args: &[String],
    flag_idx: usize,
    missing_text: &str,
) -> Result<String, Outcome> {
    command_args
        .get(flag_idx + 1)
        .cloned()
        .ok_or_else(|| Outcome::error(missing_text))
}

/// `--temp-dir` 的统一处理：去首尾空白，空串 = 系统默认；非空则建出目录
pub(crate) fn apply_temp_dir_flag(command_args: &[String]) -> Result<(), Outcome> {
    let Some(temp_dir_text) = args::flag_value(command_args, "--temp-dir") else {
        return Ok(());
    };
    prepare_temp_dir(&temp_dir_text)
}

/// 落实 `--temp-dir`：去首尾空白，空串 = 系统默认；非空则保证目录存在
pub(crate) fn prepare_temp_dir(temp_dir: &str) -> Result<(), Outcome> {
    let trimmed = trim_space(temp_dir);
    if trimmed.is_empty() {
        return Ok(());
    }
    gopath::mkdir_all(&trimmed, TEMP_DIR_MODE)
        .map_err(|mkdir_err| Outcome::error(format!("无法创建临时目录: {mkdir_err}")))
}

/// CPU 核数（`runtime.NumCPU`；取不到按 1 算）——各命令缺省并行度的基数
pub(crate) fn cpu_count() -> usize {
    std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
}

/// 用完即删的目录（成功失败都清——输出信封后进程即退，外层清理不会运行）
pub(crate) struct RemoveDirOnDrop(PathBuf);

impl Drop for RemoveDirOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `os.MkdirTemp(base, prefix)`：在基址下建一个带随机后缀的新目录。基址为空 = 系统临时目录
pub(crate) fn make_temp_dir(base_dir: &str, prefix: &str) -> Result<PathBuf, String> {
    let base_path = if base_dir.is_empty() {
        std::env::temp_dir()
    } else {
        PathBuf::from(base_dir)
    };
    for _ in 0..TEMP_DIR_ATTEMPTS {
        let candidate = base_path.join(format!("{prefix}{}", random_suffix()));
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(mkdir_err) if mkdir_err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(mkdir_err) => {
                return Err(gopath::go_path_error_os(
                    "mkdir",
                    candidate.as_os_str(),
                    &mkdir_err,
                ));
            }
        }
    }
    Err(format!(
        "mkdir {}: file exists",
        base_path.join(prefix).display()
    ))
}

/// 临时目录名的随机后缀（十进制数字串）
fn random_suffix() -> String {
    rand::rng().random::<u32>().to_string()
}
