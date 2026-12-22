//! 视频与音频的四页：视频转换、视频压缩、音频转换、音频压缩。
//!
//! 视频两页走 `media convert / compress`，音频两页走 `audio convert / compress`（引擎里音频与视频
//! 分家，共用同一套 ffmpeg）。都只收一个文件：内容判格认出不是音视频的拒收，认不出的放行交给引擎；
//! 音频转换也收视频（抽出音轨）。压缩产物一律点名（`--output`），不交给引擎的缺省落点——视频压缩
//! 的缺省是同目录同名的 .mp4（源本身就是 .mp4 时那就是源文件），音频压缩的缺省是就地覆盖。

use std::path::{Path, PathBuf};
use std::rc::Rc;

use nsh_core::prelude::*;
use nsh_longbridge::input;
use serde_json::Value;

use super::{
    SinglePage, Source, issue_of, launch_summarizing, named_output, pick_one, single_page, stem_of,
    switch_row, text_field_row,
};
use crate::engine::Reply;
use crate::format::human_size;
use crate::paths::file_name;
use crate::settings::SettingsStore;
use crate::sniff::ContentKind;
use crate::tasks::TaskInfo;
use crate::ui::fields::LocationField;
use crate::ui::parts;
use crate::ui::toolkit;
use crate::validate::{self, visible_issue};

/// 引导句里的叫法
const VIDEO_NOUN: &str = "视频";
const AUDIO_NOUN: &str = "音频";

/// 「选择」钮与它弹出的选择框的名字
const VIDEO_CONVERT_PICK_TITLE: &str = "选择要转换的视频";
const VIDEO_COMPRESS_PICK_TITLE: &str = "选择要压缩的视频";
const AUDIO_CONVERT_PICK_TITLE: &str = "选择音频或视频文件";
const AUDIO_COMPRESS_PICK_TITLE: &str = "选择要压缩的音频";

/// 主按钮上的字、任务卡上的动作名
const CONVERT_LABEL: &str = "转换";
const CONVERT_VERB: &str = "转换";
const VIDEO_COMPRESS_LABEL: &str = "压缩视频";
const AUDIO_COMPRESS_LABEL: &str = "压缩音频";
const COMPRESS_VERB: &str = "压缩";

/// 音频转换的「输入文件」提示：视频也收
const AUDIO_TAKE_HINT: &str = "视频会抽出音轨";

/// 视频转换能出的格式：值是输出文件的扩展名，后面是下拉里显示的话
const VIDEO_FORMATS: [(&str, &str); 4] = [
    (".mp4", "MP4"),
    (".mkv", "MKV"),
    (".mov", "MOV"),
    (".webm", "WebM"),
];

/// 音频转换能出的格式
const AUDIO_FORMATS: [(&str, &str); 6] = [
    (".mp3", "MP3"),
    (".m4a", "M4A"),
    (".flac", "FLAC"),
    (".wav", "WAV"),
    (".ogg", "OGG"),
    (".opus", "Opus"),
];

/// 音频转换里不吃码率的两种输出（无损编码：体积由采样率、位深、声道数定）
const LOSSLESS_AUDIO_EXTENSIONS: [&str; 2] = [".flac", ".wav"];

/// 输出格式下拉的最小宽
const FORMAT_WIDTH: f32 = 110.0;

/// 视频压缩的目标体积：档位 + 自定义（值给引擎的 `--target-size`，后面是下拉里显示的话）
const TARGETS_WITH_CUSTOM: [(&str, &str); 4] = [
    ("50%", "50%"),
    ("100MB", "100MB"),
    ("25MB", "25MB"),
    (CUSTOM_TARGET_VALUE, CUSTOM_TARGET_LABEL),
];

/// 下拉里「自定义」那一项的值、显示的话
const CUSTOM_TARGET_VALUE: &str = "custom";
const CUSTOM_TARGET_LABEL: &str = "自定义…";

/// 下拉里「自定义」那一项的下标（跟在档位后面）
const CUSTOM_TARGET_INDEX: usize = TARGETS_WITH_CUSTOM.len() - 1;

/// 自定义目标体积输入框的占位话与宽；目标体积下拉的最小宽、它与输入框之间
const CUSTOM_PLACEHOLDER: &str = "如 80MB / 500KB";
const CUSTOM_WIDTH: f32 = 120.0;
const TARGET_WIDTH: f32 = 130.0;
const TARGET_GAP: f32 = 8.0;

/// 压缩产物文件名的中缀；视频压缩一律出 .mp4
const COMPRESSED_INFIX: &str = "-compressed";
const VIDEO_EXTENSION: &str = ".mp4";

