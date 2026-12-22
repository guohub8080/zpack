//! 图片预览画框（图片转换 / 图片压缩页共用）：贴在输入文件字段上方——不设独立的「预览」行，
//! 缩略图就在输入字段顶上。Contain 保横纵比；点一下在文件管理器里显示。
//!
//! 画框的高定死（宽按 4:3 跟着走）：撑满内容列会有 400 多点高，主按钮被挤到折叠线以下。
//! 像素尺寸问引擎（`image info`，带 EXIF 方向的折成观看态），字段左列的提示拿它显示——解码器
//! 画不出来的格式，尺寸照样有。图片本身由 NSH 从路径读；读不出来换一张文件图钉，不挡事。

use nsh_core::prelude::*;
use nsh_longbridge::{ButtonVariant, button};

use super::INPUT_HINT;
use crate::engine::Reply;
use crate::paths::file_name;
use crate::tasks;
use crate::ui::colors;
use crate::ui::icons::Art;
use crate::ui::parts;

/// 画框的高（宽按 4:3 跟着走）、圆角、内衬、与引导行之间
const FRAME_HEIGHT: f32 = 200.0;
const FRAME_RADIUS: f32 = 8.0;
const FRAME_INSET: f32 = 3.0;
const FRAME_TOP: f32 = 8.0;

/// 画不出来时的文件图钉：边长与浓度
const UNSUPPORTED_ART_SIZE: f32 = 28.0;
const UNSUPPORTED_ART_OPACITY: f32 = 0.5;

/// 读图中时画框里的话
const LOADING_TEXT: &str = "读取中…";

/// 预览的三种状态
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Load {
    /// 还在读
    #[default]
    Loading,
    /// 读出来了
    Ready,
    /// 这个文件画不出来（解码器不认，或文件坏了）
    Unsupported,
}

/// 一张图片预览的状态：画哪张图、读没读出来、像素尺寸
#[derive(Clone, Copy)]
pub struct Preview {
    /// 要显示的图；空 = 不画
    pub path: Signal<String>,
    load: Signal<Load>,
    pixels: Signal<Option<(u64, u64)>>,
}

impl Preview {
    /// 不画
    pub fn new() -> Self {
        Preview {
            path: signal(String::new()),
            load: signal(Load::Loading),
            pixels: signal(None),
        }
    }

    /// 换一张图显示，顺手问引擎它的像素尺寸。用户在结果回来之前又换了图：旧的那份丢弃
    pub fn show(&self, path: String) {
        self.path.set(path.clone());
        self.load.set(Load::Loading);
        self.pixels.set(None);
        let preview = *self;
        tasks::run_brief(
            vec!["image".to_owned(), "info".to_owned(), path.clone()],
            None,
            move |outcome| {
                if preview.path.with(|shown| shown != &path) {
                    return;
                }
                preview
                    .pixels
                    .set(dimensions_of(outcome.as_ref().map_err(String::as_str)));
            },
        );
    }

    /// 不画
    pub fn clear(&self) {
        self.path.set(String::new());
        self.pixels.set(None);
    }

    /// 「输入文件」左列的提示：读到了像素尺寸是「W × H px」，没读到 / 还没读到是「拖入或选择」
    pub fn size_hint(&self) -> Memo<String> {
        let pixels = self.pixels;
        computed(move || {
            pixels.with(|pixels| match pixels {
                Some((width, height)) => format!("{width} × {height} px"),
                None => INPUT_HINT.to_owned(),
            })
        })
    }

