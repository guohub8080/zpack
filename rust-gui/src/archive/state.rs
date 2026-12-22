//! 归档浏览的状态：选定的归档、引擎列出的内容清单、校验的结论、密码与筛选词。信号都挂在一份
//! [`ArchiveState`] 上，由根组件建一份、经 context 交下去——换页时页面重做，状态还在。
//! 这里只有状态与改它的动作，画面在 view.rs。

use std::path::PathBuf;
use std::time::Duration;

use nsh_core::prelude::*;
use nsh_longbridge::{ToastKind, toast};

use super::plan::{self, Check, Listing};
use crate::paths::file_name;
use crate::sizing::Sizer;
use crate::tasks;

/// 打完密码停手多久再重新列一遍（边打边列，每敲一个字都白跑一遍）
const RELIST_DEBOUNCE: Duration = Duration::from_millis(350);

/// 归档浏览的状态
#[derive(Clone, Copy)]
pub struct ArchiveState {
    /// 选定的归档；空 = 还没选（空态）
    pub archive: Signal<String>,
    /// 归档本体的体积
    pub sizes: Sizer,
    /// 引擎列出的内容清单；选定之后、结果回来之前是 None（「读取中…」）
    pub listing: Signal<Option<Listing>>,
    /// 校验的结论
    pub check: Signal<Check>,
    /// 密码：加密头的归档（7z / rar）没密码连条目都列不出；只在内存里，不落盘、不记日志
    pub password: Signal<String>,
    /// 内容清单的筛选词
    pub query: Signal<String>,
    /// 第几轮：换了归档、改了密码都加一。回来的结果带着发起时的轮次，对不上就是过期的
    generation: Signal<u64>,
}

impl ArchiveState {
    /// 空的一份（还没选归档）
    pub fn new() -> Self {
        ArchiveState {
            archive: signal(String::new()),
            sizes: Sizer::new(),
            listing: signal(None),
            check: signal(Check::Idle),
            password: signal(String::new()),
            query: signal(String::new()),
            generation: signal(0),
        }
    }

    /// 拖进窗口 / 选择框选中的一批路径：取头一个不是文件夹的（一次只看一档）。
    /// 全是文件夹就说一声——引擎对文件夹只会报「无法识别」，不如当面讲明白
    pub fn take_paths(&self, paths: Vec<PathBuf>) {
        let Some(first) = paths.first() else {
            return;
        };
        let Some(archive) = paths.iter().find(|path| !path.is_dir()) else {
            toast(format!(
                "{} 是文件夹，不是压缩包",
                file_name(&first.to_string_lossy())
            ))
            .kind(ToastKind::Error)
            .show();
            return;
        };
        self.set_archive(archive.to_string_lossy().into_owned());
    }

    /// 选定归档并请引擎列内容。换归档就把密码、筛选词与上一档的校验结论重置
    pub fn set_archive(&self, path: String) {
        let path = crate::paths::trim_trailing_separator(&path).to_owned();
        if path.is_empty() || path == "/" {
            return;
        }
        self.sizes.forget(&[]);
        self.archive.set(path.clone());
        self.password.set(String::new());
        self.query.set(String::new());
        self.listing.set(None);
        self.check.set(Check::Idle);
        self.sizes.measure(std::slice::from_ref(&path));
        self.bump();
        self.relist();
    }

    /// 清空选档，回到空态（移出徽章与「清除」共用）
    pub fn clear(&self) {
        self.archive.set(String::new());
        self.listing.set(None);
        self.check.set(Check::Idle);
        self.password.set(String::new());
        self.query.set(String::new());
        self.sizes.forget(&[]);
    }

    /// 改密码：上一档密码下的校验结论作废；停手之后重新列一遍（加密头的归档给了密码才列得出）
    pub fn set_password(self, text: String) {
        self.password.set(text);
        self.check.set(Check::Idle);
        let generation = self.bump();
        // 这一段要活到定时器响——换过页也照常列，所以挂在没有主人的 owner 上
        Owner::detached().run(|| {
            set_timeout(RELIST_DEBOUNCE, move || {
                // 停手之前又打了字：这一轮作废，后面那一轮会自己再列
                if self.generation.with_untracked(|current| *current) != generation {
                    return;
                }
                self.relist();
            });
        });
    }

    /// 改筛选词（只影响画哪些行，不惊动引擎）
    pub fn set_query(&self, text: String) {
        self.query.set(text);
    }

    /// 请引擎列内容（`zpack list`）。结果回来时归档已经换了（或之后又发过一轮）就丢弃过期结果；
    /// 引擎的判语浮出成提示——「这种格式没有内容清单」不算错，不提示
    pub fn relist(self) {
        let archive = self.archive.with_untracked(String::clone);
        if archive.is_empty() {
            return;
        }
        let password = self.password.with_untracked(String::clone);
        let generation = self.generation.with_untracked(|generation| *generation);
        tasks::run_brief(
            plan::arguments(plan::LIST_COMMAND, &archive, &password),
            None,
            move |outcome| {
                if self.is_stale(&archive, generation) {
                    return;
                }
                let listing = match &outcome {
                    Ok(reply) => plan::listing_of(Ok(reply)),
                    Err(reason) => plan::listing_of(Err(&tasks::spawn_failure(reason))),
                };
                let verdict = if listing.has_no_listing() {
                    String::new()
                } else {
                    listing.error.clone()
                };
                self.listing.set(Some(listing));
                crate::sniff::toast_engine_verdict(file_name(&archive), &verdict);
            },
        );
    }

    /// 请引擎校验（`zpack test`）：结论落回页面上。换了归档或密码之后回来的结论作废——
    /// 那一刻校验行已经回到没校验过的样子，按钮照旧点得动
    pub fn run_check(self) {
        let archive = self.archive.with_untracked(String::clone);
        if archive.is_empty() {
            return;
        }
        self.check.set(Check::Running);
        let password = self.password.with_untracked(String::clone);
        let generation = self.generation.with_untracked(|generation| *generation);
        tasks::run_brief(
            plan::arguments(plan::TEST_COMMAND, &archive, &password),
            None,
            move |outcome| {
                if self.is_stale(&archive, generation) {
                    return;
                }
                let check = match &outcome {
                    Ok(reply) => plan::check_of(Ok(reply)),
                    Err(reason) => plan::check_of(Err(&tasks::spawn_failure(reason))),
                };
                self.check.set(check);
            },
        );
    }

    /// 新一轮：之后回来的旧结果都算过期；返回这一轮的轮次
    fn bump(&self) -> u64 {
        let generation = self.generation.with_untracked(|generation| *generation) + 1;
        self.generation.set(generation);
        generation
    }

    /// 这份结果还作数吗：归档换了，或者发起之后又发过一轮
    fn is_stale(self, archive: &str, generation: u64) -> bool {
        self.archive.with_untracked(|current| current != archive)
            || self
                .generation
                .with_untracked(|current| *current != generation)
    }
}