/// 码率 / 采样率两行：标签、提示、占位话
const BITRATE_LABEL: &str = "码率";
const BITRATE_CONVERT_HINT: &str = "留空跟随源";
const BITRATE_COMPRESS_HINT: &str = "留空=压一半";
const BITRATE_PLACEHOLDER: &str = "如 128k";
const SAMPLE_RATE_LABEL: &str = "采样率";
const SAMPLE_RATE_HINT: &str = "留空跟随源";
const SAMPLE_RATE_PLACEHOLDER: &str = "如 44100";

/// 「单声道」一行：标签、提示
const MONO_LABEL: &str = "单声道";
const MONO_HINT: &str = "合并双声道";

/// 输出格式是无损的（WAV / FLAC）时码率行下面的话——引擎对这种组合会拒，这里先说出来
const LOSSLESS_BITRATE_NOTE: &str =
    "WAV / FLAC 是无损格式，码率不生效——清空这一项，或把输出格式换成 MP3 / M4A";

/// 任务卡摘要里的后缀：并成单声道、各条转换路径
const MONO_NOTE: &str = " · 单声道";

/// context 里该有而没有时的提示
const NO_STATE: &str = "视频音频页的状态由根组件交下来";
const NO_SETTINGS: &str = "壳的设置由根组件交下来";

// ── 视频转换 ──

/// 视频转换页的状态
#[derive(Clone, Copy)]
pub struct VideoConvertState {
    pub source: Source,
    /// 输出格式：[`VIDEO_FORMATS`] 的下标
    pub format: Signal<usize>,
    pub location: LocationField,
}

impl VideoConvertState {
    /// 没选文件；缺省出 MP4
    pub fn new() -> Self {
        VideoConvertState {
            source: Source::new(),
            format: signal(0),
            location: LocationField::new(),
        }
    }

    /// 选定 / 拖入一个视频
    pub fn set_source(&self, path: String) {
        self.source.set(path, ContentKind::AudioVideo);
    }

    /// 回到空态（输出格式保留）
    pub fn clear(&self) {
        self.source.clear();
        self.location.clear();
    }

    pub fn ready(&self) -> bool {
        !self.source.get().is_empty()
    }

    pub fn run(&self, settings: SettingsStore) {
        let Some((arguments, product)) = self.plan() else {
            return;
        };
        launch_summarizing(
            file_name(&self.source.get()).to_owned(),
            CONVERT_VERB,
            arguments,
            &product,
            settings,
            summarize_video,
        );
    }

    /// 给引擎的参数与产物（没选文件时是 None）
    pub fn plan(&self) -> Option<(Vec<String>, PathBuf)> {
        convert_plan(
            "media",
            &self.source.get(),
            VIDEO_FORMATS[self.format.with_untracked(|index| *index)].0,
            &self.location.effective().with_untracked(String::clone),
        )
    }
}

/// 视频转换页
pub(crate) fn video_convert_page() -> impl IntoElement {
    let state = use_context::<VideoConvertState>().expect(NO_STATE);
    let settings = use_context::<SettingsStore>().expect(NO_SETTINGS);
    single_page(SinglePage {
        noun: VIDEO_NOUN,
        source: state.source,
        want: ContentKind::AudioVideo,
        pick_title: VIDEO_CONVERT_PICK_TITLE,
        pick: media_pick(VIDEO_CONVERT_PICK_TITLE, state.source),
        take: None,
        hint: None,
        above_source: None,
        rows: vec![format_row("目标视频格式", &VIDEO_FORMATS, state.format)],
        location: state.location,
        run_label: CONVERT_LABEL,
        cta_name: None,
        ready: Box::new(move || state.ready()),
        reset: Box::new(move || state.clear()),
        run: Box::new(move || state.run(settings)),
    })
}

// ── 视频压缩 ──

/// 视频压缩页的状态
#[derive(Clone, Copy)]
pub struct VideoCompressState {
    pub source: Source,
    /// 目标体积：[`TARGETS_WITH_CUSTOM`] 的下标，[`CUSTOM_TARGET_INDEX`] = 自定义
    pub target: Signal<usize>,
    /// 自定义的目标体积
    pub custom: Signal<String>,
    pub location: LocationField,
}

impl VideoCompressState {
    /// 没选文件；缺省压到原体积一半（引擎的缺省档）
    pub fn new() -> Self {
        VideoCompressState {
            source: Source::new(),
            target: signal(0),
            custom: signal(String::new()),
            location: LocationField::new(),
        }
    }

    /// 选定 / 拖入一个视频
    pub fn set_source(&self, path: String) {
        self.source.set(path, ContentKind::AudioVideo);
    }

    /// 回到空态（目标档位保留）
    pub fn clear(&self) {
        self.source.clear();
        self.location.clear();
    }

