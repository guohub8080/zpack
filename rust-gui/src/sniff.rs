//! 内容判格（`ui/gui/sniff.go` 的 classifyMagic / rejectIfForeign）与引擎判格的浮出（toastEngineVerdict）。
//!
//! 格式判定只看文件内容不看扩展名。壳只做「明确认识 → 拒收」的正向防御：分类器认出文件属于
//! 别的已知族才拦，认不出的长尾格式（引擎可能支持）一律放行，由引擎内容判格后给出权威结论——
//! 永不抢引擎的格式裁判权。
//!
//! 页面选定文件后请引擎体检（`info` 这些）。体检没成时原因怎么告诉用户，规则在这一处定：
//! 识别类失败说「格式不支持」——引擎原文里跟着一长串支持的格式清单，拿给用户看不如一句人话；
//! 其它失败（损坏、要密码、路径没了）原样点名；环境缺失（引擎没找到、预览不可用）不打扰。

use std::path::Path;

use nsh_longbridge::{ToastKind, toast};

use crate::paths::file_name;

/// 读文件头判格用多少字节：盖住 ustar@257 与 ftyp@4-8 两个判定点
const SNIFF_BYTES: usize = 300;

/// 纯文本判定看前多少字节
const TEXTY_BYTES: usize = 64;

/// OOXML（docx / xlsx / pptx）是 zip：文件头里点得出它的内容类型清单
const OOXML_MARKER: &[u8] = b"[Content_Types].xml";

/// 文件内容属于哪一族
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContentKind {
    Pdf,
    Image,
    AudioVideo,
    /// Word / Excel / PowerPoint 的旧格式与 WPS 家族（OLE2 复合文档）、OOXML
    Office,
    Archive,
    Text,
}

