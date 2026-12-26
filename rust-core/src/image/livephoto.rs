//! 双向实况照片（Apple Live Photo & Android Motion Photo）引擎：
//! - **检测与提取**：
//!   1. **Apple Live Photo**：同目录同名配对视频（`.MOV / .mov / .Mp4 / .mp4`）；
//!   2. **Android Motion Photo**：单张 `.jpg / .jpeg` 内嵌 `GCamera:MotionPhoto` / `MotionPhotoVideoOffset` /
//!      `MicroVideoOffset` / `Item:Semantic="MotionPhoto"` XMP 头与尾部追加的 ISO-BMFF `ftyp` MP4 视频流；
//! - **反向制作（`create_live_photo`）**：
//!   将任意短视频（+ 可选自定义封面图或指定抽帧秒数）合成：
//!   1. **Android 动态照片（单文件 `.jpg`）**：JPEG APP1 注入 Google Camera Motion Photo XMP 目录并在尾部拼接 H.264/AAC MP4；
//!   2. **Apple Live Photo 配对（`<基名>.JPG + <基名>.MOV`）**：生成统一 `ContentIdentifier` UUID 写入双端元数据。
//!
//! 跨平台路径全程使用 `std::path::{Path, PathBuf}`，零手写分隔符拼接。

use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rand::RngExt as _;

use crate::archive::EngineError;
use crate::contract::gopath;
use crate::contract::json::Json;
use crate::media::ffmpegcli::Tool;
use crate::media::toolprocess::tool_error;

/// 配对视频的候选扩展名（严格按该顺序匹配，保持历史兼容）
const VIDEO_EXTENSIONS: [&str; 4] = ["MOV", "mov", "Mp4", "mp4"];

/// 提取出的视频文件名前缀
const EXTRACT_PREFIX: &str = "video_";

/// 写出文件的权限位
const VIDEO_FILE_MODE: u32 = 0o644;

/// 实况照片合成时的 FFmpeg 超时上限
const MAKE_LIVEPHOTO_TIMEOUT: Duration = Duration::from_secs(180);

/// 实况照片的来源形态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LivePhotoKind {
    None,
    /// Apple 同目录配对 `.MOV / .mp4`
    ApplePaired,
    /// Android 单文件 JPEG 尾部内嵌 MP4
    AndroidEmbedded { offset: usize, length: usize },
}

impl LivePhotoKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LivePhotoKind::None => "none",
            LivePhotoKind::ApplePaired => "apple",
            LivePhotoKind::AndroidEmbedded { .. } => "android",
        }
    }
}

/// 实况照片检测结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivePhotoInfo {
    pub heic_path: String,
    pub has_video: bool,
    pub video_path: Option<String>,
    pub kind: LivePhotoKind,
}

/// 视频合成实况照片的目标格式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LivePhotoMakeTarget {
    Android,
    Apple,
    Both,
}

/// 视频合成实况照片的参数
#[derive(Debug, Clone)]
pub struct LivePhotoMakeOptions {
    pub cover_image: Option<String>,
    pub keyframe_time_sec: f64,
    pub target: LivePhotoMakeTarget,
    pub output_dir: String,
}

impl Default for LivePhotoMakeOptions {
    fn default() -> Self {
        Self {
            cover_image: None,
            keyframe_time_sec: 0.0,
            target: LivePhotoMakeTarget::Android,
            output_dir: String::new(),
        }
    }
}

/// 视频合成实况照片的产物报告
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivePhotoMakeReport {
    pub video_input: String,
    pub target: &'static str,
    pub content_id: String,
    pub android_photo: Option<String>,
    pub apple_photo: Option<String>,
    pub apple_video: Option<String>,
    pub total_size_bytes: u64,
}

impl LivePhotoMakeReport {
    pub fn to_json(&self) -> Json {
        let mut fields = vec![
            ("input", Json::str(self.video_input.clone())),
            ("target", Json::str(self.target)),
            ("content_id", Json::str(self.content_id.clone())),
        ];
        if let Some(ref android) = self.android_photo {
            fields.push(("output", Json::str(android.clone())));
            fields.push(("android_photo", Json::str(android.clone())));
        } else if let Some(ref apple_jpg) = self.apple_photo {
            fields.push(("output", Json::str(apple_jpg.clone())));
        }
        if let Some(ref apple_jpg) = self.apple_photo {
            fields.push(("apple_photo", Json::str(apple_jpg.clone())));
        }
        if let Some(ref apple_mov) = self.apple_video {
            fields.push(("apple_video", Json::str(apple_mov.clone())));
        }
        fields.push((
            "size_bytes",
            Json::Int(i64::try_from(self.total_size_bytes).unwrap_or(i64::MAX)),
        ));
        Json::object(fields)
    }
}

