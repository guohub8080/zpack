//! 清单条目的体积。文件 stat 一次就定；目录要求和整棵树，先显示「计算中」，另起一次深查
//! （不卡界面也不卡进度——算完自己刷新）。只读不写。

use std::collections::HashSet;

use nsh_core::prelude::*;

use crate::background::spawn_detached;
use crate::format::human_size;

/// 目录体积还在算
const SIZING_LABEL: &str = "计算中";

/// 目录还没算出来、或算出来是空的
const FOLDER_LABEL: &str = "文件夹";

/// 每个条目的体积档案：已知的字节数，与还在算的那些
#[derive(Clone, Default, PartialEq)]
struct Sizes {
    known: std::collections::HashMap<String, u64>,
    sizing: HashSet<String>,
}

/// 清单条目的体积
#[derive(Clone, Copy)]
pub struct Sizer {
    sizes: Signal<Sizes>,
}

impl Sizer {
    /// 空的一份
    pub fn new() -> Self {
        Sizer {
            sizes: signal(Sizes::default()),
        }
    }

    /// 量一批路径：文件当场落定；目录记为「计算中」，深查放到阻塞线程上，算完再落
    pub fn measure(&self, paths: &[String]) {
        // 已经知道、或已经在算的不重复派
        let fresh: Vec<String> = self.sizes.with_untracked(|sizes| {
            paths
                .iter()
                .filter(|path| !sizes.known.contains_key(*path) && !sizes.sizing.contains(*path))
                .cloned()
                .collect()
        });
        if fresh.is_empty() {
            return;
        }
        let infos = crate::paths::measure(&fresh, false);
        self.sizes.update(|sizes| {
            for info in &infos {
                if info.is_dir {
                    sizes.sizing.insert(info.path.clone());
                } else if let Some(size) = info.size {
                    sizes.known.insert(info.path.clone(), size);
                }
            }
        });
        let folders: Vec<String> = infos
            .iter()
            .filter(|info| info.is_dir)
            .map(|info| info.path.clone())
            .collect();
        if folders.is_empty() {
            return;
        }
        let sizes = self.sizes;
        // 深查不随页面存亡：换了页回来清单还在，体积照样落定
        spawn_detached(async move {
            let deep = blocking(move || crate::paths::measure(&folders, true))
                .await
                .unwrap_or_default();
            sizes.update(|sizes| {
                for info in deep {
                    let path = info.path;
                    if let Some(size) = info.size {
                        sizes.known.insert(path.clone(), size);
                    }
                    sizes.sizing.remove(&path);
                }
            });
        });
    }

    /// 清单里已经不在的条目不再记着
    pub fn forget(&self, kept: &[String]) {
        self.sizes.update(|sizes| {
            sizes.known.retain(|path, _| kept.contains(path));
            sizes.sizing.retain(|path| kept.contains(path));
        });
    }

    /// 一个条目的体积标签（文件 = 人读体积；目录先是「计算中」，算完有内容给体积、空的叫文件夹）。
    /// 读了就跟着变
    pub fn label(self, path: String, is_dir: bool) -> impl Fn() -> String {
        let sizes = self.sizes;
        move || {
            sizes.with(|sizes| match sizes.known.get(&path).copied() {
                Some(size) if !is_dir || size > 0 => human_size(size),
                Some(_) => FOLDER_LABEL.to_owned(),
                None if is_dir => SIZING_LABEL.to_owned(),
                None => human_size(0),
            })
        }
    }

    /// 一批条目的体积和（还在算的目录按 0 计，算完自己刷新）
    pub fn total(&self, paths: &[String]) -> u64 {
        self.sizes.with(|sizes| {
            paths
                .iter()
                .filter_map(|path| sizes.known.get(path).copied())
                .sum()
        })
    }
}