    /// 给引擎的 `--target-size`：档位原样，自定义是填的那个。读信号要留痕——主按钮的可用态
    /// 靠它重算（用 `with_untracked` 读，选了「自定义」清空输入框按钮也不灰）
    pub fn target_text(&self) -> String {
        let target = self.target.with(|index| *index);
        if target == CUSTOM_TARGET_INDEX {
            self.custom.with(String::clone)
        } else {
            TARGETS_WITH_CUSTOM[target.min(CUSTOM_TARGET_INDEX)]
                .0
                .to_owned()
        }
    }

    /// 自定义体积填得对不对（空串 = 没问题；没选自定义时恒没问题；空着不算错，只是主按钮点不动）
    pub fn target_issue(&self) -> Memo<String> {
        let state = *self;
        computed(move || {
            if state.target.get() != CUSTOM_TARGET_INDEX {
                return String::new();
            }
            let custom = state.custom.with(String::clone);
            visible_issue(&validate::validate_media_target(&custom), &custom).to_owned()
        })
    }

    /// 选了文件，目标填了而且没填错
    pub fn ready(&self) -> bool {
        !self.source.get().is_empty()
            && !self.target_text().is_empty()
            && self.target_issue().with(String::is_empty)
    }

    pub fn run(&self, settings: SettingsStore) {
        let Some((arguments, product)) = self.plan() else {
            return;
        };
        launch_summarizing(
            file_name(&self.source.get()).to_owned(),
            COMPRESS_VERB,
            arguments,
            &product,
            settings,
            summarize_compressed,
        );
    }

    /// 给引擎的参数与产物（没选文件、或选了自定义还没填时是 None）
    pub fn plan(&self) -> Option<(Vec<String>, PathBuf)> {
        video_compress_plan(
            &self.source.get(),
            &self.target_text(),
            &self.location.effective().with_untracked(String::clone),
        )
    }
}

/// 视频压缩页
pub(crate) fn video_compress_page() -> impl IntoElement {
    let state = use_context::<VideoCompressState>().expect(NO_STATE);
    let settings = use_context::<SettingsStore>().expect(NO_SETTINGS);
    single_page(SinglePage {
        noun: VIDEO_NOUN,
        source: state.source,
        want: ContentKind::AudioVideo,
        pick_title: VIDEO_COMPRESS_PICK_TITLE,
        pick: media_pick(VIDEO_COMPRESS_PICK_TITLE, state.source),
        take: None,
        hint: None,
        above_source: None,
        rows: vec![target_row(state)],
        location: state.location,
        run_label: VIDEO_COMPRESS_LABEL,
        cta_name: None,
        ready: Box::new(move || state.ready()),
        reset: Box::new(move || state.clear()),
        run: Box::new(move || state.run(settings)),
    })
}

// ── 音频转换 ──

/// 音频转换页的状态
#[derive(Clone, Copy)]
pub struct AudioConvertState {
    pub source: Source,
    /// 输出格式：[`AUDIO_FORMATS`] 的下标
    pub format: Signal<usize>,
    /// 码率；空 = 跟随源
    pub bitrate: Signal<String>,
    /// 采样率；空 = 跟随源
    pub sample_rate: Signal<String>,
    pub mono: Signal<bool>,
    pub location: LocationField,
}

impl AudioConvertState {
    /// 没选文件；缺省出 MP3，码率 / 采样率跟随源
    pub fn new() -> Self {
        AudioConvertState {
            source: Source::new(),
            format: signal(0),
            bitrate: signal(String::new()),
            sample_rate: signal(String::new()),
            mono: signal(false),
            location: LocationField::new(),
        }
    }

    /// 选定 / 拖入一个音频或视频
    pub fn set_source(&self, path: String) {
        self.source.set(path, ContentKind::AudioVideo);
    }

    /// 回到空态（输出格式保留）
    pub fn clear(&self) {
        self.source.clear();
        self.location.clear();
    }

    /// 码率填得对不对：输出格式是无损的（WAV / FLAC）时码率本来就不生效——引擎会拒，这里先说出来
    /// （判的条件与引擎同一条：只看输出的扩展名）；其余照引擎的码率语法判
    pub fn bitrate_issue(&self) -> Memo<String> {
        let state = *self;
        computed(move || {
            let bitrate = state.bitrate.with(String::clone);
            if bitrate.trim().is_empty() {
                return String::new();
            }
            let chosen = AUDIO_FORMATS[state.format.with(|index| *index)];
            if LOSSLESS_AUDIO_EXTENSIONS.contains(&chosen.0) {
                return LOSSLESS_BITRATE_NOTE.to_owned();
            }
            validate::validate_bitrate(&bitrate)
        })
    }