/// 读文件头。打不开 / 读不出是 None——一律当「不认识」放行（被占的网络盘这些）
pub(crate) fn magic_sniff(path: &Path) -> Option<Vec<u8>> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut head = vec![0u8; SNIFF_BYTES];
    let mut read = 0usize;
    while read < SNIFF_BYTES {
        match std::io::Read::read(&mut file, &mut head[read..]) {
            Ok(0) => break,
            Ok(count) => read += count,
            Err(read_err) if read_err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    head.truncate(read);
    Some(head)
}

fn has_prefix(data: &[u8], prefix: &[u8]) -> bool {
    data.starts_with(prefix)
}

fn magic_at(data: &[u8], offset: usize, brand: &[u8]) -> bool {
    data.get(offset..)
        .is_some_and(|rest| rest.starts_with(brand))
}

fn has_any_prefix(data: &[u8], prefixes: &[&[u8]]) -> bool {
    prefixes.iter().any(|prefix| has_prefix(data, prefix))
}

/// 内容分型：None = 不认识（放行给引擎裁决）
pub(crate) fn classify_magic(data: &[u8]) -> Option<ContentKind> {
    if has_prefix(data, b"%PDF-") {
        return Some(ContentKind::Pdf);
    }
    if data.len() >= 12 && magic_at(data, 4, b"ftyp") {
        // ISO-BMFF：mp4 / mov / m4a 与 heic / avif 同容器
        let is_image = matches!(
            data.get(8..12),
            Some(b"heic" | b"heix" | b"hevc" | b"heim" | b"heis" | b"mif1" | b"msf1" | b"avif")
        );
        return Some(if is_image {
            ContentKind::Image
        } else {
            ContentKind::AudioVideo
        });
    }
    if has_any_prefix(
        data,
        &[
            b"\x1a\x45\xdf\xa3", // EBML：mkv / webm / mka
            b"ID3",              // mp3 + ID3v2 头
            b"fLaC",
            b"OggS",
        ],
    ) || (data.len() >= 2 && data[0] == 0xff && data[1] & 0xe0 == 0xe0)
    // MPEG 音频帧同步（裸 mp3）
    {
        return Some(ContentKind::AudioVideo);
    }
    if has_prefix(data, b"RIFF") {
        // wav / avi / webp 共壳
        return if magic_at(data, 8, b"WAVE") || magic_at(data, 8, b"AVI ") {
            Some(ContentKind::AudioVideo)
        } else if magic_at(data, 8, b"WEBP") {
            Some(ContentKind::Image)
        } else {
            None
        };
    }
    if has_any_prefix(
        data,
        &[
            b"\xff\xd8\xff", // jpeg
            b"\x89PNG",
            b"GIF8",
            b"II*\x00", // tiff
            b"MM\x00*",
            b"\x76\x2f\x31\x01", // OpenEXR
            b"#?RADIANCE",
            b"\xff\x0a", // jpeg xl 裸流
        ],
    ) {
        return Some(ContentKind::Image);
    }
    if has_prefix(data, b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1") {
        // OLE2 复合文档：doc / xls / ppt / wps / et / dps
        return Some(ContentKind::Office);
    }
    if has_prefix(data, b"PK\x03\x04")
        && data
            .windows(OOXML_MARKER.len())
            .any(|window| window == OOXML_MARKER)
    {
        return Some(ContentKind::Office);
    }
    if has_any_prefix(
        data,
        &[
            b"PK\x03\x04",
            b"PK\x05\x06",
            b"Rar!",
            b"7z\xbc\xaf\x27\x1c",
            b"\x1f\x8b",
            b"BZh",
            b"\xfd7zXZ\x00",
            b"\x28\xb5\x2f\xfd",
            b"MSCF",
        ],
    ) || (data.len() >= 262 && &data[257..262] == b"ustar")
    {
        return Some(ContentKind::Archive);
    }
    is_texty(data).then_some(ContentKind::Text)
}

/// 前 64 字节全可打印 / 空白 → 纯文本（txt / 代码 / 配置——可以明确拒收的依据）
fn is_texty(data: &[u8]) -> bool {
    let probe = &data[..data.len().min(TEXTY_BYTES)];
    !probe.is_empty()
        && probe
            .iter()
            .all(|byte| matches!(byte, b'\t' | b'\n' | b'\r') || (0x20..0x7f).contains(byte))
}

/// 文件内容是不是 JPEG（只看文件头）。引擎按解码出的格式决定能不能按目标体积压，不看扩展名——
/// `.jpeg`、没有扩展名的 JPEG 都压得了，改名叫 `.jpg` 的 PNG 压不了；这里同一个口径。
/// 读不出文件头一律当不是
pub(crate) fn is_jpeg(path: &Path) -> bool {
    magic_sniff(path).is_some_and(|head| has_prefix(&head, b"\xff\xd8\xff"))
}

/// 一个文件的内容属于哪一族：读不出文件头 = 不认识
pub(crate) fn classify_path(path: &Path) -> Option<ContentKind> {
    magic_sniff(path).and_then(|head| classify_magic(&head))
}

/// 单文件的格式守卫：分类器认出它属于别的已知族 → 提示「格式不支持」并返回 true（调用方拒绝落位）；
/// 不认识或是要的族 → false（放行）
pub(crate) fn reject_if_foreign(path: &Path, want: ContentKind) -> bool {
    let got = classify_path(path);
    if got.is_none() || got == Some(want) {
        return false;
    }
    toast(format!(
        "格式不支持：{}",
        file_name(&path.to_string_lossy())
    ))
    .kind(ToastKind::Error)
    .show();
    true
}

/// 体检没成、但不该拿去打扰用户的几句话（环境缺失，不是这个文件的问题）
const QUIET_VERDICTS: [&str; 3] = ["", "未找到 zpack 引擎", "预览不可用"];

/// 引擎说认不出这个文件时，原因里的那几个字
const UNRECOGNIZED: &str = "无法识别";

/// 提示的写法；None = 不提示
pub(crate) fn verdict_message(name: &str, verdict: &str) -> Option<String> {
    if QUIET_VERDICTS.contains(&verdict) {
        return None;
    }
    Some(if verdict.contains(UNRECOGNIZED) {
        format!("格式不支持：{name}")
    } else {
        format!("{name}：{verdict}")
    })
}

/// 引擎判格浮出：按 [`verdict_message`] 弹提示
pub(crate) fn toast_engine_verdict(name: &str, verdict: &str) {
    if let Some(message) = verdict_message(name, verdict) {
        toast(message).kind(ToastKind::Error).show();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 识别类失败只说文件名；其它失败原样点名
    #[test]
    fn verdicts_are_rephrased_or_quoted() {
        assert_eq!(
            verdict_message(
                "照片.jpg",
                "无法识别的归档格式: /tmp/照片.jpg（支持 zip/7z/rar/tar 系/gzip/bzip2/zstd/xz/lz4/.001 分卷）",
            )
            .as_deref(),
            Some("格式不支持：照片.jpg")
        );
        assert_eq!(
            verdict_message(
                "坏.zip",
                "无法读取 zip 归档: 找不到或不完整的中央目录（归档不完整或不是 zip 文件）"
            )
            .as_deref(),
            Some(
                "坏.zip：无法读取 zip 归档: 找不到或不完整的中央目录（归档不完整或不是 zip 文件）"
            )
        );
    }

    /// 内容分型：同容器按品牌分家（ftyp 里的图片与音视频、RIFF 里的三样），Office 认 OLE2 与 OOXML，
    /// 认不出的与空文件是 None
    #[test]
    fn magic_is_classified_by_content() {
        use ContentKind::*;
        let cases: &[(&[u8], Option<ContentKind>)] = &[
            (b"%PDF-1.7\n", Some(Pdf)),
            (b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00", Some(Image)),
            (
                b"\x00\x00\x00\x18ftypisom\x00\x00\x00\x00",
                Some(AudioVideo),
            ),
            (b"\x00\x00\x00\x18ftypmif1", Some(Image)),
            (b"\x00\x00\x00\x18ftyp", None),
            (b"\x1a\x45\xdf\xa3webm", Some(AudioVideo)),
            (b"ID3\x04\x00", Some(AudioVideo)),
            (b"\xff\xfb\x90\x64", Some(AudioVideo)),
            (b"\xff\x0b\x00", None),
            (b"fLaC", Some(AudioVideo)),
            (b"OggS\x00\x02", Some(AudioVideo)),
            (b"RIFF\x00\x00\x00\x00WAVEfmt ", Some(AudioVideo)),
            (b"RIFF\x00\x00\x00\x00AVI LIST", Some(AudioVideo)),
            (b"RIFF\x00\x00\x00\x00WEBPVP8 ", Some(Image)),
            (b"RIFF\x00\x00\x00\x00XXXX", None),
            (b"\xff\xd8\xff\xe0", Some(Image)),
            (b"\x89PNG\r\n\x1a\n", Some(Image)),
            (b"GIF89a", Some(Image)),
            (b"II*\x00\x08\x00", Some(Image)),
            (b"MM\x00*", Some(Image)),
            (b"\x76\x2f\x31\x01", Some(Image)),
            (b"#?RADIANCE\n", Some(Image)),
            (b"\xff\x0a", Some(Image)),
            (b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1", Some(Office)),
            // OOXML：zip 头 + 第一个条目就是内容类型清单
            (
                b"PK\x03\x04\x14\x00\x06\x00\x08\x00\x00\x00\x21\x00![Content_Types].xml",
                Some(Office),
            ),
            // 普通 zip：条目名对不上内容类型清单
            (
                b"PK\x03\x04\x14\x00\x00\x00\x08\x00readme.txt",
                Some(Archive),
            ),
            (b"PK\x05\x06", Some(Archive)),
            (b"Rar!\x1a\x07\x00", Some(Archive)),
            (b"7z\xbc\xaf\x27\x1c", Some(Archive)),
            (b"\x1f\x8b\x08", Some(Archive)),
            (b"BZh9", Some(Archive)),
            (b"\xfd7zXZ\x00", Some(Archive)),
            (b"\x28\xb5\x2f\xfd", Some(Archive)),
            (b"MSCF\x00\x00\x00\x00", Some(Archive)),
            (b"", None),
            (b"\x00\x01\x02\x03", None),
        ];
        for (data, want) in cases {
            assert_eq!(classify_magic(data), *want, "{data:?}");
        }

        // ustar 在第 257 字节
        let mut tar_head = vec![0u8; 300];
        tar_head[257..262].copy_from_slice(b"ustar");
        assert_eq!(classify_magic(&tar_head), Some(Archive));

        // 纯文本：前 64 字节全可打印 / 空白；夹一个控制字节就不算
        assert_eq!(classify_magic(b"hello world\n"), Some(Text));
        assert_eq!(classify_magic(b"\t \r\n"), Some(Text));
        assert_eq!(classify_magic(b"hello\x00world"), None);
        let mut long_text = vec![b'a'; 100];
        long_text.push(0x1f);
        assert_eq!(classify_magic(&long_text), Some(Text), "只看前 64 字节");
        let mut control_late = vec![b'a'; 63];
        control_late.push(0x1f);
        assert_eq!(classify_magic(&control_late), None);
    }

    /// 按内容认 JPEG：扩展名说了不算；读不出的文件当不是
    #[test]
    fn jpeg_is_recognized_by_its_bytes() {
        let scratch = std::env::temp_dir().join(format!(
            "zpack-sniff-jpeg-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::create_dir_all(&scratch);
        let photo = scratch.join("photo.jpeg");
        std::fs::write(&photo, [0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10]).unwrap();
        let mislabeled = scratch.join("photo.jpg");
        std::fs::write(&mislabeled, b"\x89PNG\r\n\x1a\n").unwrap();
        assert!(is_jpeg(&photo));
        assert!(!is_jpeg(&mislabeled), "改了名的 PNG 还是 PNG");
        assert!(!is_jpeg(&scratch.join("missing.jpg")));
        let _ = std::fs::remove_dir_all(&scratch);
    }

    /// 环境缺失不打扰：没说话、引擎没找到、预览不可用
    #[test]
    fn environment_failures_are_quiet() {
        for verdict in ["", "未找到 zpack 引擎", "预览不可用"] {
            assert_eq!(verdict_message("a.zip", verdict), None, "{verdict:?}");
        }
    }
}