    /// 预览画框：贴在输入文件字段上方。悬停描边亮品牌蓝，按下再泛一层悬停底；点一下在文件管理器里显示
    pub fn frame(self) -> impl IntoElement + 'static {
        let path = self.path;
        let load = self.load;
        view().flex_row().mt(crate::ui::scale::sp(FRAME_TOP)).child(
            button()
                .variant(ButtonVariant::Ghost)
                .accessibility_label(move || {
                    SharedString::from(format!(
                        "{}：{}",
                        parts::reveal_label(),
                        file_name(&path.with(String::clone))
                    ))
                })
                .on_press(move |_: &_| parts::reveal(path.with(String::clone)))
                .app_class(Some(frame_class()))
                .bg(colors::surface())
                .border_1()
                .border_color(colors::border())
                .hover(|style| style.bg(colors::surface()).border_color(colors::accent()))
                .active(|style| {
                    style
                        .bg(colors::surface_hover())
                        .border_color(colors::accent())
                })
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .h_full()
                        .overflow_hidden()
                        .child(
                            image(move || SharedString::from(path.get()))
                                .object_fit(ResizeMode::Contain)
                                .w_full()
                                .h_full()
                                .on_load(move |_: &_| load.set(Load::Ready))
                                .on_error(move |_: &str| load.set(Load::Unsupported)),
                        )
                        .child(when(
                            move || load.get() == Load::Loading,
                            move || {
                                centred(
                                    text(LOADING_TEXT)
                                        .text_size(crate::ui::scale::st(parts::BODY_SIZE))
                                        .text_color(colors::text_muted()),
                                )
                            },
                        ))
                        .child(when(
                            move || load.get() == Load::Unsupported,
                            move || {
                                centred(
                                    Art::File
                                        .view(UNSUPPORTED_ART_SIZE)
                                        .opacity(UNSUPPORTED_ART_OPACITY),
                                )
                            },
                        )),
                ),
        )
    }
}

/// 画框的类：高定死、宽按 4:3 跟着走（`aspect-[4/3]`），内衬，手型
fn frame_class() -> SharedString {
    let height = crate::ui::scale::f(FRAME_HEIGHT);
    let radius = crate::ui::scale::f(FRAME_RADIUS);
    let inset = crate::ui::scale::f(FRAME_INSET);
    format!(
        "h-[{height:.0}px] aspect-[4/3] shrink-0 cursor-pointer rounded-[{radius:.0}px] p-[{inset:.0}px]"
    )
    .into()
}

/// 画框里居中的一样东西：盖在图片上（绝对定位铺满）。不接指针——点的是画框本身
fn centred(content: impl IntoElement) -> impl IntoElement {
    view()
        .absolute()
        .inset(px(0.0))
        .items_center()
        .justify_center()
        .pointer_events(PointerEvents::None)
        .child(content)
}

/// `image info` 的结果 → 观看态的像素尺寸。带 EXIF 方向的照片引擎另给 `display_width` /
/// `display_height`（预览里看到的就是它），没给就是存储尺寸。没跑起来、信封里读不出都是
/// None——只是字段上少一句尺寸，不拦预览
fn dimensions_of(outcome: Result<&Reply, &str>) -> Option<(u64, u64)> {
    let data = outcome.ok()?.data_value()?;
    let side = |stored: &str, shown: &str| {
        data.get(shown)
            .or_else(|| data.get(stored))
            .and_then(serde_json::Value::as_u64)
    };
    Some((
        side("width", "display_width")?,
        side("height", "display_height")?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `image info` 的结果 → 观看态像素：带方向的用显示尺寸，不带的用存储尺寸；
    /// 没跑起来、信封里没有尺寸都是 None
    #[test]
    fn dimensions_follow_what_the_viewer_sees() {
        let reply = |data: &str| Reply {
            exit_code: 0,
            data: Some(data.to_owned()),
            error_info: None,
            stdout: None,
            stdout_base64: None,
            cancelled: false,
        };
        assert_eq!(
            dimensions_of(Ok(&reply(r#"{"width":4000,"height":3000}"#))),
            Some((4000, 3000))
        );
        assert_eq!(
            dimensions_of(Ok(&reply(
                r#"{"width":4000,"height":3000,"orientation":6,"display_width":3000,"display_height":4000}"#
            ))),
            Some((3000, 4000)),
            "手机竖着拍的照片，尺寸按看到的说"
        );
        assert_eq!(dimensions_of(Ok(&reply("{}"))), None);
        assert_eq!(dimensions_of(Err("未找到 zpack 引擎")), None);
    }
}