/// 检测图片是否带有 Apple 同目录配对视频或 Android 内嵌动态照片视频流
pub fn detect_live_photo(photo_path: &str) -> LivePhotoInfo {
    let absolute = gopath::abs(photo_path).unwrap_or_else(|_| photo_path.to_string());
    let path_obj = Path::new(photo_path);
    let parent = path_obj.parent().unwrap_or_else(|| Path::new(""));
    let stem = path_obj
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");

    if !stem.is_empty() {
        let paired = VIDEO_EXTENSIONS.iter().find_map(|ext| {
            let candidate: PathBuf = parent.join(format!("{stem}.{ext}"));
            std::fs::metadata(&candidate).is_ok().then(|| {
                let text = candidate.to_string_lossy().into_owned();
                gopath::abs(&text).unwrap_or(text)
            })
        });
        if let Some(video_file) = paired {
            return LivePhotoInfo {
                heic_path: absolute,
                has_video: true,
                video_path: Some(video_file),
                kind: LivePhotoKind::ApplePaired,
            };
        }
    }

    // 仅对 JPEG 魔数（FF D8 FF）读全文件扫描 Android Motion Photo，避免对大尺寸静态 PNG/HEIC 无谓全量读盘
    if starts_with_jpeg_magic(path_obj)
        && let Ok(raw) = std::fs::read(path_obj)
        && let Some((offset, length)) = detect_android_motion_photo_span(&raw)
    {
        return LivePhotoInfo {
            heic_path: absolute.clone(),
            has_video: true,
            video_path: Some(format!("{absolute}#motionphoto")),
            kind: LivePhotoKind::AndroidEmbedded { offset, length },
        };
    }

    LivePhotoInfo {
        heic_path: absolute,
        has_video: false,
        video_path: None,
        kind: LivePhotoKind::None,
    }
}

/// 读取文件前 3 字节判断是否为 JPEG 魔数，避免静态大图全量加载进内存
fn starts_with_jpeg_magic(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 3];
    file.read_exact(&mut magic).is_ok() && magic == [0xFF, 0xD8, 0xFF]
}

