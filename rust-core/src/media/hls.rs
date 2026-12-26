//! 本地离线 HLS (`.m3u8` + `.ts / .m4s` 分片 + 可选本地 AES-128 密钥) 智能路径修复与无损重封装引擎。
//!
//! 解决浏览器/手机端离线缓存 `.m3u8` 最常见的两大痛点：
//! 1. 手机绝对路径失效（如 `/storage/emulated/0/.../seg_001.ts`），自动在 `.m3u8` 同目录、
//!    `<基名>_files`、`<基名>`、`contents` 等邻近分片目录按文件名智能寻址补全；
//! 2. 自动为 FFmpeg 开启本地协议白名单（`file,crypto,data,pipe`）与 `-allowed_extensions ALL`，
//!    优先无损直拷（`-c copy` + MP4 `aac_adtstoasc`）秒级合并为 `.mp4 / .mkv / .ts`。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::archive::EngineError;
use crate::contract::json::Json;
use crate::office::staged::{RemoveTreeOnDrop, StagedOutput};
use crate::tools::make_temp_dir;

use super::ffmpeg::LogFn;
use super::ffmpegcli::Tool;
use super::preset::container_ext_of;
use super::toolprocess::{ToolRunner, tool_error};

/// 判断输入路径是否为 `.m3u8` / `.m3u` 播放列表
pub fn is_hls_playlist(path: &str) -> bool {
    let ext = crate::contract::gopath::ext(path).to_ascii_lowercase();
    matches!(ext.as_str(), ".m3u8" | ".m3u")
}

/// 离线 HLS 合并结果报告
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsMergeReport {
    pub input: String,
    pub output: String,
    pub segment_count: usize,
    pub mode: &'static str,
    pub size_bytes: u64,
}

impl HlsMergeReport {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("segment_count", Json::Int(self.segment_count as i64)),
            ("mode", Json::str(self.mode)),
            (
                "size_bytes",
                Json::Int(i64::try_from(self.size_bytes).unwrap_or(i64::MAX)),
            ),
        ])
    }
}

/// 将本地离线 `.m3u8` 播放列表及本地分片合并转换为 `.mp4 / .mkv / .mov / .ts`
pub fn merge_local_hls(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    log: LogFn<'_>,
) -> Result<HlsMergeReport, EngineError> {
    let input_path = Path::new(input);
    if !input_path.is_file() {
        return Err(EngineError::Message(format!("路径不存在: {input}")));
    }

    let temp_dir = make_temp_dir("", "zpack-hls-").map_err(EngineError::Message)?;
    let _cleanup = RemoveTreeOnDrop::new(temp_dir.clone());

    let (rewritten_m3u8, seg_count) = prepare_sanitized_m3u8(input_path, &temp_dir)
        .map_err(EngineError::Message)?;
    log(format!("已校验并解析本地 HLS 分片清单：共 {seg_count} 个分片"));

    let staged = StagedOutput::new(output);
    let target_ext = container_ext_of(output);
    let m3u8_str = rewritten_m3u8.to_string_lossy().into_owned();

    // 第一优先：零画质损失流拷贝 (-c copy)
    let mut copy_args: Vec<String> = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-v".into(),
        "error".into(),
        "-y".into(),
        "-protocol_whitelist".into(),
        "file,crypto,data,pipe".into(),
        "-allowed_extensions".into(),
        "ALL".into(),
        "-i".into(),
        m3u8_str.clone(),
        "-c".into(),
        "copy".into(),
    ];
    if matches!(target_ext, "mp4" | "mov" | "m4v") {
        copy_args.extend([
            "-bsf:a".into(),
            "aac_adtstoasc".into(),
            "-movflags".into(),
            "+faststart".into(),
        ]);
    }
    copy_args.push(staged.temp_path().to_string());

    let copy_run = runner.run(Tool::Ffmpeg, &copy_args).map_err(tool_error)?;
    let mode_used = if copy_run.exit_code == 0 {
        "remux"
    } else {
        // 若容器不支持原编码流直拷（如 WebM 或特殊音频流），清理临时半成品并自动降级为标准重编码
        let _ = std::fs::remove_file(staged.temp_path());
        log("分片流与目标容器不兼容直拷，已自动切换兼容重编码合并".to_string());
        let transcode_args: Vec<String> = vec![
            "-hide_banner".into(),
            "-nostdin".into(),
            "-v".into(),
            "error".into(),
            "-y".into(),
            "-protocol_whitelist".into(),
            "file,crypto,data,pipe".into(),
            "-allowed_extensions".into(),
            "ALL".into(),
            "-i".into(),
            m3u8_str,
            "-c:v".into(),
            "libx264".into(),
            "-crf".into(),
            "21".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            "128k".into(),
            staged.temp_path().to_string(),
        ];
        let enc_run = runner
            .run(Tool::Ffmpeg, &transcode_args)
            .map_err(tool_error)?;
        if enc_run.exit_code != 0 {
            let reason = enc_run
                .stderr_text()
                .lines()
                .map(str::trim)
                .rfind(|l| !l.is_empty())
                .unwrap_or("ffmpeg 合并 m3u8 失败")
                .to_string();
            return Err(EngineError::Message(format!("合并本地 m3u8 失败: {reason}")));
        }
        "transcode"
    };

    staged.commit().map_err(EngineError::Message)?;
    let size_bytes = std::fs::metadata(output).map_or(0, |m| m.len());
    Ok(HlsMergeReport {
        input: input.to_string(),
        output: output.to_string(),
        segment_count: seg_count,
        mode: mode_used,
        size_bytes,
    })
}

