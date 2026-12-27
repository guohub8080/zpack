//! 页面与导航：侧栏上有哪些页、怎么分组、当前在哪一页，以及拖进窗口的文件该交给谁。

use std::path::PathBuf;

use nsh_core::prelude::*;

use crate::ui::icons::Icon;

/// 侧栏上的每一页（变体的顺序即侧栏分组里的顺序；处理台与设置不归分组）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Page {
    /// 默认首页
    #[default]
    Compress,
    Extract,
    Burn,
    Archive,
    MediaConvert,
    MediaCompress,
    AudioConvert,
    AudioCompress,
    ImageConvert,
    ImageCompress,
    ImageNew,
    PdfMerge,
    PdfExtract,
    Office,
    PdfRotate,
    PdfResize,
    Keys,
    Encrypt,
    Decrypt,
    Base64,
    Hash,
    Random,
    /// 处理台：钉在侧栏底角
    Tasks,
    /// 设置：跟着导航滚动，但不归任何分组
    Settings,
}

impl Page {
    /// 侧栏上的名字（也是页面标题）
    pub(crate) fn label(self) -> &'static str {
        match self {
            Page::Compress => "压缩台",
            Page::Extract => "解压台",
            Page::Burn => "刻录光盘",
            Page::Archive => "归档浏览",
            Page::MediaConvert => "视频转换",
            Page::MediaCompress => "视频压缩",
            Page::AudioConvert => "音频转换",
            Page::AudioCompress => "音频压缩",
            Page::ImageConvert => "图片转换",
            Page::ImageCompress => "图片压缩",
            Page::ImageNew => "新建图片",
            Page::PdfMerge => "PDF 合并",
            Page::PdfExtract => "PDF 提取页",
            Page::Office => "Office 转换",
            Page::PdfRotate => "PDF 旋转",
            Page::PdfResize => "页面尺寸",
            Page::Keys => "生成密钥",
            Page::Encrypt => "加密",
            Page::Decrypt => "解密",
            Page::Base64 => "Base64",
            Page::Hash => "文件哈希",
            Page::Random => "随机生成",
            Page::Tasks => "处理台",
            Page::Settings => "设置",
        }
    }

    /// 侧栏上的图标
    pub(crate) fn icon(self) -> Icon {
        match self {
            Page::Compress => Icon::Compress,
            Page::Extract | Page::PdfExtract => Icon::Extract,
            Page::Burn => Icon::Disc,
            Page::Archive => Icon::Archive,
            Page::MediaConvert | Page::MediaCompress => Icon::Video,
            Page::AudioConvert | Page::AudioCompress => Icon::Audio,
            Page::ImageConvert | Page::ImageCompress | Page::ImageNew => Icon::Image,
            Page::PdfMerge | Page::Office | Page::PdfRotate | Page::PdfResize => Icon::Doc,
            Page::Keys => Icon::Key,
            Page::Encrypt => Icon::Lock,
            Page::Decrypt => Icon::Unlock,
            Page::Base64 => Icon::Base64,
            Page::Hash => Icon::Hash,
            Page::Random => Icon::Dice,
            Page::Tasks => Icon::Tasks,
            Page::Settings => Icon::Settings,
        }
    }

    /// 页面在环境变量里的名字（开发辅助点名初始页用）
    pub(crate) fn env_name(self) -> &'static str {
        match self {
            Page::Compress => "compress",
            Page::Extract => "extract",
            Page::Burn => "burn",
            Page::Archive => "archive",
            Page::MediaConvert => "media-convert",
            Page::MediaCompress => "media-compress",
            Page::AudioConvert => "audio-convert",
            Page::AudioCompress => "audio-compress",
            Page::ImageConvert => "image-convert",
            Page::ImageCompress => "image-compress",
            Page::ImageNew => "image-new",
            Page::PdfMerge => "pdf-merge",
            Page::PdfExtract => "pdf-extract",
            Page::Office => "office",
            Page::PdfRotate => "pdf-rotate",
            Page::PdfResize => "pdf-resize",
            Page::Keys => "keys",
            Page::Encrypt => "encrypt",
            Page::Decrypt => "decrypt",
            Page::Base64 => "base64",
            Page::Hash => "hash",
            Page::Random => "random",
            Page::Tasks => "tasks",
            Page::Settings => "settings",
        }
    }

    /// 整页接不接拖进来的文件。工具页靠字段与选择框给输入——整页拖放会让文件落不到地方
    /// （加密 / 解密的输入文件是字段级的拖放目标）；处理台与设置不是工作页
    pub(crate) fn takes_files(self) -> bool {
        !matches!(
            self,
            Page::Keys
                | Page::Encrypt
                | Page::Decrypt
                | Page::Base64
                | Page::Random
                | Page::ImageNew
                | Page::Tasks
                | Page::Settings
        )
    }

    /// 不归分组的两页（单测拿它核对侧栏上每一页都在、钉住的不重复）
    #[cfg(test)]
    pub(crate) fn is_pinned(self) -> bool {
        matches!(self, Page::Tasks | Page::Settings)
    }
}