    pub fn sample_rate_issue(&self) -> Memo<String> {
        issue_of(self.sample_rate, validate::validate_sample_rate)
    }

    /// 选了文件，填了的都没填错
    pub fn ready(&self) -> bool {
        !self.source.get().is_empty()
            && self.bitrate_issue().with(String::is_empty)
            && self.sample_rate_issue().with(String::is_empty)
    }

    pub fn run(&self, settings: SettingsStore) {
        let Some((arguments, product)) = self.plan() else {
            return;
        };
        launch_summarizing(
            file_name(&self.source.get()).to_owned(),
            CONVERT_VERB,
            arguments,
            &product,
            settings,
            summarize_audio_convert,
        );
    }

    /// 给引擎的参数与产物（没选文件时是 None）
    pub fn plan(&self) -> Option<(Vec<String>, PathBuf)> {
        audio_convert_plan(
            &self.source.get(),
            AUDIO_FORMATS[self.format.with_untracked(|index| *index)].0,
            &self.bitrate.with_untracked(String::clone),
            &self.sample_rate.with_untracked(String::clone),
            self.mono.with_untracked(|mono| *mono),
            &self.location.effective().with_untracked(String::clone),
        )
    }
}

/// 音频转换页
pub(crate) fn audio_convert_page() -> impl IntoElement {
    let state = use_context::<AudioConvertState>().expect(NO_STATE);
    let settings = use_context::<SettingsStore>().expect(NO_SETTINGS);
    single_page(SinglePage {
        noun: AUDIO_NOUN,
        source: state.source,
        want: ContentKind::AudioVideo,
        pick_title: AUDIO_CONVERT_PICK_TITLE,
        pick: media_pick(AUDIO_CONVERT_PICK_TITLE, state.source),
        take: None,
        hint: Some(computed(move || AUDIO_TAKE_HINT.to_owned())),
        above_source: None,
        rows: vec![
            format_row("目标音频格式", &AUDIO_FORMATS, state.format),
            text_field_row(
                BITRATE_LABEL,
                BITRATE_CONVERT_HINT,
                state.bitrate,
                BITRATE_PLACEHOLDER,
                Some(state.bitrate_issue()),
            )
            .into_element(),
            text_field_row(
                SAMPLE_RATE_LABEL,
                SAMPLE_RATE_HINT,
                state.sample_rate,
                SAMPLE_RATE_PLACEHOLDER,
                Some(state.sample_rate_issue()),
            )
            .into_element(),
            switch_row(MONO_LABEL, MONO_HINT, MONO_LABEL, state.mono).into_element(),
        ],
        location: state.location,
        run_label: CONVERT_LABEL,
        cta_name: None,
        ready: Box::new(move || state.ready()),
        reset: Box::new(move || state.clear()),
        run: Box::new(move || state.run(settings)),
    })
}

// ── 音频压缩 ──

/// 音频压缩页的状态
#[derive(Clone, Copy)]
pub struct AudioCompressState {
    pub source: Source,
    /// 目标码率；空 = 压到原码率一半（引擎的缺省）
    pub bitrate: Signal<String>,
    pub mono: Signal<bool>,
    pub location: LocationField,
}

impl AudioCompressState {
    /// 没选文件；码率留空、不并单声道
    pub fn new() -> Self {
        AudioCompressState {
            source: Source::new(),
            bitrate: signal(String::new()),
            mono: signal(false),
            location: LocationField::new(),
        }
    }

    /// 选定 / 拖入一个音频
    pub fn set_source(&self, path: String) {
        self.source.set(path, ContentKind::AudioVideo);
    }

    /// 回到空态
    pub fn clear(&self) {
        self.source.clear();
        self.location.clear();
    }

    pub fn bitrate_issue(&self) -> Memo<String> {
        issue_of(self.bitrate, validate::validate_bitrate)
    }

    /// 选了文件，码率没填错
    pub fn ready(&self) -> bool {
        !self.source.get().is_empty() && self.bitrate_issue().with(String::is_empty)
    }

    pub fn run(&self, settings: SettingsStore) {
        let Some((arguments, product)) = self.plan() else {
            return;
        };
        launch_summarizing(
            file_name(&self.source.get()).to_owned(),
            COMPRESS_VERB,
            arguments,
            &product,
            settings,
            summarize_audio_compress,
        );
    }

    /// 给引擎的参数与产物（没选文件时是 None）
    pub fn plan(&self) -> Option<(Vec<String>, PathBuf)> {
        audio_compress_plan(
            &self.source.get(),
            &self.bitrate.with_untracked(String::clone),
            self.mono.with_untracked(|mono| *mono),
            &self.location.effective().with_untracked(String::clone),
        )
    }
}

