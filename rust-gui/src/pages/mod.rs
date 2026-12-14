//! 页面：壳右边的那一页。[`page`] 按当前页分发；[`take_drop`] 是整页拖放的入口——拖进窗口的
//! 文件按当前页交给它。

use std::path::PathBuf;

use nsh_core::prelude::*;
use nsh_longbridge::toast;

use crate::archive::{self, ArchiveState};
use crate::burn::{self, BurnState};
use crate::compress::{self, CompressState};
use crate::convert::{
    self, AudioCompressState, AudioConvertState, ImageCompressState, ImageConvertState,
    OfficeState, PdfExtractState, PdfMergeState, PdfResizeState, PdfRotateState,
    VideoCompressState, VideoConvertState,
};
use crate::extract::{self, ExtractState};
use crate::nav::Page;
use crate::sniff::ContentKind;
use crate::toolbox::{self, HashState};

mod console;
mod settings_page;

/// 当前页的内容。侧栏上的每一页都在这里有一行——少写一行编译不过
pub(crate) fn page(page: Page) -> AnyElement {
    match page {
        Page::Compress => compress::view::page().into_element(),
        Page::Extract => extract::view::page().into_element(),
        Page::Burn => burn::view::page().into_element(),
        Page::Archive => archive::view::page().into_element(),
        Page::MediaConvert => convert::media::video_convert_page().into_element(),
        Page::MediaCompress => convert::media::video_compress_page().into_element(),
        Page::AudioConvert => convert::media::audio_convert_page().into_element(),
        Page::AudioCompress => convert::media::audio_compress_page().into_element(),
        Page::Keys => toolbox::keys::page().into_element(),
        Page::Encrypt => toolbox::cipher::page(toolbox::cipher::Direction::Encrypt).into_element(),
        Page::Decrypt => toolbox::cipher::page(toolbox::cipher::Direction::Decrypt).into_element(),
        Page::Base64 => toolbox::base64::page().into_element(),
        Page::Hash => toolbox::hash::page().into_element(),
        Page::Random => toolbox::random::page().into_element(),
        Page::ImageConvert => convert::image::convert_page().into_element(),
        Page::ImageCompress => convert::image::compress_page().into_element(),
        Page::ImageNew => convert::image::new_page().into_element(),
        Page::PdfMerge => convert::pdf::merge_page().into_element(),
        Page::PdfExtract => convert::pdf::extract_page().into_element(),
        Page::Office => convert::office::page().into_element(),
        Page::PdfRotate => convert::pdf::rotate_page().into_element(),
        Page::PdfResize => convert::pdf::resize_page().into_element(),
        Page::Tasks => console::page().into_element(),
        Page::Settings => settings_page::page().into_element(),
    }
}

/// 这一刻接不接拖进来的文件：工作页才接（工具页靠字段给输入，拖了没处放）
pub(crate) fn takes_drop(page: Page) -> bool {
    page.takes_files()
}

/// 有文件拖进窗口：按当前页交给它
pub(crate) fn take_drop(page: Page, paths: Vec<PathBuf>) {
    if paths.is_empty() || !takes_drop(page) {
        return;
    }
    match page {
        Page::Compress => {
            if let Some(state) = use_context::<CompressState>() {
                state.add(paths);
            }
        }
        Page::ImageCompress => state_of::<ImageCompressState>().add(paths),
        Page::ImageConvert => take_first(paths, |path| {
            state_of::<ImageConvertState>().set_source(path)
        }),
        Page::Extract => {
            if let Some(state) = use_context::<ExtractState>() {
                state.take_paths(paths);
            }
        }
        Page::Archive => state_of::<ArchiveState>().take_paths(paths),
        Page::Burn => {
            if let Some(state) = use_context::<BurnState>() {
                state.add(paths);
            }
        }
        Page::Hash => {
            if let Some(state) = use_context::<HashState>() {
                state.add_files(paths);
            }
        }
        Page::PdfMerge => {
            if let Some(state) = use_context::<PdfMergeState>() {
                state.add(paths);
            }
        }
        Page::PdfExtract => {
            take_first(paths, |path| state_of::<PdfExtractState>().set_source(path))
        }
        Page::Office => take_first(paths, |path| {
            state_of::<OfficeState>()
                .source
                .set(path, ContentKind::Office);
        }),
        Page::PdfRotate => take_first(paths, |path| state_of::<PdfRotateState>().set_source(path)),
        Page::PdfResize => take_first(paths, |path| state_of::<PdfResizeState>().set_source(path)),
        Page::MediaConvert => take_first(paths, |path| {
            state_of::<VideoConvertState>().set_source(path)
        }),
        Page::MediaCompress => take_first(paths, |path| {
            state_of::<VideoCompressState>().set_source(path)
        }),
        Page::AudioConvert => take_first(paths, |path| {
            state_of::<AudioConvertState>().set_source(path)
        }),
        Page::AudioCompress => take_first(paths, |path| {
            state_of::<AudioCompressState>().set_source(path)
        }),
        _ => {}
    }
}

/// context 里该页的状态（状态由根组件交下来，一定在）
fn state_of<T: Clone + 'static>() -> T {
    use_context::<T>().expect("页面的状态由根组件交下来")
}

/// 一次只处理一个文件的页：一批里取头一个；拖进来好几个时说一声只取了第一个
fn take_first(paths: Vec<PathBuf>, choose: impl FnOnce(String)) {
    let mut paths = paths.into_iter();
    let Some(first) = paths.next() else {
        return;
    };
    if paths.next().is_some() {
        toast("这一页一次处理一个文件，已取第一个").show();
    }
    choose(first.to_string_lossy().into_owned());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 接文件的范围：搬完的工作页接；工具页、两个钉住的页不接
    #[test]
    fn only_working_pages_take_drops() {
        assert!(takes_drop(Page::Compress));
        assert!(takes_drop(Page::Extract));
        assert!(takes_drop(Page::Burn), "刻录页靠清单收文件、文件夹与镜像");
        assert!(takes_drop(Page::Archive), "归档浏览一次看一档");
        assert!(takes_drop(Page::Hash), "文件哈希靠清单收文件");
        for page in [
            Page::PdfMerge,
            Page::PdfExtract,
            Page::Office,
            Page::PdfRotate,
            Page::PdfResize,
            Page::ImageConvert,
            Page::ImageCompress,
            Page::MediaConvert,
            Page::MediaCompress,
            Page::AudioConvert,
            Page::AudioCompress,
        ] {
            assert!(takes_drop(page), "{page:?}");
        }
        for page in [
            Page::Encrypt,
            Page::Decrypt,
            Page::Keys,
            Page::Base64,
            Page::Random,
            Page::ImageNew,
            Page::Tasks,
            Page::Settings,
        ] {
            assert!(!takes_drop(page), "{page:?}");
        }
    }
}
