//! 刻录光盘页的出参计划：清单收不收、刻录机那一行、给引擎的参数与完成摘要。全是纯函数，单测守着；
//! 画面在 view.rs，状态在 state.rs。

use std::path::Path;

use crate::engine::Reply;
use crate::format::human_size;
use crate::paths::file_name;
use crate::tasks::TaskInfo;

/// 镜像文件的扩展名（不带点、不分大小写）：这种输入引擎原样刻进去、不重新做镜像——所以只能
/// 单独一个
pub const IMAGE_EXTENSIONS: &[&str] = &["iso", "img", "bin"];

/// 刻录命令在引擎那里的名字
pub const BURN_COMMAND: &str = "burn";

/// 速度档：下标即滑杆的位置，第二个数是给引擎的 `--speed`（0 = 自动，不带这个旗标，光驱与碟片
/// 自己协商）。真实用途是降速换兼容
pub const SPEEDS: [(&str, u64); 7] = [
    ("自动", 0),
    ("4x", 4),
    ("8x", 8),
    ("16x", 16),
    ("24x", 24),
    ("32x", 32),
    ("48x", 48),
];

/// 速度档的最大下标（滑杆的 `max`）
pub const MAX_SPEED_STEP: usize = SPEEDS.len() - 1;

/// 速度标签的宽度（等宽字，最宽是「自动」）
pub const SPEED_LABEL_WIDTH: f32 = 36.0;

/// ISO9660 的卷标只放得下这么多字符（UDF 的卷描述符只给 30 个，桥接镜像两边共用一个卷标）
const VOLUME_ID_MAX_CHARS: usize = 30;

/// 卷标一个字符都不剩时盘上写的名字
const FALLBACK_VOLUME_ID: &str = "ZPACK";

/// 一台刻录机连厂商、型号、设备节点都没报时叫它什么
const UNNAMED_DEVICE: &str = "刻录机";

/// 引擎没给出刻录机清单时的一句话
const DEVICE_FAILURE: &str = "读不出刻录机清单";

/// 主按钮点不动时钮上的几句话（按这个先后判）
const BLOCK_NO_CONTENT: &str = "先放入刻录内容";
const BLOCK_PROBING: &str = "正在检测刻录机…";
const BLOCK_PROBE_FAILED: &str = "刻录机检测失败";
const BLOCK_NO_BURNER: &str = "未检测到刻录机";

/// 主按钮点得动时钮上的字
pub const BURN_LABEL: &str = "刻录";

/// 没收的那几个在提示里最多点名这么多
const REFUSED_NAMES_SHOWN: usize = 3;

/// 写入模式
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WriteMode {
    /// 多区段：烧完不封盘，之后还能追加
    #[default]
    Multi,
    /// 单区段定稿：烧完封盘
    Mastered,
}

/// 写入模式下拉的两项（值即引擎 `--mode` 的取值）
pub const WRITE_MODES: [(&str, &str); 2] = [("multi", "可追加"), ("mastered", "一次性烧录")];

impl WriteMode {
    /// 给引擎的 `--mode`
    pub fn argument(self) -> &'static str {
        match self {
            WriteMode::Multi => "multi",
            WriteMode::Mastered => "mastered",
        }
    }

    /// 引擎 `--mode` 的取值 → 模式；认不出的按可追加
    pub fn from_argument(value: &str) -> Self {
        match value {
            "mastered" => WriteMode::Mastered,
            _ => WriteMode::Multi,
        }
    }

    /// 这个选择的后果（下拉下面那行说明）
    pub fn hint(self) -> &'static str {
        match self {
            WriteMode::Multi => "不封盘，之后还能继续追加；已写入的内容不能删",
            WriteMode::Mastered => "封盘定稿，这张盘之后不能再写；老 DVD 机/车机兼容最好",
        }
    }
}

/// 一台刻录机（`zpack burn devices` 的一行）
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Device {
    /// 清单里的序号：`--device` 拿它点名
    pub index: usize,
    /// 设备节点；没有时是空串
    pub path: String,
    pub vendor: String,
    pub product: String,
    /// 介质类型（CD-R / DVD+RW / BD-RE…）；没放盘是空串
    pub media: String,
    /// blank / appendable / full / no-media
    pub status: String,
}