/// 一个分组：小标 + 它下面的页
pub(crate) struct Group {
    pub(crate) title: &'static str,
    pub(crate) pages: &'static [Page],
}

/// 侧栏的分组（顺序即侧栏顺序）
const GROUPS: &[Group] = &[
    Group {
        title: "归档",
        pages: &[Page::Compress, Page::Extract, Page::Burn, Page::Archive],
    },
    Group {
        title: "视频",
        pages: &[Page::MediaConvert, Page::MediaCompress],
    },
    Group {
        title: "音频",
        pages: &[Page::AudioConvert, Page::AudioCompress],
    },
    Group {
        title: "图片",
        pages: &[Page::ImageConvert, Page::ImageCompress, Page::ImageNew],
    },
    Group {
        title: "文档",
        pages: &[
            Page::PdfMerge,
            Page::PdfExtract,
            Page::Office,
            Page::PdfRotate,
            Page::PdfResize,
        ],
    },
    Group {
        title: "加密与编码",
        pages: &[
            Page::Keys,
            Page::Encrypt,
            Page::Decrypt,
            Page::Base64,
            Page::Hash,
            Page::Random,
        ],
    },
];

/// 侧栏的分组（给侧栏画）
pub(crate) fn groups() -> &'static [Group] {
    GROUPS
}

/// 当前在哪一页。每个界面一份，哪里的代码都读得到（处理台收到「全部完成」要跳页，
/// 拖进来的文件要看当前页）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct Route(pub(crate) Page);

/// 当前页
pub(crate) fn route() -> Signal<Route> {
    global::<Route>()
}

/// 开发辅助：启动时落在哪一页的名字（`ZPACK_GUI_PAGE=tasks`——截图核对用）
const PAGE_ENV: &str = "ZPACK_GUI_PAGE";

/// 开发辅助：`ZPACK_GUI_PAGE` 点名启动时落在哪一页（截图核对用）；没设、或名字认不得，
/// 就落在默认的压缩台
pub(crate) fn open_initial_page() {
    let Some(wanted) = std::env::var(PAGE_ENV).ok() else {
        return;
    };
    let Some(page) = ALL_PAGES.into_iter().find(|page| page.env_name() == wanted) else {
        log::warn!("{PAGE_ENV} 认不出这一页：{wanted}");
        return;
    };
    route().set(Route(page));
}

/// 开发辅助：启动时把这个路径当作拖进当前页的文件（`ZPACK_GUI_DROP=/path/to/a.zip`——
/// 拖放没法机器驱动，真窗口核对靠它；先按 [`open_initial_page`] 落页）。不设这个变量时
/// 什么都不做
const DROP_ENV: &str = "ZPACK_GUI_DROP";

/// 开发辅助：见 [`DROP_ENV`]
pub(crate) fn drop_initial_file() {
    let Some(dropped_path) = std::env::var_os(DROP_ENV) else {
        return;
    };
    dropped(vec![PathBuf::from(dropped_path)]);
}

/// 侧栏上的全部页面（按环境变量名找页用）
const ALL_PAGES: [Page; 24] = [
    Page::Compress,
    Page::Extract,
    Page::Burn,
    Page::Archive,
    Page::MediaConvert,
    Page::MediaCompress,
    Page::AudioConvert,
    Page::AudioCompress,
    Page::ImageConvert,
    Page::ImageCompress,
    Page::ImageNew,
    Page::PdfMerge,
    Page::PdfExtract,
    Page::Office,
    Page::PdfRotate,
    Page::PdfResize,
    Page::Keys,
    Page::Encrypt,
    Page::Decrypt,
    Page::Base64,
    Page::Hash,
    Page::Random,
    Page::Tasks,
    Page::Settings,
];

/// 文件正拖在内容区上：拖入遮罩的开关
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct DragOver(pub(crate) bool);

/// 拖入遮罩的开关
pub(crate) fn drag_over() -> Signal<DragOver> {
    global::<DragOver>()
}

/// 有文件拖进窗口：按当前页交给它
pub(crate) fn dropped(paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    let current = route().get_untracked().0;
    crate::pages::take_drop(current, paths);
}

/// `file:` URL → 本地路径：去掉 `file://` 与可能的主机名（`localhost` 或空），百分号编码还原，
/// 尾斜杠剥掉（Finder 拖目录的 URL 带尾 `/`，取文件名会切出空串）。读不出的一律跳过
pub(crate) fn paths_from_uris(uris: &[String]) -> Vec<PathBuf> {
    uris.iter().filter_map(|uri| path_from_uri(uri)).collect()
}

