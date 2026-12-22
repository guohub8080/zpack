//! 设置：壳自己记着的几项偏好（外观、界面缩放、任务成功后的动作）。不进引擎，落在 NSH 的
//! Storage 里（应用的数据目录，按 nsh.json 的 id 存放）。

use nsh_core::platform::Os;
use nsh_core::prelude::*;

/// 落盘的键
const STORAGE_KEY: &str = "settings";

/// 外观来源的三种写法（落盘用的名字）
const THEME_SYSTEM: &str = "system";
const THEME_LIGHT: &str = "light";
const THEME_DARK: &str = "dark";

/// 界面缩放的四档落盘名
const SCALE_100: &str = "100";
const SCALE_115: &str = "115";
const SCALE_125: &str = "125";
const SCALE_140: &str = "140";

/// 完成后动作的两种写法
const DONE_NOTHING: &str = "nothing";
const DONE_OPEN_FOLDER: &str = "open-folder";

/// 界面整体缩放档位（设置页段选 + `Ctrl/Cmd + +/-/0` 快捷键共用）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum UiScale {
    #[default]
    Scale100,
    Scale115,
    Scale125,
    Scale140,
}

impl UiScale {
    /// 全部档位（段选与快捷键增减的顺序）
    pub(crate) const ALL: [UiScale; 4] = [
        UiScale::Scale100,
        UiScale::Scale115,
        UiScale::Scale125,
        UiScale::Scale140,
    ];

    /// 段选上的名字（顺序与 [`Self::ALL`] 一致）
    pub(crate) const LABELS: [&'static str; 4] = ["100%", "115%", "125%", "140%"];

    /// 平台缺省档位：Windows 默认 115%（13px 正文在 Windows 屏上偏小），其余平台 100%
    pub(crate) fn default_for_os(platform_os: Os) -> Self {
        match platform_os {
            Os::Windows => UiScale::Scale115,
            _ => UiScale::Scale100,
        }
    }

    /// 当前运行环境的缺省档位
    pub(crate) fn default_for_current_os() -> Self {
        Self::default_for_os(os())
    }

    /// 缩放倍率
    pub(crate) fn factor(self) -> f32 {
        match self {
            UiScale::Scale100 => 1.0,
            UiScale::Scale115 => 1.15,
            UiScale::Scale125 => 1.25,
            UiScale::Scale140 => 1.4,
        }
    }

    /// 在 [`Self::ALL`] 中的下标
    pub(crate) fn index(self) -> usize {
        match self {
            UiScale::Scale100 => 0,
            UiScale::Scale115 => 1,
            UiScale::Scale125 => 2,
            UiScale::Scale140 => 3,
        }
    }

    /// 下标 → 档位
    pub(crate) fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    /// 放大一档（已在最大档则不变）
    pub(crate) fn step_up(self) -> Self {
        Self::ALL[(self.index() + 1).min(Self::ALL.len() - 1)]
    }

    /// 缩小一档（已在最小档则不变）
    pub(crate) fn step_down(self) -> Self {
        Self::ALL[self.index().saturating_sub(1)]
    }

    /// 落盘名
    pub(crate) fn stored_name(self) -> &'static str {
        match self {
            UiScale::Scale100 => SCALE_100,
            UiScale::Scale115 => SCALE_115,
            UiScale::Scale125 => SCALE_125,
            UiScale::Scale140 => SCALE_140,
        }
    }

    /// 落盘名 → 档位；认不出是 None
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            SCALE_100 => Some(UiScale::Scale100),
            SCALE_115 => Some(UiScale::Scale115),
            SCALE_125 => Some(UiScale::Scale125),
            SCALE_140 => Some(UiScale::Scale140),
            _ => None,
        }
    }
}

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
    /// 界面整体缩放档位
    pub ui_scale: UiScale,
    /// 任务成功后的动作
    pub done_policy: DonePolicy,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme_mode: Appearance::System,
            ui_scale: UiScale::Scale100,
            done_policy: DonePolicy::Nothing,
        }
    }
}

impl Settings {
    /// 按当前运行平台取缺省偏好
    fn default_for_os(platform_os: Os) -> Self {
        Settings {
            ui_scale: UiScale::default_for_os(platform_os),
            ..Settings::default()
        }
    }

    /// 从盘上读：读不出、认不得的项回落缺省
    fn load() -> Self {
        let fallback = Settings::default_for_os(os());
        let Some(raw) = nsh_core::storage::Storage::get_item(STORAGE_KEY) else {
            return fallback;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return fallback;
        };
        Settings {
            theme_mode: value["theme"]
                .as_str()
                .and_then(theme_from_name)
                .unwrap_or(fallback.theme_mode),
            ui_scale: value["uiScale"]
                .as_str()
                .and_then(UiScale::from_name)
                .unwrap_or(fallback.ui_scale),
            done_policy: value["donePolicy"]
                .as_str()
                .and_then(DonePolicy::from_name)
                .unwrap_or(fallback.done_policy),
        }
    }

    fn save(self) {
        let value = serde_json::json!({
            "theme": theme_name(self.theme_mode),
            "uiScale": self.ui_scale.stored_name(),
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

    /// 当前界面缩放（读了就跟着变）
    pub(crate) fn ui_scale(self) -> Memo<UiScale> {
        computed(move || self.current.get().ui_scale)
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

    /// 换界面缩放：立刻生效并落盘
    pub(crate) fn set_ui_scale(self, scale: UiScale) {
        if self.get().ui_scale == scale {
            return;
        }
        self.current.update(|settings| settings.ui_scale = scale);
        crate::ui::scale::apply(scale);
        self.get().save();
    }

    /// 快捷键放大一档
    pub(crate) fn zoom_in(self) {
        self.set_ui_scale(self.get().ui_scale.step_up());
    }

    /// 快捷键缩小一档
    pub(crate) fn zoom_out(self) {
        self.set_ui_scale(self.get().ui_scale.step_down());
    }

    /// 快捷键恢复平台默认档位
    pub(crate) fn zoom_reset(self) {
        self.set_ui_scale(UiScale::default_for_current_os());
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

/// 应用启动时按记着的界面缩放档位来
pub(crate) fn apply_stored_scale(store: SettingsStore) {
    crate::ui::scale::apply(store.get().ui_scale);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 缩放档位：落盘往返、逐档增减、Windows 默认 115% / macOS 默认 100%
    #[test]
    fn ui_scale_round_trips_and_steps() {
        for (idx, scale) in UiScale::ALL.into_iter().enumerate() {
            assert_eq!(scale.index(), idx);
            assert_eq!(UiScale::from_index(idx), Some(scale));
            assert_eq!(UiScale::from_name(scale.stored_name()), Some(scale));
        }
        assert_eq!(UiScale::from_name("999"), None);
        assert_eq!(UiScale::Scale100.step_down(), UiScale::Scale100);
        assert_eq!(UiScale::Scale100.step_up(), UiScale::Scale115);
        assert_eq!(UiScale::Scale115.step_up(), UiScale::Scale125);
        assert_eq!(UiScale::Scale125.step_up(), UiScale::Scale140);
        assert_eq!(UiScale::Scale140.step_up(), UiScale::Scale140);
        assert_eq!(UiScale::Scale140.step_down(), UiScale::Scale125);
        assert_eq!(UiScale::default_for_os(Os::Windows), UiScale::Scale115);
        assert_eq!(UiScale::default_for_os(Os::MacOs), UiScale::Scale100);
        assert_eq!(UiScale::default_for_os(Os::Linux), UiScale::Scale100);
    }
}
