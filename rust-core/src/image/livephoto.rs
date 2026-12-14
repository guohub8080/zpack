//! Live Photo 的配对视频：同目录同名的 `.MOV / .mov / .Mp4 / .mp4`。
//!
//! 检测与拷贝都不需要解码 HEIC，所以这一块不依赖 libav——没有解码引擎也照常可用。

use crate::archive::EngineError;
use crate::contract::gopath;

/// 配对视频的候选扩展名（按这个顺序找）
const VIDEO_EXTENSIONS: [&str; 4] = [".MOV", ".mov", ".Mp4", ".mp4"];

/// 拷出来的视频的文件名前缀
const EXTRACT_PREFIX: &str = "video_";

/// 拷出来的视频的权限位（Go `os.WriteFile` 给的 0644）
const VIDEO_FILE_MODE: u32 = 0o644;

/// 配对视频的检测结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LivePhotoInfo {
    pub heic_path: String,
    pub has_video: bool,
    pub video_path: Option<String>,
}

/// 找配对视频：同目录同名的 .MOV / .mov / .Mp4 / .mp4（按这个顺序，第一个存在的算）
pub fn detect_live_photo(heic_path: &str) -> LivePhotoInfo {
    let absolute = gopath::abs(heic_path).unwrap_or_else(|_| heic_path.to_string());
    let base = heic_path
        .strip_suffix(gopath::ext(heic_path))
        .unwrap_or(heic_path);
    let video_path = VIDEO_EXTENSIONS.iter().find_map(|extension| {
        let candidate = format!("{base}{extension}");
        std::fs::metadata(&candidate)
            .is_ok()
            .then(|| gopath::abs(&candidate).unwrap_or(candidate))
    });
    LivePhotoInfo {
        heic_path: absolute,
        has_video: video_path.is_some(),
        video_path,
    }
}

/// 把配对视频拷到 `output_dir`（空 = HEIC 所在目录），文件名加 `video_` 前缀；返回落点
pub fn extract_live_photo_video(heic_path: &str, output_dir: &str) -> Result<String, EngineError> {
    let live = detect_live_photo(heic_path);
    let Some(video_path) = &live.video_path else {
        return Err(EngineError::Message(format!(
            "未找到配对视频（在 {} 同目录找同名 .MOV/.mov）",
            gopath::dir(heic_path)
        )));
    };
    let output_dir = if output_dir.is_empty() {
        gopath::dir(heic_path)
    } else {
        output_dir.to_string()
    };
    let destination = gopath::join(&[
        &output_dir,
        &format!("{EXTRACT_PREFIX}{}", gopath::base(video_path)),
    ]);
    let data = gopath::read_file(video_path)
        .map_err(|read_err| EngineError::Message(format!("读取视频失败: {read_err}")))?;
    gopath::write_file(&destination, &data, VIDEO_FILE_MODE)
        .map_err(|write_err| EngineError::Message(format!("写入视频失败: {write_err}")))?;
    Ok(destination)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 空的测试目录
    fn scratch_dir(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!(
            "zpack-image-livephoto-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().into_owned()
    }

    #[test]
    fn detects_pairs_and_extracts_a_prefixed_copy() {
        let dir = scratch_dir("paired");
        let heic = format!("{dir}/IMG_0001.HEIC");
        std::fs::write(&heic, b"not really a heic").unwrap();
        // 没有配对视频
        let live = detect_live_photo(&heic);
        assert!(!live.has_video);
        assert!(live.video_path.is_none());
        assert!(live.heic_path.ends_with("IMG_0001.HEIC"));
        let refused = extract_live_photo_video(&heic, "").unwrap_err();
        assert!(refused.to_string().contains("未找到配对视频"));

        // 两个候选都在：按 .MOV / .mov 的顺序取第一个
        std::fs::write(format!("{dir}/IMG_0001.mov"), b"lower").unwrap();
        std::fs::write(format!("{dir}/IMG_0001.MOV"), b"upper").unwrap();
        let live = detect_live_photo(&heic);
        assert!(live.has_video);
        assert!(
            live.video_path
                .as_deref()
                .unwrap()
                .ends_with("IMG_0001.MOV")
        );

        // 拷到别的目录，带 video_ 前缀
        let out_dir = scratch_dir("out");
        let extracted = extract_live_photo_video(&heic, &out_dir).unwrap();
        assert_eq!(extracted, format!("{out_dir}/video_IMG_0001.MOV"));
        assert_eq!(std::fs::read(&extracted).unwrap(), b"upper");

        // 不给目录：落在 HEIC 旁边
        let extracted = extract_live_photo_video(&heic, "").unwrap();
        assert_eq!(extracted, format!("{dir}/video_IMG_0001.MOV"));

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&out_dir);
    }

    /// 大小写不同的扩展名不算配对；`.Mp4` 算
    #[test]
    fn pair_extensions_are_case_sensitive() {
        let dir = scratch_dir("case");
        let heic = format!("{dir}/shot.heic");
        std::fs::write(&heic, b"x").unwrap();
        std::fs::write(format!("{dir}/shot.mp3"), b"x").unwrap();
        assert!(!detect_live_photo(&heic).has_video);
        std::fs::write(format!("{dir}/shot.Mp4"), b"x").unwrap();
        assert!(detect_live_photo(&heic).has_video);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