/// 音频压缩页
pub(crate) fn audio_compress_page() -> impl IntoElement {
    let state = use_context::<AudioCompressState>().expect(NO_STATE);
    let settings = use_context::<SettingsStore>().expect(NO_SETTINGS);
    single_page(SinglePage {
        noun: AUDIO_NOUN,
        source: state.source,
        want: ContentKind::AudioVideo,
        pick_title: AUDIO_COMPRESS_PICK_TITLE,
        pick: media_pick(AUDIO_COMPRESS_PICK_TITLE, state.source),
        take: None,
        hint: None,
        above_source: None,
        rows: vec![
            text_field_row(
                "目标码率",
                BITRATE_COMPRESS_HINT,
                state.bitrate,
                BITRATE_PLACEHOLDER,
                Some(state.bitrate_issue()),
            )
            .into_element(),
            switch_row(MONO_LABEL, MONO_HINT, MONO_LABEL, state.mono).into_element(),
        ],
        location: state.location,
        run_label: AUDIO_COMPRESS_LABEL,
        cta_name: None,
        ready: Box::new(move || state.ready()),
        reset: Box::new(move || state.clear()),
        run: Box::new(move || state.run(settings)),
    })
}

// ── 共用的小件 ──

/// 「选择」钮：弹选择框挑一个音视频文件，选中就填进输入文件（与拖到字段上过同一个守卫）
fn media_pick(title: &'static str, source: Source) -> Rc<dyn Fn()> {
    pick_one(
        title,
        Rc::new(move |path: String| {
            source.set(path, ContentKind::AudioVideo);
        }),
    )
}

/// 「输出格式」这一行：下拉
fn format_row(
    hint: &'static str,
    formats: &'static [(&'static str, &'static str)],
    chosen: Signal<usize>,
) -> AnyElement {
    parts::setting_row(
        "输出格式",
        hint,
        toolkit::dropdown(
            "输出格式",
            formats,
            FORMAT_WIDTH,
            move || {
                formats[chosen.with(|index| (*index).min(formats.len() - 1))]
                    .0
                    .to_owned()
            },
            move |picked| {
                if let Some(index) = formats.iter().position(|(value, _)| *value == picked) {
                    chosen.set(index);
                }
            },
        ),
    )
    .into_element()
}

/// 「目标体积」这一行：档位下拉；选了「自定义」再出一个输入框（填错就地红字）
fn target_row(state: VideoCompressState) -> AnyElement {
    parts::setting_row(
        "目标体积",
        "压到多大",
        parts::setting_control(
            Some(state.target_issue()),
            view()
                .flex_row()
                .items_center()
                .gap(crate::ui::scale::sp(TARGET_GAP))
                .child(toolkit::dropdown(
                    "目标体积",
                    &TARGETS_WITH_CUSTOM,
                    TARGET_WIDTH,
                    move || {
                        TARGETS_WITH_CUSTOM
                            [state.target.with(|index| (*index).min(CUSTOM_TARGET_INDEX))]
                        .0
                        .to_owned()
                    },
                    move |picked| {
                        if let Some(index) = TARGETS_WITH_CUSTOM
                            .iter()
                            .position(|(value, _)| *value == picked)
                        {
                            state.target.set(index);
                        }
                    },
                ))
                .child(when(
                    move || state.target.with(|index| *index == CUSTOM_TARGET_INDEX),
                    move || {
                        input()
                            .value(move || Some(state.custom.get().into()))
                            .on_change(move |text: &String| state.custom.set(text.clone()))
                            .placeholder(CUSTOM_PLACEHOLDER)
                            .accessibility_label("自定义目标体积")
                            .app_class(Some(
                                format!("w-[{:.0}px]", crate::ui::scale::f(CUSTOM_WIDTH)).into(),
                            ))
                    },
                )),
        ),
    )
    .into_element()
}

/// 给引擎的参数与产物：`<族> convert <源> <产物>`；产物是源旁（或填的位置）的同名新格式，
/// 同名不覆盖
fn convert_plan(
    family: &str,
    source: &str,
    extension: &str,
    filled_dir: &str,
) -> Option<(Vec<String>, PathBuf)> {
    if source.is_empty() {
        return None;
    }
    let product = named_output(
        source,
        filled_dir,
        &format!("{}{extension}", stem_of(source)),
    );
    Some((
        vec![
            family.to_owned(),
            "convert".to_owned(),
            source.to_owned(),
            product.to_string_lossy().into_owned(),
        ],
        product,
    ))
}