/// 提取实况照片中的动态视频（同时支持 Apple 同目录 `.MOV` 与 Android JPEG 内嵌 `.mp4`）
pub fn extract_live_photo_video(photo_path: &str, output_dir: &str) -> Result<String, EngineError> {
    let live = detect_live_photo(photo_path);
    let target_dir = if output_dir.is_empty() {
        Path::new(photo_path)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    } else {
        PathBuf::from(output_dir)
    };

    match live.kind {
        LivePhotoKind::ApplePaired => {
            let Some(video_path) = &live.video_path else {
                return Err(EngineError::Message("配对视频路径缺失".to_string()));
            };
            let video_leaf = Path::new(video_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("live.MOV");
            let dest = target_dir.join(format!("{EXTRACT_PREFIX}{video_leaf}"));
            let dest_text = dest.to_string_lossy().into_owned();
            let data = gopath::read_file(video_path)
                .map_err(|err| EngineError::Message(format!("读取视频失败: {err}")))?;
            gopath::write_file(&dest_text, &data, VIDEO_FILE_MODE)
                .map_err(|err| EngineError::Message(format!("写入视频失败: {err}")))?;
            Ok(dest_text)
        }
        LivePhotoKind::AndroidEmbedded { offset, length } => {
            let raw = gopath::read_file(photo_path)
                .map_err(|err| EngineError::Message(format!("读取动态照片失败: {err}")))?;
            let slice = raw
                .get(offset..offset.saturating_add(length))
                .ok_or_else(|| EngineError::Message("动态照片内嵌视频偏移越界".to_string()))?;
            let stem = Path::new(photo_path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("motion");
            let dest = target_dir.join(format!("{EXTRACT_PREFIX}{stem}.mp4"));
            let dest_text = dest.to_string_lossy().into_owned();
            gopath::write_file(&dest_text, slice, VIDEO_FILE_MODE)
                .map_err(|err| EngineError::Message(format!("写入动态视频失败: {err}")))?;
            Ok(dest_text)
        }
        LivePhotoKind::None => Err(EngineError::Message(format!(
            "未找到实况视频（在 {} 同目录未发现同名 .MOV/.mov，也不是安卓动态照片 JPEG）",
            gopath::dir(photo_path)
        ))),
    }
}

/// 在 JPEG 字节流中识别 Android Motion Photo 的内嵌 MP4 `(起始偏移, 长度)`
pub(crate) fn detect_android_motion_photo_span(raw: &[u8]) -> Option<(usize, usize)> {
    if raw.len() < 64 || !raw.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return None;
    }
    // 扫描前 256 KiB 的 APP1 XMP 元数据，识别 Google / Xiaomi / Samsung MotionPhoto 标记与尾部偏移
    let head_end = raw.len().min(256 * 1024);
    let head_str = String::from_utf8_lossy(&raw[..head_end]);
    let has_motion_marker = head_str.contains("MotionPhoto")
        || head_str.contains("MicroVideo")
        || find_bytes(raw, b"MotionPhoto_Data").is_some();
    if !has_motion_marker {
        return None;
    }

    // 1. 优先看 XMP 显式给出的尾部字节长度（MicroVideoOffset / Item:Length）
    for key in ["MicroVideoOffset=\"", "MotionPhotoVideoOffset=\""] {
        if let Some(tail_len) = extract_xmp_usize_attr(&head_str, key)
            && tail_len > 32
            && tail_len < raw.len()
        {
            let start = raw.len() - tail_len;
            if is_isobmff_mp4(&raw[start..]) {
                return Some((start, tail_len));
            }
        }
    }

    // 2. Samsung `MotionPhoto_Data` 紧邻标记
    if let Some(marker_pos) = find_bytes(raw, b"MotionPhoto_Data") {
        let mp4_start = marker_pos + b"MotionPhoto_Data".len();
        if mp4_start + 16 < raw.len() && is_isobmff_mp4(&raw[mp4_start..]) {
            return Some((mp4_start, raw.len() - mp4_start));
        }
    }

    // 3. 在 JPEG EOI (`FF D9`) 之后扫描 ISO-BMFF `ftyp` 盒子起始点
    let mut idx = 4usize;
    while idx + 12 <= raw.len() {
        if &raw[idx + 4..idx + 8] == b"ftyp" {
            let box_len = u32::from_be_bytes([raw[idx], raw[idx + 1], raw[idx + 2], raw[idx + 3]]) as usize;
            if (16..=64).contains(&box_len) && idx >= 2 && raw[idx - 2..idx] == [0xFF, 0xD9] {
                return Some((idx, raw.len() - idx));
            }
        }
        idx += 1;
    }
    None
}

fn extract_xmp_usize_attr(xmp: &str, prefix: &str) -> Option<usize> {
    let start = xmp.find(prefix)? + prefix.len();
    let rest = &xmp[start..];
    let end = rest.find('"')?;
    rest[..end].trim().parse::<usize>().ok()
}

fn is_isobmff_mp4(slice: &[u8]) -> bool {
    if slice.len() < 12 {
        return false;
    }
    let size = u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]) as usize;
    &slice[4..8] == b"ftyp" && (8..=128).contains(&size)
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

// ── 视频反向制作实况照片（Android Motion Photo & Apple Live Photo 配对） ──

