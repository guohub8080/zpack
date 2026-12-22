//! 压缩台的状态：清单与各项参数。信号都挂在一份 [`CompressState`] 上，由根组件建一份、经
//! context 交下去——换页时页面重做，状态还在。这里只有状态与改它的动作，画面在 view.rs。

use std::path::PathBuf;

use nsh_core::prelude::*;

use super::plan::{self, DEFAULT_LEVEL, Format, PasswordMode, VolumeMode};
use crate::sizing::Sizer;
use crate::ui::fields::LocationField;

/// 压缩台的状态
#[derive(Clone, Copy)]
pub struct CompressState {
    /// 清单：顺序即包内顺序
    pub inputs: Signal<Vec<String>>,
    /// 清单条目的体积
    pub sizes: Sizer,
    /// 包名（用户改过的）；空 = 跟着清单走
    pub name: Signal<String>,
    /// 用户改过包名之后不再跟着清单走
    name_dirty: Signal<bool>,
    /// 保存位置（用户填的）；没填 = 默认（首输入所在目录）
    pub out_dir: LocationField,
    pub format: Signal<Format>,
    /// 压缩级别 0–9
    pub level: Signal<u8>,
    pub password_mode: Signal<PasswordMode>,
    /// 密码：只在内存里，不落盘、不记日志
    pub password: Signal<String>,
    pub volume_mode: Signal<VolumeMode>,
    /// 自定义分卷体积
    pub volume: Signal<String>,
    /// 高级设置是否展开
    pub advanced_open: Signal<bool>,
}

impl CompressState {
    /// 一份缺省的状态：ZIP、级别 6、不分卷、无密码
    pub fn new() -> Self {
        CompressState {
            inputs: signal(Vec::new()),
            sizes: Sizer::new(),
            name: signal(String::new()),
            name_dirty: signal(false),
            out_dir: LocationField::new(),
            format: signal(Format::Zip),
            level: signal(DEFAULT_LEVEL),
            password_mode: signal(PasswordMode::None),
            password: signal(String::new()),
            volume_mode: signal(VolumeMode::None),
            volume: signal(String::new()),
            advanced_open: signal(false),
        }
    }

    /// 包名：用户改过就用它的，否则跟着清单走（换了首输入、挪了顺序都跟着变）
    pub fn package_name(&self) -> Memo<String> {
        let (inputs, name, name_dirty) = (self.inputs, self.name, self.name_dirty);
        computed(move || {
            if name_dirty.get() {
                name.with(String::clone)
            } else {
                plan::default_name(&inputs.with(Vec::clone))
            }
        })
    }

    /// 用户改包名：换行符剥掉（路径里进换行就是坏名字）；与默认名一样就不算改过
    pub fn set_name(&self, text: String) {
        let text = text.replace(['\n', '\r'], "");
        let default = plan::default_name(&self.inputs.with_untracked(Vec::clone));
        self.name_dirty.set(!text.is_empty() && text != default);
        self.name.set(text);
    }

    /// 往清单里加：尾斜杠剥掉（Finder 拖目录的地址带尾 `/`）、重复的不加
    pub fn add(&self, paths: Vec<PathBuf>) {
        let fresh = self.inputs.with_untracked(|inputs| {
            let mut fresh: Vec<String> = Vec::new();
            for path in paths {
                let text = path.to_string_lossy();
                let path = crate::paths::trim_trailing_separator(&text).to_owned();
                if !path.is_empty()
                    && path != "/"
                    && !inputs.contains(&path)
                    && !fresh.contains(&path)
                {
                    fresh.push(path);
                }
            }
            fresh
        });
        if fresh.is_empty() {
            return;
        }
        self.sizes.measure(&fresh);
        self.inputs.update(|inputs| inputs.extend(fresh));
    }

    /// 从清单里移出一项
    pub fn remove(&self, path: &str) {
        self.inputs
            .update(|inputs| inputs.retain(|input| input != path));
        self.forget_sizes();
    }

    /// 清空清单，回到空态；格式、级别这些选项保留
    pub fn clear(&self) {
        self.inputs.set(Vec::new());
        self.sizes.forget(&[]);
        self.name.set(String::new());
        self.name_dirty.set(false);
        self.out_dir.clear();
        self.password.set(String::new());
        self.password_mode.set(PasswordMode::None);
        self.volume_mode.set(VolumeMode::None);
        self.volume.set(String::new());
    }

    /// 清单里把第 `from` 项挪到第 `to` 项的位置上
    pub fn reorder(&self, from: usize, to: usize) {
        self.inputs.update(|inputs| {
            plan::move_item(inputs, from, to);
        });
    }

    /// 已经不在清单里的条目不再记着体积
    fn forget_sizes(&self) {
        self.sizes.forget(&self.inputs.with_untracked(Vec::clone));
    }
}