/// 给引擎的参数与产物：`media compress <源> --target-size <目标> --output <产物>`；产物是源旁
/// （或填的位置）的 `<基名>-compressed.mp4`。目标空着不派
fn video_compress_plan(
    source: &str,
    target: &str,
    filled_dir: &str,
) -> Option<(Vec<String>, PathBuf)> {
    let target = target.trim();
    if source.is_empty() || target.is_empty() {
        return None;
    }
    let product = named_output(
        source,
        filled_dir,
        &format!("{}{COMPRESSED_INFIX}{VIDEO_EXTENSION}", stem_of(source)),
    );
    Some((
        vec![
            "media".to_owned(),
            "compress".to_owned(),
            source.to_owned(),
            "--target-size".to_owned(),
            target.to_owned(),
            "--output".to_owned(),
            product.to_string_lossy().into_owned(),
        ],
        product,
    ))
}

/// 给引擎的参数与产物：`audio convert <源> <产物>`，码率 / 采样率填了才带，勾了单声道才带
fn audio_convert_plan(
    source: &str,
    extension: &str,
    bitrate: &str,
    sample_rate: &str,
    mono: bool,
    filled_dir: &str,
) -> Option<(Vec<String>, PathBuf)> {
    let (mut arguments, product) = convert_plan("audio", source, extension, filled_dir)?;
    push_option(&mut arguments, "--bitrate", bitrate);
    push_option(&mut arguments, "--sample-rate", sample_rate);
    if mono {
        arguments.push("--mono".to_owned());
    }
    Some((arguments, product))
}

/// 给引擎的参数与产物：`audio compress <源> --output <产物>`，码率填了才带，勾了单声道才带。
/// 产物是源旁（或填的位置）的 `<基名>-compressed<原扩展名>`——引擎按扩展名定编码，换了扩展名
/// 就不是压缩而是转格式了
fn audio_compress_plan(
    source: &str,
    bitrate: &str,
    mono: bool,
    filled_dir: &str,
) -> Option<(Vec<String>, PathBuf)> {
    if source.is_empty() {
        return None;
    }
    let extension = Path::new(source)
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();
    let product = named_output(
        source,
        filled_dir,
        &format!("{}{COMPRESSED_INFIX}{extension}", stem_of(source)),
    );
    let mut arguments = vec![
        "audio".to_owned(),
        "compress".to_owned(),
        source.to_owned(),
        "--output".to_owned(),
        product.to_string_lossy().into_owned(),
    ];
    push_option(&mut arguments, "--bitrate", bitrate);
    if mono {
        arguments.push("--mono".to_owned());
    }
    Some((arguments, product))
}

/// 质量旗标：值去掉首尾空白后非空才给（引擎对采样率读整串，带着空格会拒）
fn push_option(arguments: &mut Vec<String>, flag: &str, value: &str) {
    let value = value.trim();
    if !value.is_empty() {
        arguments.extend([flag.to_owned(), value.to_owned()]);
    }
}

/// 信封里的一个整数（没有、不是数是 None）
fn number(data: &Value, name: &str) -> Option<i64> {
    data.get(name).and_then(Value::as_i64)
}

/// 码率的人读写法：64000 → 64k（四舍五入到整数千位）
fn kbps_label(bps: i64) -> String {
    format!("{}k", (bps + 500) / 1000)
}

/// 摘要后面再接一句（信封里没有产物、摘要还没写上时什么都不接）
fn append(task: &mut TaskInfo, note: &str) {
    if let Some(result) = task.result.as_mut() {
        result.push_str(note);
    }
}

/// 转换走了哪条路的说明：零重编直拷最值得说——用户知道画质没动过
fn convert_mode_note(reply: &Reply) -> &'static str {
    match reply.data_str("mode").as_deref() {
        Some("remux") => " · 无损直拷",
        Some("audio-only") => " · 画面直拷",
        Some("full") => " · 已重编码",
        _ => "",
    }
}

/// 压缩后的摘要尾巴：「（原 <原体积>，压至 N%）」——源本来就在目标之内的是「（源已达标）」；
/// 信封里没给体积就什么都不说
fn compression_note(reply: &Reply) -> String {
    let Some(data) = reply.data_value() else {
        return String::new();
    };
    if data.get("already_fit").and_then(Value::as_bool) == Some(true) {
        return "（源已达标）".to_owned();
    }
    let Some(original) = number(&data, "original_size_bytes").filter(|bytes| *bytes > 0) else {
        return String::new();
    };
    let Some(size) = number(&data, "size_bytes").filter(|bytes| *bytes > 0) else {
        return String::new();
    };
    let percent = (size as f64 * 100.0 / original as f64).round() as i64;
    format!("（原 {}，压至 {percent}%）", human_size(original as u64))
}

/// 视频转换成功后任务卡上的摘要：产物名与体积，再说走了哪条路
fn summarize_video(reply: &Reply, task: &mut TaskInfo) {
    super::summarize(reply, task);
    append(task, convert_mode_note(reply));
}