pub fn create_live_photo(
    video_path: &str,
    options: &LivePhotoMakeOptions,
) -> Result<LivePhotoMakeReport, EngineError> {
    if std::fs::metadata(video_path).is_err() {
        return Err(EngineError::Message(format!("路径不存在: {video_path}")));
    }
    if !super::libav::ffmpeg_available() {
        return Err(EngineError::Message(
            "从视频合成实况照片需要内置或外置 FFmpeg".to_string(),
        ));
    }
    let runner = super::tool_runner()?;
    let video_obj = Path::new(video_path);
    let stem = video_obj
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("LIVE_0001");
    let out_dir = if options.output_dir.trim().is_empty() {
        video_obj
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    } else {
        PathBuf::from(options.output_dir.trim())
    };
    std::fs::create_dir_all(&out_dir)
        .map_err(|err| EngineError::Message(format!("创建输出目录失败: {err}")))?;

    let content_uuid = generate_uuid_v4_upper();
    let time_us = ((options.keyframe_time_sec.max(0.0)) * 1_000_000.0).round() as u64;

    // 1. 准备封面 JPEG 字节（若给了自定义封面图则直接编码为高质量 JPEG；否则用 FFmpeg 从视频指定秒数抽一帧）
    let cover_jpeg = match &options.cover_image {
        Some(cover_path) if !cover_path.trim().is_empty() => {
            let rgba = super::decode_oriented_rgba(cover_path.trim())?;
            super::encode_jpeg_over_white(&rgba, 94)?
        }
        _ => extract_video_frame_jpeg(&runner, video_path, options.keyframe_time_sec.max(0.0))?,
    };

    let temp_dir = crate::tools::make_temp_dir("", "zpack-live-make-")
        .map_err(EngineError::Message)?;
    let _cleanup = crate::office::staged::RemoveTreeOnDrop::new(temp_dir.clone());

    let mut android_photo: Option<String> = None;
    let mut apple_photo: Option<String> = None;
    let mut apple_video: Option<String> = None;
    let mut total_size = 0u64;

    if matches!(
        options.target,
        LivePhotoMakeTarget::Android | LivePhotoMakeTarget::Both
    ) {
        let temp_mp4 = temp_dir.join("motion.mp4");
        transcode_compact_live_clip(&runner, video_path, &temp_mp4, None)?;
        let mp4_bytes = std::fs::read(&temp_mp4)
            .map_err(|err| EngineError::Message(format!("读取合成 MP4 失败: {err}")))?;
        let motion_jpg = build_android_motion_photo_jpeg(&cover_jpeg, &mp4_bytes, time_us)?;

        let suffix = if options.target == LivePhotoMakeTarget::Both {
            format!("{stem}_motion.jpg")
        } else {
            format!("{stem}_live.jpg")
        };
        let dest = out_dir.join(suffix);
        let dest_str = dest.to_string_lossy().into_owned();
        let staged = crate::office::staged::StagedOutput::new(&dest_str);
        std::fs::write(staged.temp_path(), &motion_jpg)
            .map_err(|err| EngineError::Message(format!("写入安卓动态照片失败: {err}")))?;
        staged.commit().map_err(EngineError::Message)?;
        total_size = total_size.saturating_add(motion_jpg.len() as u64);
        android_photo = Some(dest_str);
    }

    if matches!(
        options.target,
        LivePhotoMakeTarget::Apple | LivePhotoMakeTarget::Both
    ) {
        let jpg_dest = out_dir.join(format!("{stem}.JPG"));
        let mov_dest = out_dir.join(format!("{stem}.MOV"));
        let jpg_str = jpg_dest.to_string_lossy().into_owned();
        let mov_str = mov_dest.to_string_lossy().into_owned();

        let apple_jpg_bytes = inject_apple_live_xmp(&cover_jpeg, &content_uuid);
        let staged_jpg = crate::office::staged::StagedOutput::new(&jpg_str);
        std::fs::write(staged_jpg.temp_path(), &apple_jpg_bytes)
            .map_err(|err| EngineError::Message(format!("写入 Apple 实况封面失败: {err}")))?;
        staged_jpg.commit().map_err(EngineError::Message)?;

        let temp_mov = temp_dir.join("paired.MOV");
        transcode_compact_live_clip(&runner, video_path, &temp_mov, Some(&content_uuid))?;
        let mov_bytes = std::fs::read(&temp_mov)
            .map_err(|err| EngineError::Message(format!("读取 Apple 实况 MOV 失败: {err}")))?;
        let staged_mov = crate::office::staged::StagedOutput::new(&mov_str);
        std::fs::write(staged_mov.temp_path(), &mov_bytes)
            .map_err(|err| EngineError::Message(format!("写入 Apple 实况视频失败: {err}")))?;
        staged_mov.commit().map_err(EngineError::Message)?;

        total_size = total_size
            .saturating_add(apple_jpg_bytes.len() as u64)
            .saturating_add(mov_bytes.len() as u64);
        apple_photo = Some(jpg_str);
        apple_video = Some(mov_str);
    }

    let target_label = match options.target {
        LivePhotoMakeTarget::Android => "android",
        LivePhotoMakeTarget::Apple => "apple",
        LivePhotoMakeTarget::Both => "both",
    };
    Ok(LivePhotoMakeReport {
        video_input: video_path.to_string(),
        target: target_label,
        content_id: content_uuid,
        android_photo,
        apple_photo,
        apple_video,
        total_size_bytes: total_size,
    })
}