/// 解析 `.m3u8`（支持 Master Playlist 自动跟进本地子清单），将所有分片与密钥路径重映射为真实存在的本机路径
pub(crate) fn prepare_sanitized_m3u8(
    m3u8_path: &Path,
    temp_dir: &Path,
) -> Result<(PathBuf, usize), String> {
    let raw = std::fs::read(m3u8_path).map_err(|err| format!("读取 m3u8 失败: {err}"))?;
    let (content, _) = super::studio::decode_text_smart(&raw);
    if !content.contains("#EXTM3U") {
        return Err("文件缺少 #EXTM3U 头，不是有效的 M3U8 清单".to_string());
    }

    let search_dirs = build_segment_search_dirs(m3u8_path);
    let leaf_index = index_candidate_files(&search_dirs);

    // 若是 Master Playlist (#EXT-X-STREAM-INF)，自动跳转到首个能定位到的本地子 m3u8
    if content.contains("#EXT-X-STREAM-INF") {
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some(sub_m3u8) = resolve_local_ref(trimmed, m3u8_path, &search_dirs, &leaf_index) {
                return prepare_media_playlist(&sub_m3u8, temp_dir);
            }
        }
        return Err("该 M3U8 为在线主索引且未在本地找到对应的子播放列表文件".to_string());
    }

    prepare_media_playlist(m3u8_path, temp_dir)
}

fn prepare_media_playlist(m3u8_path: &Path, temp_dir: &Path) -> Result<(PathBuf, usize), String> {
    let raw = std::fs::read(m3u8_path).map_err(|err| format!("读取 m3u8 失败: {err}"))?;
    let (content, _) = super::studio::decode_text_smart(&raw);
    let search_dirs = build_segment_search_dirs(m3u8_path);
    let leaf_index = index_candidate_files(&search_dirs);

    let mut rewritten = String::with_capacity(content.len() + 512);
    let mut segment_count = 0usize;
    let mut missing_samples: Vec<String> = Vec::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("#EXT-X-KEY:") || trimmed.starts_with("#EXT-X-MAP:") {
            let updated_tag = rewrite_uri_attribute(trimmed, m3u8_path, &search_dirs, &leaf_index)?;
            rewritten.push_str(&updated_tag);
            rewritten.push('\n');
            continue;
        }
        if trimmed.starts_with('#') {
            rewritten.push_str(trimmed);
            rewritten.push('\n');
            continue;
        }
        if is_remote_http_url(trimmed) {
            return Err(
                "该 M3U8 引用了在线 HTTP 分片地址——zpack 仅支持合并已下载到本地的离线 M3U8 + TS 分片"
                    .to_string(),
            );
        }
        match resolve_local_ref(trimmed, m3u8_path, &search_dirs, &leaf_index) {
            Some(local_seg) => {
                segment_count += 1;
                rewritten.push_str(&ffmpeg_playlist_path(&local_seg));
                rewritten.push('\n');
            }
            None => {
                if missing_samples.len() < 3 {
                    missing_samples.push(trimmed.to_string());
                }
            }
        }
    }

    if segment_count == 0 {
        if !missing_samples.is_empty() {
            return Err(format!(
                "未能在 M3U8 同目录或邻近分片目录找到本地分片文件（例如：{}）",
                missing_samples.join(", ")
            ));
        }
        return Err("M3U8 清单中未包含任何媒体分片条目".to_string());
    }
    if !missing_samples.is_empty() {
        return Err(format!(
            "部分本地分片文件缺失（例如：{}），请确认分片目录完整",
            missing_samples.join(", ")
        ));
    }

    let out_m3u8 = temp_dir.join("sanitized.m3u8");
    std::fs::write(&out_m3u8, rewritten.as_bytes())
        .map_err(|err| format!("写入临时 M3U8 清单失败: {err}"))?;
    Ok((out_m3u8, segment_count))
}

