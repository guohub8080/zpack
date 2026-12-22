//! 刻录光盘页的状态：清单、刻录机与各项参数。信号都挂在一份 [`BurnState`] 上，由根组件建一份、经
//! context 交下去——换页时页面重做，状态还在。这里只有状态与改它的动作，画面在 view.rs。

use std::path::PathBuf;

use nsh_core::prelude::*;
use nsh_longbridge::{ToastKind, toast};

use super::plan::{self, Device, WriteMode};
use crate::sizing::Sizer;
use crate::tasks;

/// 数刻录机的命令（`zpack burn devices`：只枚举，不刻）
const DEVICES_COMMAND: [&str; 2] = [plan::BURN_COMMAND, "devices"];

/// 刻录光盘页的状态
#[derive(Clone, Copy)]
pub struct BurnState {
    /// 清单：顺序即刻进光盘的顺序
    pub inputs: Signal<Vec<String>>,
    /// 清单条目的体积
    pub sizes: Sizer,
    /// 上一次数到的刻录机（`zpack burn devices`）
    pub devices: Signal<Vec<Device>>,
    /// 上一次数失败的原因；空串 = 没失败
    pub device_error: Signal<String>,
    /// 正在数
    pub probing: Signal<bool>,
    /// 选中的刻录机的序号（`--device` 的值）；清单里没有它时按第一台算
    pub chosen: Signal<usize>,
    pub mode: Signal<WriteMode>,
    /// 速度档（[`plan::SPEEDS`] 的下标；0 = 自动）
    pub speed: Signal<usize>,
    /// 先擦空再烧（只对擦得动的盘生效）
    pub blank: Signal<bool>,
    /// 卷标；空 = 引擎自己定（取文件夹的名字）
    pub volume_id: Signal<String>,
}

impl BurnState {
    /// 一份缺省的状态：可追加、自动速度、不擦空
    pub fn new() -> Self {
        BurnState {
            inputs: signal(Vec::new()),
            sizes: Sizer::new(),
            devices: signal(Vec::new()),
            device_error: signal(String::new()),
            probing: signal(false),
            chosen: signal(0),
            mode: signal(WriteMode::Multi),
            speed: signal(0),
            blank: signal(false),
            volume_id: signal(String::new()),
        }
    }

    /// 往清单里加：尾斜杠剥掉（Finder 拖目录的地址带尾 `/`）、重复的不加；镜像只能单独一个，
    /// 与清单里的东西凑不到一块的不收、说一声（[`plan::admit`]）
    pub fn add(&self, paths: Vec<PathBuf>) {
        let incoming: Vec<String> = paths
            .iter()
            .map(|path| {
                let text = path.to_string_lossy();
                crate::paths::trim_trailing_separator(&text).to_owned()
            })
            .filter(|path| !path.is_empty() && path != "/")
            .collect();
        if incoming.is_empty() {
            return;
        }
        let (fresh, refused) = self
            .inputs
            .with_untracked(|inputs| plan::admit(inputs, &incoming));
        if !refused.is_empty() {
            toast(plan::refusal_note(&refused))
                .kind(ToastKind::Error)
                .show();
        }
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
        // 已经不在清单里的条目不再记着体积
        self.sizes.forget(&self.inputs.with_untracked(Vec::clone));
    }

    /// 清空清单；卷标与擦空跟着清单走，一并清掉。写入模式、速度与选中的刻录机保留
    pub fn clear(&self) {
        self.inputs.set(Vec::new());
        self.sizes.forget(&[]);
        self.blank.set(false);
        self.volume_id.set(String::new());
    }

    /// 清单里把第 `from` 项挪到第 `to` 项的位置上
    pub fn reorder(&self, from: usize, to: usize) {
        self.inputs.update(|inputs| {
            crate::compress::plan::move_item(inputs, from, to);
        });
    }

    /// 数一遍本机的刻录机（进页面与点「刷新」时）。上一回数到的先留着、数完再换；数失败了
    /// 原因留在 `device_error`，上一回的清单照样能用
    pub fn probe(self) {
        self.probing.set(true);
        tasks::run_brief(
            DEVICES_COMMAND
                .iter()
                .map(|word| (*word).to_owned())
                .collect(),
            None,
            move |outcome| {
                match outcome {
                    Ok(reply) => match plan::devices_from(&reply) {
                        Ok(devices) => {
                            self.devices.set(devices);
                            self.device_error.set(String::new());
                        }
                        Err(reason) => self.device_error.set(reason),
                    },
                    Err(reason) => self.device_error.set(reason),
                }
                self.probing.set(false);
            },
        );
    }

    /// 此刻选中的刻录机：清单里没有那个序号时按第一台算；一台都没有是 None
    pub fn selected(&self) -> Option<Device> {
        self.devices.with(|devices| {
            devices
                .iter()
                .find(|device| device.index == self.chosen.get())
                .or_else(|| devices.first())
                .cloned()
        })
    }

    /// 这一趟擦不擦：勾了「先擦空再烧」，而且选中的盘擦得动
    pub fn erases(&self) -> bool {
        self.blank.get() && self.selected().is_some_and(|device| device.erasable())
    }
}