fn extract_video_frame_jpeg(
    runner: &crate::media::toolprocess::ToolRunner,
    video_path: &str,
    time_sec: f64,
) -> Result<Vec<u8>, EngineError> {
    let args: Vec<String> = [
        "-v",
        "error",
        "-ss",
        &format!("{time_sec:.3}"),
        "-i",
        video_path,
        "-frames:v",
        "1",
        "-q:v",
        "2",
        "-f",
        "image2pipe",
        "-vcodec",
        "mjpeg",
        "pipe:1",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    let run = runner
        .run_with_stdin(Tool::Ffmpeg, &args, &[], Some(MAKE_LIVEPHOTO_TIMEOUT))
        .map_err(tool_error)?;
    if run.exit_code != 0 || !run.stdout.starts_with(&[0xFF, 0xD8]) {
        return Err(EngineError::Message(
            "无法从输入视频抽取实况封面帧（请确认视频轨道有效或显式指定 --cover 封面图）".to_string(),
        ));
    }
    Ok(run.stdout)
}

fn transcode_compact_live_clip(
    runner: &crate::media::toolprocess::ToolRunner,
    video_path: &str,
    out_file: &Path,
    apple_uuid: Option<&str>,
) -> Result<(), EngineError> {
    // 实况照片动态片段控制在 4 秒以内、H.264 yuv420p + AAC 快速起播，最大兼容各品牌手机相册
    let mut args: Vec<String> = vec![
        "-v".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        video_path.into(),
        "-t".into(),
        "3.5".into(),
        "-c:v".into(),
        "libx264".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-crf".into(),
        "21".into(),
        "-vf".into(),
        "scale=trunc(iw/2)*2:trunc(ih/2)*2".into(),
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        "128k".into(),
        "-movflags".into(),
        "+faststart+use_metadata_tags".into(),
    ];
    if let Some(uuid) = apple_uuid {
        args.push("-metadata".into());
        args.push(format!("com.apple.quicktime.content.identifier={uuid}"));
    }
    args.push(out_file.to_string_lossy().into_owned());

    let run = runner
        .run_with_stdin(Tool::Ffmpeg, &args, &[], Some(MAKE_LIVEPHOTO_TIMEOUT))
        .map_err(tool_error)?;
    if run.exit_code != 0 {
        return Err(EngineError::Message(format!(
            "编码实况视频流失败: {}",
            run.stderr_text()
                .lines()
                .rfind(|l| !l.trim().is_empty())
                .unwrap_or("ffmpeg 退出非零")
        )));
    }
    Ok(())
}

/// 组装符合 Google Camera Motion Photo 1.0 (GCamera + Container Directory) 规范的单文件 JPEG
pub(crate) fn build_android_motion_photo_jpeg(
    cover_jpeg: &[u8],
    mp4_bytes: &[u8],
    timestamp_us: u64,
) -> Result<Vec<u8>, EngineError> {
    if cover_jpeg.len() < 4 || !cover_jpeg.starts_with(&[0xFF, 0xD8]) {
        return Err(EngineError::Message("封面不是合法的 JPEG 流".to_string()));
    }
    let mp4_len = mp4_bytes.len();
    let xmp_xml = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""
      xmlns:GCamera="http://ns.google.com/photos/1.0/camera/"
      xmlns:Container="http://ns.google.com/photos/1.0/container/"
      xmlns:Item="http://ns.google.com/photos/1.0/container/item/"
      GCamera:MotionPhoto="1"
      GCamera:MotionPhotoVersion="1"
      GCamera:MotionPhotoPresentationTimestampUs="{timestamp_us}"
      GCamera:MicroVideo="1"
      GCamera:MicroVideoVersion="1"
      GCamera:MicroVideoOffset="{mp4_len}"
      GCamera:MicroVideoPresentationTimestampUs="{timestamp_us}">
      <Container:Directory>
        <rdf:Seq>
          <rdf:li rdf:parseType="Resource">
            <Container:Item Item:Mime="image/jpeg" Item:Semantic="Primary" Item:Length="0" Item:Padding="0"/>
          </rdf:li>
          <rdf:li rdf:parseType="Resource">
            <Container:Item Item:Mime="video/mp4" Item:Semantic="MotionPhoto" Item:Length="{mp4_len}" Item:Padding="0"/>
          </rdf:li>
        </rdf:Seq>
      </Container:Directory>
    </rdf:Description>
  </rdf:RDF>
</x:xmpmeta>"#
    );

    let mut jpg_with_xmp = inject_xmp_app1(cover_jpeg, &xmp_xml);
    jpg_with_xmp.extend_from_slice(mp4_bytes);
    Ok(jpg_with_xmp)
}