/// 一个 `file:` URL → 本地路径：走标准 `url::Url::to_file_path` 处理各平台盘符 / UNC / 编码，
/// 仅对尾斜杠做平台根目录安全裁剪（Finder 拖目录带尾 `/`），读不出或含残缺百分号编码一律跳过
fn path_from_uri(uri: &str) -> Option<PathBuf> {
    let trimmed_uri = uri.trim();
    let parsed = url::Url::parse(trimmed_uri).ok()?;
    if parsed.scheme() != "file" || has_invalid_percent_escape(parsed.path()) {
        return None;
    }
    // 裸 `file://` 或 `file://localhost` 不含路径段，`url` 会规范成 `"/"`；在 Unix 上不能误判成根目录
    if parsed.path() == "/" && (trimmed_uri.ends_with("://") || !trimmed_uri.ends_with('/')) {
        return None;
    }
    let path = parsed.to_file_path().ok()?;
    let text = path.to_string_lossy();
    let trimmed = crate::paths::trim_trailing_separator(&text);
    if trimmed.is_empty() {
        return None;
    }
    Some(PathBuf::from(trimmed))
}

/// 校验 URL 路径段里的 `%` 后是否都是合法两位十六进制（系统发出的合法 `file://` URL 里，
/// 文件名本身的 `%` 会被编成 `%25`，出现 `%zz` 说明 URL 写坏了）
fn has_invalid_percent_escape(path: &str) -> bool {
    let bytes = path.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%' {
            let valid_pair = bytes
                .get(idx + 1..idx + 3)
                .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit));
            if !valid_pair {
                return true;
            }
            idx += 3;
        } else {
            idx += 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 各类 `file:` URL 经 `url::Url::to_file_path` 还原为当前平台原生路径：中文与空格还原、尾斜杠剥掉
    #[test]
    fn file_uris_become_paths() {
        #[cfg(unix)]
        {
            let uris = [
                "file:///Users/me/a%20b.txt".to_owned(),
                "file://localhost/tmp/%E4%B8%AD%E6%96%87.zip".to_owned(),
                "file:///Users/me/folder/".to_owned(),
            ];
            assert_eq!(
                paths_from_uris(&uris),
                vec![
                    PathBuf::from("/Users/me/a b.txt"),
                    PathBuf::from("/tmp/中文.zip"),
                    PathBuf::from("/Users/me/folder"),
                ]
            );
        }
        #[cfg(windows)]
        {
            let uris = [
                "file:///C:/Users/user/a%20b.txt".to_owned(),
                "file:///D:/%E4%B8%AD%E6%96%87/folder/".to_owned(),
                "file:///E:/".to_owned(),
                "file://localhost/C:/docs/report.docx".to_owned(),
                "file://fileserver/share/a%20b.iso".to_owned(),
            ];
            assert_eq!(
                paths_from_uris(&uris),
                vec![
                    PathBuf::from(r"C:\Users\user\a b.txt"),
                    PathBuf::from(r"D:\中文\folder"),
                    PathBuf::from(r"E:\"),
                    PathBuf::from(r"C:\docs\report.docx"),
                    PathBuf::from(r"\\fileserver\share\a b.iso"),
                ]
            );
        }
    }

    /// 不是本地文件的 URL、写坏了的百分号编码都跳过，不拖垮整批
    #[test]
    fn other_uris_are_skipped() {
        #[cfg(unix)]
        let (valid_uri, expected_path) = ("file:///ok.txt", PathBuf::from("/ok.txt"));
        #[cfg(windows)]
        let (valid_uri, expected_path) = ("file:///C:/ok.txt", PathBuf::from(r"C:\ok.txt"));

        let uris = [
            "https://example.com/x".to_owned(),
            "file:///C:/a/%zz".to_owned(),
            "file:///a/%zz".to_owned(),
            "file://".to_owned(),
            valid_uri.to_owned(),
        ];
        assert_eq!(paths_from_uris(&uris), vec![expected_path]);
    }

    /// 侧栏上每一页都有名字和图标，没有哪一页掉在分组外、也没有哪一页出现两次
    #[test]
    fn every_page_is_listed_once() {
        let mut listed = Vec::new();
        for group in GROUPS {
            assert!(!group.pages.is_empty(), "{} 是空分组", group.title);
            for page in group.pages {
                assert!(!page.label().is_empty());
                assert!(!page.is_pinned(), "{} 不该在分组里", page.label());
                listed.push(*page);
            }
        }
        for page in ALL_PAGES {
            if page.is_pinned() {
                assert!(!listed.contains(&page), "{page:?} 是钉住的两页之一");
            } else {
                assert!(listed.contains(&page), "{page:?} 不在侧栏上");
            }
        }
        let mut unique = listed.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), listed.len(), "没有哪一页出现两次");
    }

    /// 整页拖放的范围：工具页与两个钉住的页不接，其余工作页都接
    #[test]
    fn drop_zones_are_the_working_pages() {
        let refuses = [
            Page::Keys,
            Page::Encrypt,
            Page::Decrypt,
            Page::Base64,
            Page::Random,
            Page::ImageNew,
            Page::Tasks,
            Page::Settings,
        ];
        for page in ALL_PAGES {
            assert_eq!(page.takes_files(), !refuses.contains(&page), "{page:?}");
        }
    }
}