/// 介质状态 → 名字后面的括注；不认识的状态不括注
fn status_note(status: &str) -> &'static str {
    match status {
        "blank" => "空白",
        "appendable" => "可追加",
        "full" => "已满",
        "no-media" => "无介质",
        _ => "",
    }
}

impl Device {
    /// 叫什么：厂商 + 型号；都没有时是设备节点，再没有就叫「刻录机」
    pub fn name(&self) -> String {
        let named = format!("{} {}", self.vendor.trim(), self.product.trim());
        let named = named.trim();
        if !named.is_empty() {
            return named.to_owned();
        }
        if !self.path.is_empty() {
            return self.path.clone();
        }
        UNNAMED_DEVICE.to_owned()
    }

    /// 下拉里的一行：「1 · HL-DT-ST DVDRAM · DVD-RW（空白）」
    pub fn label(&self) -> String {
        let mut label = format!("{} · {}", self.index + 1, self.name());
        if !self.media.is_empty() {
            label.push_str(" · ");
            label.push_str(&self.media);
        }
        let note = status_note(&self.status);
        if !note.is_empty() {
            label.push('（');
            label.push_str(note);
            label.push('）');
        }
        label
    }

    /// 这张盘擦了还能重写（CD-RW / DVD-RW / BD-RE…）。DVD+RW 天生覆盖写、不用擦，
    /// 不算进来——「先擦空再烧」那一行只给擦得动的盘看
    pub fn erasable(&self) -> bool {
        (self.media.contains("RW") || self.media.contains("RE")) && self.media != "DVD+RW"
    }

    /// 选了它、还没动手之前该提醒的话：没放盘、盘已写满；不用提醒是 None。只提醒不拦——
    /// 拦不拦由引擎定（检测与动手之间盘可能换过）
    pub fn caution(&self) -> Option<&'static str> {
        match self.status.as_str() {
            "no-media" => Some("这台刻录机里没有光盘——放好盘再点「刷新」"),
            "full" if self.erasable() => {
                Some("这张盘已经写满——要接着用得先擦空（下面勾「先擦空再烧」），或换一张盘")
            }
            "full" => Some("这张盘已经写满、也擦不掉——换一张盘再点「刷新」"),
            _ => None,
        }
    }
}

/// 是不是镜像文件（看扩展名，不分大小写）：同名的文件夹不算——它是数据
pub fn is_image(path: &str) -> bool {
    if Path::new(path).is_dir() {
        return false;
    }
    Path::new(path).extension().is_some_and(|extension| {
        let extension = extension.to_string_lossy().to_ascii_lowercase();
        IMAGE_EXTENSIONS.contains(&extension.as_str())
    })
}

/// 清单收不收（纯逻辑）：镜像文件引擎只肯单独刻一个——清单里已经有东西时再来镜像、
/// 清单里有镜像时再来别的，都不收（引擎到了也会这么拒，这里提前说一声，省得任务跑到一半失败）。
/// 去重保序；返回（收下的，没收的）
pub fn admit(existing: &[String], incoming: &[String]) -> (Vec<String>, Vec<String>) {
    let mut kept: Vec<String> = Vec::new();
    let mut refused: Vec<String> = Vec::new();
    let mut holds_image = existing.iter().any(|path| is_image(path));
    for path in incoming {
        if existing.contains(path) || kept.contains(path) {
            continue;
        }
        let image = is_image(path);
        let anything_there = !existing.is_empty() || !kept.is_empty();
        if (image && anything_there) || (!image && holds_image) {
            refused.push(path.clone());
            continue;
        }
        holds_image |= image;
        kept.push(path.clone());
    }
    (kept, refused)
}

/// 没收的那几个怎么说：「镜像文件（.iso / .img / .bin）只能单独刻录，已跳过 a.iso、b.txt」；
/// 多了点名前几个，其余报数
pub fn refusal_note(refused: &[String]) -> String {
    let mut names: Vec<String> = refused
        .iter()
        .take(REFUSED_NAMES_SHOWN)
        .map(|path| file_name(path).to_owned())
        .collect();
    if refused.len() > REFUSED_NAMES_SHOWN {
        names.push(format!("等 {} 项", refused.len()));
    }
    format!(
        "镜像文件（.iso / .img / .bin）只能单独刻录，已跳过 {}",
        names.join("、")
    )
}

