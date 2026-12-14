//! 设置：壳自己记着的几项偏好（外观、任务成功后的动作）。不进引擎，落在 NSH 的 Storage 里
//! （应用的数据目录，按 nsh.json 的 id 存放）。

use nsh_core::prelude::*;

/// 落盘的键
const STORAGE_KEY: &str = "settings";

/// 外观来源的三种写法（落盘用的名字）
const THEME_SYSTEM: &str = "system";
const THEME_LIGHT: &str = "light";
const THEME_DARK: &str = "dark";

/// 完成后动作的两种写法
const DONE_NOTHING: &str = "nothing";
const DONE_OPEN_FOLDER: &str = "open-folder";

/// 任务成功后的动作（压缩台与解压台共用，一处改两处同步）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DonePolicy {
    /// 什么都不做
    Nothing,
    /// 在文件管理器里打开产物所在的目录
    OpenFolder,
}

impl DonePolicy {
    /// 下拉里的名字
    pub(crate) fn label(self) -> &'static str {
        match self {
            DonePolicy::Nothing => "无动作",
            DonePolicy::OpenFolder => "打开文件夹",
        }
    }

    /// 全部选项（下拉的顺序）
    pub(crate) const ALL: [DonePolicy; 2] = [DonePolicy::Nothing, DonePolicy::OpenFolder];

    /// 落盘（与下拉的值共用的名字）
    pub(crate) fn stored_name(self) -> &'static str {
        match self {
            DonePolicy::Nothing => DONE_NOTHING,
            DonePolicy::OpenFolder => DONE_OPEN_FOLDER,
        }
    }

    /// 落盘名 → 动作；认不出是 None
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            DONE_NOTHING => Some(DonePolicy::Nothing),
            DONE_OPEN_FOLDER => Some(DonePolicy::OpenFolder),
            _ => None,
        }
    }
}

/// 外观来源的落盘名
fn theme_name(appearance: Appearance) -> &'static str {
    match appearance {
        Appearance::Light => THEME_LIGHT,
        Appearance::Dark => THEME_DARK,
        _ => THEME_SYSTEM,
    }
}

fn theme_from_name(name: &str) -> Option<Appearance> {
    match name {
        THEME_SYSTEM => Some(Appearance::System),
        THEME_LIGHT => Some(Appearance::Light),
        THEME_DARK => Some(Appearance::Dark),
        _ => None,
    }
}

/// 壳的偏好
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Settings {
    /// 深浅色跟随系统还是强制
    pub theme_mode: Appearance,
    /// 任务成功后的动作
    pub done_policy: DonePolicy,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme_mode: Appearance::System,
            done_policy: DonePolicy::Nothing,
        }
    }
}

impl Settings {
    /// 从盘上读：读不出、认不得的项回落缺省
    fn load() -> Self {
        let Some(raw) = nsh_core::storage::Storage::get_item(STORAGE_KEY) else {
            return Settings::default();
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return Settings::default();
        };
        Settings {
            theme_mode: value["theme"]
                .as_str()
                .and_then(theme_from_name)
                .unwrap_or(Appearance::System),
            done_policy: value["donePolicy"]
                .as_str()
                .and_then(DonePolicy::from_name)
                .unwrap_or(DonePolicy::Nothing),
        }
    }

    fn save(self) {
        let value = serde_json::json!({
            "theme": theme_name(self.theme_mode),
            "donePolicy": self.done_policy.stored_name(),
        });
        // 写不进去只影响下次启动时的记忆，不值得打断用户
        if let Err(error) = nsh_core::storage::Storage::set_item(STORAGE_KEY, value.to_string()) {
            log::warn!("设置写不进盘：{error}");
        }
    }
}

/// 偏好的持有者：根组件建界面时读一次盘、交下去。`Copy`，页面在建界面时取用并留住
#[derive(Clone, Copy)]
pub(crate) struct SettingsStore {
    current: Signal<Settings>,
}

impl SettingsStore {
    /// 读盘建一份（根组件里调一次）
    pub(crate) fn load() -> Self {
        SettingsStore {
            current: signal(Settings::load()),
        }
    }

    /// 当前的偏好
    pub(crate) fn get(self) -> Settings {
        self.current.get_untracked()
    }

    /// 当前的偏好（读了就跟着变）
    pub(crate) fn theme_mode(self) -> Memo<Appearance> {
        computed(move || self.current.get().theme_mode)
    }

    /// 当前完成后动作（读了就跟着变）
    pub(crate) fn done_policy(self) -> Memo<DonePolicy> {
        computed(move || self.current.get().done_policy)
    }

    /// 换外观来源：立刻生效并落盘
    pub(crate) fn set_theme_mode(self, appearance: Appearance) {
        self.current
            .update(|settings| settings.theme_mode = appearance);
        set_color_scheme(appearance);
        self.get().save();
    }

    /// 换完成后动作并落盘
    pub(crate) fn set_done_policy(self, policy: DonePolicy) {
        self.current
            .update(|settings| settings.done_policy = policy);
        self.get().save();
    }
}

/// 应用启动时按记着的外观来源来
pub(crate) fn apply_stored_appearance(store: SettingsStore) {
    set_color_scheme(store.get().theme_mode);
}