fn inject_apple_live_xmp(cover_jpeg: &[u8], content_uuid: &str) -> Vec<u8> {
    let xmp_xml = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
  <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
    <rdf:Description rdf:about=""
      xmlns:apple-fi="http://ns.apple.com/faceinfo/1.0/"
      xmlns:exif="http://ns.adobe.com/exif/1.0/"
      apple-fi:ContentIdentifier="{content_uuid}"
      exif:MakerNote="{content_uuid}"/>
  </rdf:RDF>
</x:xmpmeta>"#
    );
    inject_xmp_app1(cover_jpeg, &xmp_xml)
}

fn inject_xmp_app1(jpeg: &[u8], xmp_xml: &str) -> Vec<u8> {
    const XMP_HEADER: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
    let payload_len = XMP_HEADER.len() + xmp_xml.len();
    let seg_len = (2 + payload_len) as u16;

    let mut out = Vec::with_capacity(jpeg.len() + payload_len + 4);
    out.extend_from_slice(&jpeg[..2]); // FF D8 SOI
    out.extend_from_slice(&[0xFF, 0xE1]); // APP1 marker
    out.extend_from_slice(&seg_len.to_be_bytes());
    out.extend_from_slice(XMP_HEADER);
    out.extend_from_slice(xmp_xml.as_bytes());
    out.extend_from_slice(&jpeg[2..]);
    out
}

fn generate_uuid_v4_upper() -> String {
    let mut rng = rand::rng();
    let mut bytes = [0u8; 16];
    for b in &mut bytes {
        *b = rng.random();
    }
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    format!(
        "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zpack-image-livephoto-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn detects_apple_pairs_and_android_embedded_motion_photo() {
        let dir = scratch_dir("paired");
        let heic = dir.join("IMG_0001.HEIC");
        std::fs::write(&heic, b"not really a heic").expect("write heic");
        let heic_str = heic.to_string_lossy().into_owned();

        let live = detect_live_photo(&heic_str);
        assert!(!live.has_video);
        assert!(live.video_path.is_none());

        std::fs::write(dir.join("IMG_0001.mov"), b"lower").expect("mov");
        std::fs::write(dir.join("IMG_0001.MOV"), b"upper").expect("MOV");
        let live = detect_live_photo(&heic_str);
        assert!(live.has_video);
        assert_eq!(live.kind, LivePhotoKind::ApplePaired);

        let out_dir = scratch_dir("out");
        let extracted =
            extract_live_photo_video(&heic_str, &out_dir.to_string_lossy()).expect("extract");
        assert_eq!(
            Path::new(&extracted),
            out_dir.join("video_IMG_0001.MOV").as_path()
        );

        // Android Motion Photo 合成与无损提取往返
        let fake_jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x02, 0xFF, 0xD9];
        let mut fake_mp4 = Vec::new();
        fake_mp4.extend_from_slice(&24u32.to_be_bytes());
        fake_mp4.extend_from_slice(b"ftypmp42");
        fake_mp4.extend_from_slice(&[0u8; 36]);
        let motion_bytes =
            build_android_motion_photo_jpeg(&fake_jpeg, &fake_mp4, 500_000).expect("build motion");
        let motion_path = dir.join("MVIMG_20261225.jpg");
        std::fs::write(&motion_path, &motion_bytes).expect("write motion");

        let motion_str = motion_path.to_string_lossy().into_owned();
        let detected = detect_live_photo(&motion_str);
        assert!(detected.has_video);
        assert_eq!(detected.kind.as_str(), "android");

        let extracted_mp4 =
            extract_live_photo_video(&motion_str, &out_dir.to_string_lossy()).expect("extract mp4");
        assert_eq!(std::fs::read(&extracted_mp4).expect("read mp4"), fake_mp4);

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&out_dir);
    }
}
