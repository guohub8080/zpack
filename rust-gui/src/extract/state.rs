//! 解压台的状态：选定的归档、引擎的体检结果、解压位置与密码。信号都挂在一份 [`ExtractState`] 上，
//! 由根组件建一份、经 context 交下去——换页时页面重做，状态还在。这里只有状态与改它的动作，
//! 画面在 view.rs。

use std::path::PathBuf;

use nsh_core::prelude::*;
use nsh_longbridge::{ToastKind, toast};

use super::plan::{self, Inspect};
use crate::paths::file_name;
use crate::sizing::Sizer;
use crate::tasks;
use crate::ui::fields::LocationField;

/// 解压台的状态
#[derive(Clone, Copy)]
pub struct ExtractState {
    /// 选定的归档；空 = 还没选（空态）
    pub archive: Signal<String>,
    /// 归档本体的体积
    pub sizes: Sizer,
    /// 引擎的体检结果；选定之后、结果回来之前是 None（「识别中…」）
    pub info: Signal<Option<Inspect>>,
    /// 解压位置（用户填的）；没填 = 智能解压到归档旁
    pub out_dir: LocationField,
    /// 解压密码：只在内存里，不落盘、不记日志
    pub password: Signal<String>,
}

impl ExtractState {
    /// 空的一份（还没选归档）
    pub fn new() -> Self {
        ExtractState {
            archive: signal(String::new()),
            sizes: Sizer::new(),
            info: signal(None),
            out_dir: LocationField::new(),
            password: signal(String::new()),
        }
    }

    /// 拖进窗口 / 选择框选中的一批路径：取头一个不是文件夹的（解压台一次只解一档）。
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

    /// 选定归档并请引擎体检。换归档就把解压位置与密码重置——上一档的密码不留给下一档
    pub fn set_archive(&self, path: String) {
        let path = crate::paths::trim_trailing_separator(&path).to_owned();
        if path.is_empty() || path == "/" {
            return;
        }
        self.sizes.forget(&[]);
        self.archive.set(path.clone());
        self.out_dir.clear();
        self.password.set(String::new());
        self.info.set(None);
        self.sizes.measure(std::slice::from_ref(&path));
        self.inspect(path);
    }

    /// 清空选档，回到空态（移出钮与「取消解压」共用）
    pub fn clear(&self) {
        self.archive.set(String::new());
        self.info.set(None);
        self.out_dir.clear();
        self.password.set(String::new());
        self.sizes.forget(&[]);
    }

    /// 请引擎体检（`zpack info`）。结果回来时归档已经换了（或已经清空）就丢弃过期结果；
    /// 引擎的判语浮出成提示
    fn inspect(&self, path: String) {
        let (archive, info) = (self.archive, self.info);
        let volumes = plan::count_volumes(&path);
        tasks::run_brief(
            vec!["info".to_owned(), path.clone()],
            None,
            move |outcome| {
                if archive.with_untracked(|current| *current != path) {
                    return;
                }
                let inspect = match outcome {
                    Ok(reply) => plan::inspect_of(Ok(&reply), volumes),
                    Err(reason) => plan::inspect_of(Err(&tasks::spawn_failure(&reason)), volumes),
                };
                let verdict = inspect.error.clone();
                info.set(Some(inspect));
                crate::sniff::toast_engine_verdict(file_name(&path), &verdict);
            },
        );
    }
}