/// `zpack burn devices` 的回信 → 刻录机清单。失败带出引擎的原因；信封里没有清单也算失败
pub fn devices_from(reply: &Reply) -> Result<Vec<Device>, String> {
    if !reply.is_ok() {
        return Err(reply
            .error_info
            .clone()
            .unwrap_or_else(|| DEVICE_FAILURE.to_owned()));
    }
    let list = reply
        .data_value()
        .and_then(|data| {
            data.get("devices")
                .and_then(serde_json::Value::as_array)
                .cloned()
        })
        .ok_or_else(|| DEVICE_FAILURE.to_owned())?;
    Ok(list
        .iter()
        .enumerate()
        .map(|(position, item)| device_from(item, position))
        .collect())
}

/// 清单里的一行 → 一台刻录机；缺的字段留空，没有序号的按它排的位置算
fn device_from(item: &serde_json::Value, position: usize) -> Device {
    let text = |key: &str| {
        item.get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    Device {
        index: item
            .get("index")
            .and_then(serde_json::Value::as_u64)
            .map_or(position, |index| index as usize),
        path: text("path"),
        vendor: text("vendor"),
        product: text("product"),
        media: text("media"),
        status: text("status"),
    }
}

/// 卷标最后写到盘上长什么样。与引擎的清洗是同一个算法（大写、只留 A-Z / 0-9 / 下划线、
/// 首尾的下划线去掉、最多 30 个、一个不剩是 ZPACK）——这里只拿它预告，写什么仍由引擎定
pub fn effective_volume_id(raw: &str) -> String {
    let mut label: String = raw
        .trim()
        .chars()
        .map(|character| character.to_ascii_uppercase())
        .filter(|character| {
            character.is_ascii_uppercase() || character.is_ascii_digit() || *character == '_'
        })
        .collect();
    while label.starts_with('_') {
        label.remove(0);
    }
    while label.ends_with('_') {
        label.pop();
    }
    if label.is_empty() {
        return FALLBACK_VOLUME_ID.to_owned();
    }
    label.truncate(VOLUME_ID_MAX_CHARS);
    label
}

/// 用户填的卷标里有没有引擎存不下的字符（空着 = 没填，不算）：只换了大小写的也不算——
/// 与引擎「要说一声」的判定同一条
pub fn volume_id_is_mangled(raw: &str) -> bool {
    let typed = raw.trim();
    !typed.is_empty() && effective_volume_id(typed) != typed.to_ascii_uppercase()
}

/// 给引擎的参数。输入在前、旗标在后——引擎把第一个 `-` 开头的参数之后的都当旗标，
/// 旗标写在前面输入就没了。`speed` 是 [`SPEEDS`] 的下标；`blank` 只有选中的盘擦得动才传
pub fn arguments(
    inputs: &[String],
    device: usize,
    speed: usize,
    mode: WriteMode,
    blank: bool,
    volume_id: &str,
) -> Vec<String> {
    let mut args = vec![BURN_COMMAND.to_owned()];
    args.extend(inputs.iter().cloned());
    args.extend(["--device".to_owned(), device.to_string()]);
    if let Some((_, multiply)) = SPEEDS.get(speed).filter(|(_, multiply)| *multiply > 0) {
        args.extend(["--speed".to_owned(), multiply.to_string()]);
    }
    args.extend(["--mode".to_owned(), mode.argument().to_owned()]);
    if blank {
        args.push("--blank".to_owned());
    }
    let volume_id = volume_id.trim();
    if !volume_id.is_empty() {
        args.extend(["--volid".to_owned(), volume_id.to_owned()]);
    }
    args
}

/// 任务卡上的标题：「刻录 照片」；好几项时「刻录 3 项」
pub fn title(inputs: &[String]) -> String {
    match inputs {
        [] => BURN_LABEL.to_owned(),
        [single] => format!("{BURN_LABEL} {}", file_name(single)),
        many => format!("{BURN_LABEL} {} 项", many.len()),
    }
}

/// 刻录机那一行左列的提示
pub fn device_hint(count: usize, probing: bool, failed: bool) -> String {
    if count > 0 {
        format!("共 {count} 台")
    } else if probing {
        "正在检测…".to_owned()
    } else if failed {
        "检测失败".to_owned()
    } else {
        BLOCK_NO_BURNER.to_owned()
    }
}

/// 主按钮此刻点不动的原因（点得动是空串）。清单与刻录机缺一不可；上一回数到的刻录机
/// 还留着时，这一回数失败了也照旧能用
pub fn blocker(has_inputs: bool, has_devices: bool, probing: bool, failed: bool) -> &'static str {
    if !has_inputs {
        BLOCK_NO_CONTENT
    } else if has_devices {
        ""
    } else if probing {
        BLOCK_PROBING
    } else if failed {
        BLOCK_PROBE_FAILED
    } else {
        BLOCK_NO_BURNER
    }
}