/// 视频压缩成功后任务卡上的摘要：「<产物名> · <压后体积>（原 <原体积>，压至 N%）」
fn summarize_compressed(reply: &Reply, task: &mut TaskInfo) {
    super::summarize(reply, task);
    append(task, &compression_note(reply));
}

/// 音频转换成功后任务卡上的摘要：产物名与体积；给了码率带上，并了单声道带上
fn summarize_audio_convert(reply: &Reply, task: &mut TaskInfo) {
    super::summarize(reply, task);
    let Some(data) = reply.data_value() else {
        return;
    };
    let mut note = String::new();
    if let Some(bitrate) = number(&data, "bitrate").filter(|bps| *bps > 0) {
        note.push_str(&format!(" · {}", kbps_label(bitrate)));
    }
    if data.get("mono").and_then(Value::as_bool) == Some(true) {
        note.push_str(MONO_NOTE);
    }
    append(task, &note);
}

/// 音频压缩成功后任务卡上的摘要：产物名与体积、原体积与压到百分之几、码率从多少降到多少
fn summarize_audio_compress(reply: &Reply, task: &mut TaskInfo) {
    super::summarize(reply, task);
    append(task, &compression_note(reply));
    let Some(data) = reply.data_value() else {
        return;
    };
    let positive = |name: &str| number(&data, name).filter(|bps| *bps > 0);
    if let (Some(original), Some(target)) = (positive("original_bitrate"), positive("bitrate")) {
        append(
            task,
            &format!(" · {} → {}", kbps_label(original), kbps_label(target)),
        );
    }
    if data.get("mono").and_then(Value::as_bool) == Some(true) {
        append(task, MONO_NOTE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::TaskState;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// 视频转换：产物是源旁（或填的位置）的同名新格式，同名不覆盖；两种格式的表都带点、小写
    #[test]
    fn conversion_names_the_output_after_the_source() {
        let (arguments, product) = convert_plan("media", "/tmp/假期.mov", ".mkv", "").unwrap();
        assert_eq!(
            arguments,
            strings(&["media", "convert", "/tmp/假期.mov", "/tmp/假期.mkv"])
        );
        assert_eq!(product, PathBuf::from("/tmp/假期.mkv"));
        let (arguments, _) = convert_plan("audio", "/tmp/a.wav", ".mp3", "/tmp/out").unwrap();
        assert_eq!(arguments.last().unwrap(), "/tmp/out/a.mp3");
        assert_eq!(convert_plan("media", "", ".mp4", ""), None);

        for (extension, label) in VIDEO_FORMATS.into_iter().chain(AUDIO_FORMATS) {
            assert!(extension.starts_with('.') && extension.len() > 1, "{label}");
            assert_eq!(extension.to_lowercase(), extension);
            assert!(!label.is_empty());
        }
    }

    /// 视频压缩：目标体积原样给引擎（首尾空白去掉），产物是源旁的 <基名>-compressed.mp4；
    /// 目标空着不派
    #[test]
    fn video_compression_passes_the_target_through() {
        let (arguments, product) = video_compress_plan("/tmp/片头.mp4", " 50% ", "").unwrap();
        assert_eq!(
            arguments,
            strings(&[
                "media",
                "compress",
                "/tmp/片头.mp4",
                "--target-size",
                "50%",
                "--output",
                "/tmp/片头-compressed.mp4",
            ])
        );
        assert_eq!(product, PathBuf::from("/tmp/片头-compressed.mp4"));
        assert_eq!(video_compress_plan("/tmp/a.mp4", "  ", ""), None);
        assert_eq!(video_compress_plan("", "50%", ""), None);
    }

    /// 音频转换：码率 / 采样率填了才带（去首尾空白），勾了单声道才带
    #[test]
    fn audio_conversion_carries_only_what_you_filled() {
        let (arguments, product) =
            audio_convert_plan("/tmp/歌.wav", ".mp3", "", "", false, "").unwrap();
        assert_eq!(
            arguments,
            strings(&["audio", "convert", "/tmp/歌.wav", "/tmp/歌.mp3"])
        );
        assert_eq!(product, PathBuf::from("/tmp/歌.mp3"));

        let (arguments, _) =
            audio_convert_plan("/tmp/歌.wav", ".m4a", " 64k ", " 22050 ", true, "").unwrap();
        assert_eq!(
            arguments,
            strings(&[
                "audio",
                "convert",
                "/tmp/歌.wav",
                "/tmp/歌.m4a",
                "--bitrate",
                "64k",
                "--sample-rate",
                "22050",
                "--mono",
            ])
        );
        assert_eq!(audio_convert_plan("", ".mp3", "64k", "", true, ""), None);
    }

    /// 音频压缩：产物保留源的扩展名（引擎按它定编码），没有扩展名就不带；码率填了才带
    #[test]
    fn audio_compression_keeps_the_source_extension() {
        let (arguments, product) =
            audio_compress_plan("/tmp/podcast.M4A", "64k", false, "/tmp/out").unwrap();
        assert_eq!(
            arguments,
            strings(&[
                "audio",
                "compress",
                "/tmp/podcast.M4A",
                "--output",
                "/tmp/out/podcast-compressed.M4A",
                "--bitrate",
                "64k",
            ])
        );
        assert_eq!(product, PathBuf::from("/tmp/out/podcast-compressed.M4A"));

        let (arguments, product) = audio_compress_plan("/tmp/noext", "", true, "").unwrap();
        assert_eq!(
            arguments,
            strings(&[
                "audio",
                "compress",
                "/tmp/noext",
                "--output",
                "/tmp/noext-compressed",
                "--mono"
            ])
        );
        assert_eq!(product, PathBuf::from("/tmp/noext-compressed"));
    }

    /// 摘要：视频转换说走了哪条路；压缩说原体积与压到百分之几，源已达标直说；音频带上码率与单声道
    #[test]
    fn summaries_explain_what_happened() {
        let mut task = TaskInfo {
            id: "task-1".to_owned(),
            title: "a.mp4".to_owned(),
            verb: "转换".to_owned(),
            state: TaskState::Running,
            percent: None,
            detail: String::new(),
            result: None,
            folder: Some("/guessed".to_owned()),
            product: Some("/tmp/a.mkv".to_owned()),
        };
        let reply = |data: &str| Reply {
            exit_code: 0,
            data: Some(data.to_owned()),
            error_info: None,
            stdout: None,
            stdout_base64: None,
            cancelled: false,
        };

        // 转换：产物名与体积，再说走了哪条路
        summarize_video(
            &reply(r#"{"output":"/tmp/a.mkv","size_bytes":1024,"mode":"remux"}"#),
            &mut task,
        );
        assert_eq!(task.result.as_deref(), Some("a.mkv · 1KB · 无损直拷"));
        summarize_video(
            &reply(r#"{"output":"/tmp/a.mp4","size_bytes":1024,"mode":"full"}"#),
            &mut task,
        );
        assert_eq!(task.result.as_deref(), Some("a.mp4 · 1KB · 已重编码"));
        summarize_video(
            &reply(r#"{"output":"/tmp/a.mp4","size_bytes":1024,"mode":"audio-only"}"#),
            &mut task,
        );
        assert_eq!(task.result.as_deref(), Some("a.mp4 · 1KB · 画面直拷"));

        // 视频压缩：原 1MB 压到约一半
        summarize_compressed(
            &reply(
                r#"{"output":"/tmp/a-compressed.mp4","size_bytes":524288,"original_size_bytes":1048576,"already_fit":false}"#,
            ),
            &mut task,
        );
        assert_eq!(
            task.result.as_deref(),
            Some("a-compressed.mp4 · 512KB（原 1MB，压至 50%）")
        );
        summarize_compressed(
            &reply(
                r#"{"output":"/tmp/a-compressed.mp4","size_bytes":1048576,"original_size_bytes":1048576,"already_fit":true}"#,
            ),
            &mut task,
        );
        assert_eq!(
            task.result.as_deref(),
            Some("a-compressed.mp4 · 1MB（源已达标）")
        );

        // 音频转换：给了码率带上，并了单声道带上
        summarize_audio_convert(
            &reply(r#"{"output":"/tmp/b.mp3","size_bytes":16553,"bitrate":64000,"mono":true}"#),
            &mut task,
        );
        assert_eq!(
            task.result.as_deref(),
            Some("b.mp3 · 16.2KB · 64k · 单声道")
        );

        // 音频压缩：原体积与百分比，再说码率从多少降到多少
        summarize_audio_compress(
            &reply(
                r#"{"output":"/tmp/c.mp3","size_bytes":8377,"original_size_bytes":16553,"original_bitrate":64000,"bitrate":32000}"#,
            ),
            &mut task,
        );
        assert_eq!(
            task.result.as_deref(),
            Some("c.mp3 · 8.2KB（原 16.2KB，压至 51%） · 64k → 32k")
        );
        // 无损产物没有码率字段：只说体积
        summarize_audio_compress(
            &reply(r#"{"output":"/tmp/d.flac","size_bytes":45299,"original_size_bytes":529278}"#),
            &mut task,
        );
        assert_eq!(
            task.result.as_deref(),
            Some("d.flac · 44.2KB（原 516.9KB，压至 9%）")
        );
        assert_eq!(kbps_label(125_000), "125k");
    }
}