fn is_remote_http_url(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn rewrite_uri_attribute(
    tag_line: &str,
    m3u8_path: &Path,
    search_dirs: &[PathBuf],
    leaf_index: &HashMap<String, PathBuf>,
) -> Result<String, String> {
    let Some(uri_pos) = tag_line.find("URI=\"") else {
        return Ok(tag_line.to_string());
    };
    let val_start = uri_pos + 5;
    let Some(end_rel) = tag_line[val_start..].find('"') else {
        return Ok(tag_line.to_string());
    };
    let raw_uri = &tag_line[val_start..val_start + end_rel];
    if raw_uri.starts_with("data:") {
        return Ok(tag_line.to_string());
    }
    if is_remote_http_url(raw_uri) {
        return Err(format!("M3U8 加密密钥或初始化段位于远程 URL（{raw_uri}），离线合并需本地文件"));
    }
    let Some(resolved) = resolve_local_ref(raw_uri, m3u8_path, search_dirs, leaf_index) else {
        return Err(format!("找不到 M3U8 引用的本地密钥/初始化文件：{raw_uri}"));
    };
    let mut out = String::new();
    out.push_str(&tag_line[..val_start]);
    out.push_str(&ffmpeg_playlist_path(&resolved));
    out.push_str(&tag_line[val_start + end_rel..]);
    Ok(out)
}

fn build_segment_search_dirs(m3u8_path: &Path) -> Vec<PathBuf> {
    let parent = m3u8_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let stem = m3u8_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");

    let mut dirs = vec![parent.clone()];
    if !stem.is_empty() {
        for candidate_name in [
            stem.to_string(),
            format!("{stem}_files"),
            format!(".{stem}"),
            "contents".to_string(),
            "segments".to_string(),
            "ts".to_string(),
        ] {
            let sub = parent.join(candidate_name);
            if sub.is_dir() && !dirs.contains(&sub) {
                dirs.push(sub);
            }
        }
    }
    // 同时扫描同目录下唯一的子文件夹（很多手机下载器把 a.m3u8 和随机名文件夹放在一起）
    if let Ok(entries) = std::fs::read_dir(&parent) {
        for entry in entries.flatten().take(16) {
            let p = entry.path();
            if p.is_dir() && !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    dirs
}

fn index_candidate_files(dirs: &[PathBuf]) -> HashMap<String, PathBuf> {
    let mut map = HashMap::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
            {
                map.entry(name.to_string()).or_insert(path);
            }
        }
    }
    map
}

fn resolve_local_ref(
    raw_ref: &str,
    m3u8_path: &Path,
    search_dirs: &[PathBuf],
    leaf_index: &HashMap<String, PathBuf>,
) -> Option<PathBuf> {
    let without_query = raw_ref.split('?').next().unwrap_or(raw_ref).trim();
    if without_query.is_empty() {
        return None;
    }

    let direct = Path::new(without_query);
    if direct.is_file() {
        return Some(direct.to_path_buf());
    }

    let normal_parts: Vec<&std::ffi::OsStr> = Path::new(without_query)
        .components()
        .filter_map(|comp| match comp {
            std::path::Component::Normal(seg) => Some(seg),
            _ => None,
        })
        .collect();

    if let Some(parent) = m3u8_path.parent()
        && !normal_parts.is_empty()
    {
        let rel_joined = normal_parts
            .iter()
            .fold(parent.to_path_buf(), |acc, seg| acc.join(seg));
        if rel_joined.is_file() {
            return Some(rel_joined);
        }
    }

    if let Some(leaf_os) = normal_parts.last().copied()
        && let Some(leaf) = leaf_os.to_str()
        && !leaf.is_empty()
    {
        if let Some(found) = leaf_index.get(leaf) {
            return Some(found.clone());
        }
        for dir in search_dirs {
            let cand = dir.join(leaf);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// 将本地分片路径编码为 FFmpeg 播放列表安全的路径文本（使用标准库 Path 组件重建，避免 Windows Verbatim 前缀）
fn ffmpeg_playlist_path(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut normalized = PathBuf::new();
    for comp in abs.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                let _ = normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_stale_mobile_paths_in_offline_m3u8() {
        let dir = std::env::temp_dir().join(format!("zpack-hls-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let seg_dir = dir.join("video_files");
        std::fs::create_dir_all(&seg_dir).expect("mkdir");
        std::fs::write(seg_dir.join("001.ts"), b"TS1").expect("ts1");
        std::fs::write(seg_dir.join("002.ts"), b"TS2").expect("ts2");
        std::fs::write(seg_dir.join("enc.key"), [0u8; 16]).expect("key");

        let m3u8_path = dir.join("video.m3u8");
        std::fs::write(
            &m3u8_path,
            "#EXTM3U\n\
             #EXT-X-VERSION:3\n\
             #EXT-X-KEY:METHOD=AES-128,URI=\"/storage/emulated/0/Download/video_files/enc.key\"\n\
             #EXTINF:4.0,\n\
             /storage/emulated/0/Download/video_files/001.ts\n\
             #EXTINF:4.0,\n\
             /storage/emulated/0/Download/video_files/002.ts\n\
             #EXT-X-ENDLIST\n",
        )
        .expect("write m3u8");

        let out_temp = dir.join("temp");
        std::fs::create_dir_all(&out_temp).expect("mkdir temp");
        let (sanitized, count) =
            prepare_sanitized_m3u8(&m3u8_path, &out_temp).expect("sanitize m3u8");
        assert_eq!(count, 2);
        let text = std::fs::read_to_string(&sanitized).expect("read sanitized");
        assert!(!text.contains("/storage/emulated/0"));
        assert!(text.contains("001.ts") && text.contains("enc.key"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