/// 刻录成功后从信封里读出摘要：镜像多大、封没封盘、先擦空过没有。刻录没有产物文件——
/// 「显示」钮与「打开文件夹」都不出
pub fn summarize(reply: &Reply, task: &mut TaskInfo) {
    task.product = None;
    task.folder = None;
    let data = reply.data_value();
    let flag = |name: &str| {
        data.as_ref()
            .and_then(|data| data.get(name))
            .is_some_and(|value| *value == serde_json::Value::Bool(true))
    };
    let mut parts: Vec<String> = vec!["刻录完成".to_owned()];
    if let Some(size) = reply.data_u64("size_bytes") {
        parts.push(format!("镜像 {}", human_size(size)));
    }
    match reply.data_str("mode").as_deref() {
        Some("mastered") => parts.push("已封盘".to_owned()),
        Some(_) => parts.push("不封盘".to_owned()),
        None => {}
    }
    if flag("blank") {
        parts.push("先擦空过".to_owned());
    }
    task.result = Some(parts.join(" · "));
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::tasks::TaskState;

    /// 一个用例一个草稿目录
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "zpack-burn-plan-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("建目录");
            Scratch(dir)
        }

        fn text(&self, relative: &str) -> String {
            self.0.join(relative).to_str().unwrap().to_owned()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn owned(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// 一台刻录机（字段随用例改）
    fn device(media: &str, status: &str) -> Device {
        Device {
            index: 0,
            path: "/dev/disk2".to_owned(),
            vendor: "HL-DT-ST".to_owned(),
            product: "DVDRAM".to_owned(),
            media: media.to_owned(),
            status: status.to_owned(),
        }
    }

    /// 成功的信封，data 原样给
    fn reply(data: &str) -> Reply {
        Reply {
            exit_code: 0,
            data: Some(data.to_owned()),
            error_info: None,
            stdout: None,
            stdout_base64: None,
            cancelled: false,
        }
    }

    /// 镜像文件看扩展名、不分大小写；同名的文件夹是数据
    #[test]
    fn images_are_known_by_their_extension() {
        let scratch = Scratch::new();
        std::fs::write(scratch.text("a.ISO"), "x").unwrap();
        std::fs::create_dir_all(scratch.0.join("looks-like-an.img")).unwrap();
        std::fs::write(scratch.text("b.txt"), "x").unwrap();
        assert!(is_image(&scratch.text("a.ISO")));
        assert!(is_image(&scratch.text("b.bin")));
        assert!(!is_image(&scratch.text("b.txt")));
        assert!(!is_image(&scratch.text("looks-like-an.img")));
    }

    /// 镜像只能单独一个：清单有东西时镜像不收、清单有镜像时别的都不收；去重保序
    #[test]
    fn an_image_is_admitted_only_on_its_own() {
        let (kept, refused) = admit(&owned(&["照片"]), &owned(&["盘.iso", "零散.txt"]));
        assert_eq!(kept, owned(&["零散.txt"]));
        assert_eq!(refused, owned(&["盘.iso"]));

        let (kept, refused) = admit(&owned(&["盘.iso"]), &owned(&["照片", "a.txt"]));
        assert!(kept.is_empty());
        assert_eq!(refused, owned(&["照片", "a.txt"]));

        // 一次拖进来镜像加别的：先到的留下，后来的让路
        let (kept, refused) = admit(&[], &owned(&["盘.iso", "零散.txt"]));
        assert_eq!(kept, owned(&["盘.iso"]));
        assert_eq!(refused, owned(&["零散.txt"]));
        let (kept, refused) = admit(&[], &owned(&["零散.txt", "盘.iso"]));
        assert_eq!(kept, owned(&["零散.txt"]));
        assert_eq!(refused, owned(&["盘.iso"]));
        // 两个镜像也不行
        let (kept, refused) = admit(&[], &owned(&["one.iso", "two.iso"]));
        assert_eq!(kept, owned(&["one.iso"]));
        assert_eq!(refused, owned(&["two.iso"]));

        // 重复的不加，顺序不动
        let (kept, refused) = admit(
            &owned(&["b.txt", "a.txt"]),
            &owned(&["a.txt", "c.txt", "c.txt"]),
        );
        assert_eq!(kept, owned(&["c.txt"]));
        assert!(refused.is_empty());
    }

    /// 提示点名没收的几个；多了报数
    #[test]
    fn the_refusal_names_what_was_skipped() {
        assert_eq!(
            refusal_note(&owned(&["/tmp/盘.iso"])),
            "镜像文件（.iso / .img / .bin）只能单独刻录，已跳过 盘.iso"
        );
        assert_eq!(
            refusal_note(&owned(&["/a.iso", "/b.img", "/c.bin", "/d.txt"])),
            "镜像文件（.iso / .img / .bin）只能单独刻录，已跳过 a.iso、b.img、c.bin、等 4 项"
        );
    }

    /// 刻录机的名字：厂商型号 + 介质 + 状态；擦得动与否；该提醒的话
    #[test]
    fn devices_are_named_and_judged() {
        let mut burner = device("DVD-RW", "blank");
        burner.index = 1;
        assert_eq!(burner.label(), "2 · HL-DT-ST DVDRAM · DVD-RW（空白）");
        assert_eq!(burner.caution(), None);
        assert!(burner.erasable());

        assert_eq!(
            device("DVD+RW", "appendable").label(),
            "1 · HL-DT-ST DVDRAM · DVD+RW（可追加）"
        );
        assert!(
            !device("DVD+RW", "appendable").erasable(),
            "DVD+RW 天生覆盖写"
        );
        assert!(device("CD-RW", "full").erasable());
        assert!(device("BD-RE", "blank").erasable());
        assert!(!device("DVD-R", "blank").erasable());
        assert!(!device("", "no-media").erasable());

        assert!(
            device("DVD-R", "no-media")
                .caution()
                .is_some_and(|note| note.contains("没有光盘"))
        );
        assert!(
            device("DVD-RW", "full")
                .caution()
                .is_some_and(|note| note.contains("先擦空"))
        );
        assert!(
            device("DVD-R", "full")
                .caution()
                .is_some_and(|note| note.contains("换一张盘"))
        );

        // 没有厂商型号：设备节点；连节点都没有：刻录机
        let bare = Device {
            path: "/dev/sr0".to_owned(),
            ..Device::default()
        };
        assert_eq!(bare.label(), "1 · /dev/sr0");
        assert_eq!(Device::default().label(), "1 · 刻录机");
    }

    /// 回信 → 清单：键缺了留空、序号缺了按位置算；失败与没有清单都带原因
    #[test]
    fn the_device_list_is_read_from_the_reply() {
        let devices = devices_from(&reply(
            r#"{"devices":[{"index":0,"path":"/dev/disk2","vendor":"HL-DT-ST","product":"DVDRAM","media":"DVD-R"},{"path":"/dev/sr0"}]}"#,
        ))
        .expect("读得出");
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0], device("DVD-R", ""));
        // 没报序号的按它排的位置算
        assert_eq!(
            devices[1],
            Device {
                index: 1,
                path: "/dev/sr0".to_owned(),
                ..Device::default()
            }
        );
        assert_eq!(devices_from(&reply(r#"{"devices":[]}"#)), Ok(Vec::new()));
        assert_eq!(devices_from(&reply("{}")), Err(DEVICE_FAILURE.to_owned()));

        let failed = Reply {
            exit_code: 1,
            error_info: Some("暂不支持 Windows：还没接系统的 IMAPI2".to_owned()),
            ..reply("")
        };
        assert_eq!(
            devices_from(&failed),
            Err("暂不支持 Windows：还没接系统的 IMAPI2".to_owned())
        );
    }

    /// 参数：输入在前旗标在后；自动不带 `--speed`；卷标空着不带；擦空按需
    #[test]
    fn arguments_put_the_inputs_before_the_flags() {
        let inputs = owned(&["/tmp/照片", "/tmp/零散.txt"]);
        assert_eq!(
            arguments(&inputs, 1, 2, WriteMode::Mastered, true, " 我的 photos "),
            owned(&[
                "burn",
                "/tmp/照片",
                "/tmp/零散.txt",
                "--device",
                "1",
                "--speed",
                "8",
                "--mode",
                "mastered",
                "--blank",
                "--volid",
                "我的 photos",
            ])
        );
        assert_eq!(
            arguments(&owned(&["/tmp/照片"]), 0, 0, WriteMode::Multi, false, "  "),
            owned(&["burn", "/tmp/照片", "--device", "0", "--mode", "multi"])
        );
        assert_eq!(title(&inputs), "刻录 2 项");
        assert_eq!(title(&owned(&["/tmp/照片"]),), "刻录 照片");
        assert_eq!(title(&[]), "刻录");
    }

    /// 卷标的预告与引擎的清洗对得上：引擎单测里的那几组原样拿来
    #[test]
    fn the_volume_id_preview_mirrors_the_engine() {
        assert_eq!(effective_volume_id("  "), "ZPACK");
        assert_eq!(effective_volume_id("Holiday"), "HOLIDAY");
        assert_eq!(effective_volume_id(" holiday 2026 "), "HOLIDAY2026");
        assert_eq!(effective_volume_id("我的 photos"), "PHOTOS");
        assert_eq!(effective_volume_id("_a_b_"), "A_B");
        assert_eq!(
            effective_volume_id(&"A".repeat(40)).len(),
            VOLUME_ID_MAX_CHARS
        );
        assert!(!volume_id_is_mangled("  "));
        assert!(!volume_id_is_mangled("Holiday"), "只换大小写不算");
        assert!(volume_id_is_mangled("holiday 2026"));
        assert!(volume_id_is_mangled("我的照片"));
    }

    /// 主按钮的话：缺内容、缺刻录机各说各的；上一回的刻录机还在时这一回数失败不拦
    #[test]
    fn the_button_says_what_blocks_burning() {
        assert_eq!(blocker(false, false, false, false), BLOCK_NO_CONTENT);
        assert_eq!(blocker(false, true, false, false), BLOCK_NO_CONTENT);
        assert_eq!(blocker(true, true, true, true), "");
        assert_eq!(blocker(true, false, true, false), BLOCK_PROBING);
        assert_eq!(blocker(true, false, false, true), BLOCK_PROBE_FAILED);
        assert_eq!(blocker(true, false, false, false), BLOCK_NO_BURNER);
        assert_eq!(device_hint(2, false, false), "共 2 台");
        assert_eq!(device_hint(0, true, false), "正在检测…");
        assert_eq!(device_hint(0, false, true), "检测失败");
        assert_eq!(device_hint(0, false, false), BLOCK_NO_BURNER);
    }

    /// 摘要：镜像多大、封没封盘、先擦空过没有；没有产物
    #[test]
    fn the_summary_tells_what_was_written() {
        let mut task = TaskInfo {
            id: "task-1".to_owned(),
            title: "刻录 照片".to_owned(),
            verb: "刻录".to_owned(),
            state: TaskState::Running,
            percent: None,
            detail: String::new(),
            result: None,
            folder: Some("/guessed".to_owned()),
            product: Some("/guessed".to_owned()),
        };
        summarize(
            &reply(
                r#"{"image":"/tmp/z.iso","size_bytes":734003200,"mode":"mastered","close":true,"blank":true}"#,
            ),
            &mut task,
        );
        assert_eq!(
            task.result.as_deref(),
            Some("刻录完成 · 镜像 700MB · 已封盘 · 先擦空过")
        );
        assert!(task.folder.is_none() && task.product.is_none());

        summarize(
            &reply(
                r#"{"image":"/tmp/z.iso","size_bytes":123,"mode":"multi","close":false,"blank":false}"#,
            ),
            &mut task,
        );
        assert_eq!(
            task.result.as_deref(),
            Some("刻录完成 · 镜像 123B · 不封盘")
        );
    }
}
