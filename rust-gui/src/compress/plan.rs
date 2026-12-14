//! 压缩台的出参计划：包名、保存位置、给引擎的参数与完成摘要。全是纯函数，单测守着；
//! 画面在 view.rs，状态在 state.rs。

use std::path::{Path, PathBuf};

use crate::engine::Reply;
use crate::format::human_size;
use crate::paths::numbered_path;
use crate::tasks::TaskInfo;

/// 写面格式：后缀即格式。rar 只读，不出现在写选项
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    /// 官方 7-Zip 引擎：加密连文件名一起加密
    SevenZip,
    TarGz,
    Tar,
}

/// 后缀下拉的可选格式（顺序即下拉顺序）
pub const FORMATS: [Format; 4] = [Format::Zip, Format::SevenZip, Format::TarGz, Format::Tar];

/// 压缩级别的缺省值与上限
pub const DEFAULT_LEVEL: u8 = 6;
pub const MAX_LEVEL: u8 = 9;

impl Format {
    /// 文件名后缀
    pub fn suffix(self) -> &'static str {
        match self {
            Format::Zip => ".zip",
            Format::SevenZip => ".7z",
            Format::TarGz => ".tar.gz",
            Format::Tar => ".tar",
        }
    }

    /// 这种格式能不能加密码
    pub fn encryptable(self) -> bool {
        matches!(self, Format::Zip | Format::SevenZip)
    }

    /// 后缀 → 格式；认不出的按 ZIP
    pub fn from_suffix(suffix: &str) -> Self {
        FORMATS
            .into_iter()
            .find(|format| format.suffix() == suffix)
            .unwrap_or(Format::Zip)
    }
}

/// 分卷预设：`value` 即引擎 `--volume-size` 直传串，`label` 是展示文案。
/// 按各平台实测的上限取整，光盘档以「刻录」点名用途
pub struct VolumePreset {
    pub value: &'static str,
    pub label: &'static str,
}

/// 分卷预设（下拉中段的顺序）
pub const VOLUME_PRESETS: [VolumePreset; 5] = [
    VolumePreset {
        value: "gmail",
        label: "Gmail · 25MB",
    },
    VolumePreset {
        value: "50MB",
        label: "邮箱 · 50MB",
    },
    VolumePreset {
        value: "1GB",
        label: "微信 · 1GB",
    },
    VolumePreset {
        value: "cd",
        label: "VCD 刻录 · 700MB",
    },
    VolumePreset {
        value: "dvd",
        label: "DVD 刻录 · 4.7GB",
    },
];

/// 下拉里「不分卷」与「自定义」两项的名字
pub const VOLUME_NONE_LABEL: &str = "不分卷";
pub const VOLUME_CUSTOM_LABEL: &str = "自定义";

/// 预设文案里体积之前的那一段
const LABEL_SIZE_SEPARATOR: &str = "· ";

/// 分卷方式
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeMode {
    /// 仅产生 1 个压缩包
    None,
    /// 一档预设（[`VOLUME_PRESETS`] 的下标）
    Preset(usize),
    /// 自己填体积
    Custom,
}

impl VolumeMode {
    /// 给引擎的 `--volume-size`；不分卷是空串（旗标整个不带）
    pub fn argument(self, custom: &str) -> String {
        match self {
            VolumeMode::None => String::new(),
            VolumeMode::Preset(index) => VOLUME_PRESETS[index].value.to_owned(),
            VolumeMode::Custom => custom.trim().to_owned(),
        }
    }

    /// 下拉里的值
    pub fn select_value(self) -> &'static str {
        match self {
            VolumeMode::None => VOLUME_NONE_VALUE,
            VolumeMode::Preset(index) => VOLUME_PRESETS[index].value,
            VolumeMode::Custom => VOLUME_CUSTOM_VALUE,
        }
    }

    /// 下拉的值 → 方式；认不出的按不分卷
    pub fn from_select_value(value: &str) -> Self {
        if value == VOLUME_CUSTOM_VALUE {
            return VolumeMode::Custom;
        }
        VOLUME_PRESETS
            .iter()
            .position(|preset| preset.value == value)
            .map_or(VolumeMode::None, VolumeMode::Preset)
    }

    /// 这个选择对产物的影响（「仅产生 1 个压缩包」或「超过 X 自动切为多卷」）；
    /// 自定义的在界面另说
    pub fn hint(self) -> String {
        match self {
            VolumeMode::None => "仅产生 1 个压缩包".to_owned(),
            VolumeMode::Preset(index) => {
                let (_, size) = VOLUME_PRESETS[index]
                    .label
                    .split_once(LABEL_SIZE_SEPARATOR)
                    .unwrap_or((VOLUME_PRESETS[index].label, ""));
                format!("超过 {size} 自动切为多卷（.001、.002…）")
            }
            VolumeMode::Custom => "按填写的体积切为多卷（.001、.002…）".to_owned(),
        }
    }
}

/// 密码方式
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordMode {
    /// 不加密
    None,
    /// 加密（zip 是 WinZip AES-256；7z 连文件名一起加密）
    Encrypt,
}

/// 下拉里两种密码方式的名字
pub const PASSWORD_NONE_LABEL: &str = "无密码";
pub const PASSWORD_ENCRYPT_LABEL: &str = "加密";

impl PasswordMode {
    /// 下拉里的值
    pub fn select_value(self) -> &'static str {
        match self {
            PasswordMode::None => PASSWORD_NONE_VALUE,
            PasswordMode::Encrypt => PASSWORD_ENCRYPT_VALUE,
        }
    }

    /// 下拉的值 → 方式；认不出的按不加密
    pub fn from_select_value(value: &str) -> Self {
        match value {
            PASSWORD_ENCRYPT_VALUE => PasswordMode::Encrypt,
            _ => PasswordMode::None,
        }
    }
}

/// 下拉里「不分卷」与「自定义」两项的值（预设项的值就是预设自己的 `value`）
pub const VOLUME_NONE_VALUE: &str = "none";
pub const VOLUME_CUSTOM_VALUE: &str = "custom";

/// 下拉里两种密码方式的值
pub const PASSWORD_NONE_VALUE: &str = "none";
pub const PASSWORD_ENCRYPT_VALUE: &str = "encrypt";

/// 默认包名 = 首输入去扩展名（目录即目录名）
pub fn default_name(inputs: &[String]) -> String {
    inputs
        .first()
        .map(|first| file_stem(first))
        .unwrap_or_default()
}

/// 路径最后一段去掉扩展名的部分；扩展名只看文件名里最后一个点（点在开头也算，同 Go 的 filepath.Ext）
fn file_stem(path: &str) -> String {
    let name = path.rsplit(std::path::is_separator).next().unwrap_or(path);
    match name.rfind('.') {
        Some(dot) => name[..dot].to_owned(),
        None => name.to_owned(),
    }
}

/// 归档的落点（同引擎派发的算法）：目录 = 首输入所在目录，名字 = 首输入去扩展名 + 格式后缀；
/// `name_override`（去换行后非空）替换名字——用户把后缀一起敲进去也去掉，扩展名由格式定；
/// `out_dir_override`（去换行后非空）替换目录。同名不覆盖：已在的加序号。
/// `is_taken` 判「这个路径已经有人占了」。清单是空的就没有落点
pub fn output_path(
    inputs: &[String],
    format: Format,
    name_override: &str,
    out_dir_override: &str,
    is_taken: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let first = inputs.first()?;
    let (parent, _) = split_dir_name(first);
    let mut base = file_stem(first);
    let name_override = name_override.replace(['\n', '\r'], "");
    if !name_override.trim().is_empty() {
        // 先取最后一段（名字里带了路径也只留文件名），再去掉用户敲进去的后缀
        let override_name = crate::paths::file_name(name_override.trim());
        base = file_stem(override_name);
    }
    let mut parent = parent.to_owned();
    let out_dir_override = out_dir_override.replace(['\n', '\r'], "");
    if !out_dir_override.trim().is_empty() {
        parent = out_dir_override.trim().to_owned();
    }
    let wanted = PathBuf::from(parent).join(format!("{base}{}", format.suffix()));
    Some(numbered_path(&wanted, is_taken))
}

/// 默认的保存目录 = 首输入所在目录；清单空着时是空串
pub fn default_dir(inputs: &[String]) -> String {
    inputs
        .first()
        .map(|first| split_dir_name(first).0.to_owned())
        .unwrap_or_default()
}

/// 路径拆成「目录」与「文件名」（目录不带尾斜杠，同 Go 的 filepath.Dir）：
/// 没有目录段是当前目录 `.`，文件直接在根下时目录是 `/`
fn split_dir_name(path: &str) -> (&str, &str) {
    match path.rfind(std::path::is_separator) {
        Some(0) => ("/", &path[1..]),
        Some(position) => (&path[..position], &path[position + 1..]),
        None => (".", path),
    }
}

/// 给引擎的参数：`compress <输入...> --output <落点> --level <级别>`，分卷与密码有才带
pub fn arguments(
    inputs: &[String],
    output: &Path,
    level: u8,
    password: &str,
    volume: &str,
) -> Vec<String> {
    let mut arguments: Vec<String> = vec!["compress".to_owned()];
    arguments.extend(inputs.iter().cloned());
    arguments.push("--output".to_owned());
    arguments.push(output.to_string_lossy().into_owned());
    arguments.push("--level".to_owned());
    arguments.push(level.to_string());
    if !volume.is_empty() {
        arguments.push("--volume-size".to_owned());
        arguments.push(volume.to_owned());
    }
    if !password.is_empty() {
        arguments.push("--password".to_owned());
        arguments.push(password.to_owned());
    }
    arguments
}

/// 实际带上的密码：格式支持加密、又选了加密才有
pub fn effective_password(format: Format, mode: PasswordMode, password: &str) -> String {
    if format.encryptable() && mode == PasswordMode::Encrypt {
        password.to_owned()
    } else {
        String::new()
    }
}

/// 清单里把第 `from` 项挪到第 `to` 项的位置上（其余项相对顺序不变）；原地不动返回 false
pub fn move_item<T>(items: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from >= items.len() || to >= items.len() || from == to {
        return false;
    }
    let item = items.remove(from);
    items.insert(to, item);
    true
}

/// 压缩成功后从信封里读出产物与摘要：产物以引擎为准（分卷时是 `.001`，原档已被引擎换掉），
/// 摘要是「N 个文件 · 体积」
pub fn summarize(reply: &Reply, task: &mut TaskInfo) {
    if let Some(archive) = reply.data_str("archive") {
        task.folder = Some(
            Path::new(&archive)
                .parent()
                .map(|parent| parent.to_string_lossy().into_owned())
                .unwrap_or_default(),
        );
        task.product = Some(archive);
    }
    let file_count = reply.data_u64("file_count").unwrap_or(0);
    task.result = Some(if file_count > 0 {
        format!(
            "{file_count} 个文件 · {}",
            human_size(reply.data_u64("size_bytes").unwrap_or(0))
        )
    } else {
        task.product
            .as_deref()
            .map(|product| crate::paths::file_name(product).to_owned())
            .unwrap_or_else(|| task.title.clone())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    /// 默认包名 = 首输入去扩展名；目录即目录名；隐藏文件（点在开头）与多重后缀各按最后一个点
    #[test]
    fn default_name_strips_the_last_extension() {
        let inputs = ["/tmp/x/季度报表.xlsx".to_owned(), "/tmp/y/b.txt".to_owned()];
        assert_eq!(default_name(&inputs), "季度报表");
        assert_eq!(
            default_name(&["/tmp/x/photos.tar.gz".to_owned()]),
            "photos.tar"
        );
        assert_eq!(default_name(&["/tmp/x/.bashrc".to_owned()]), "");
        assert_eq!(default_name(&[]), "");
    }

    /// 落点：目录跟首输入、名字跟首输入；改了名字与目录都听用户的；同名加序号
    #[test]
    fn output_path_follows_overrides_and_numbers_clashes() {
        let inputs = ["/tmp/work/a.txt".to_owned()];
        let free = |_: &Path| false;
        assert_eq!(
            output_path(&inputs, Format::Zip, "", "", free),
            Some(PathBuf::from("/tmp/work/a.zip"))
        );
        assert_eq!(
            output_path(&inputs, Format::TarGz, "报告.zip", "", free),
            Some(PathBuf::from("/tmp/work/报告.tar.gz"))
        );
        assert_eq!(
            output_path(&inputs, Format::Tar, "", " /tmp/out\n", free),
            Some(PathBuf::from("/tmp/out/a.tar"))
        );
        assert_eq!(output_path(&[], Format::Zip, "", "", free), None);
        let taken = |path: &Path| text(path) == "/tmp/work/a.zip";
        assert_eq!(
            output_path(&inputs, Format::Zip, "", "", taken),
            Some(PathBuf::from("/tmp/work/a 2.zip"))
        );
    }

    /// 改名字时把后缀一起去掉——扩展名由格式定
    #[test]
    fn name_override_drops_the_suffix_the_user_typed() {
        let inputs = ["/tmp/work/a.txt".to_owned()];
        let output = output_path(&inputs, Format::SevenZip, "归 档.7z\n", "", |_| false);
        assert_eq!(output, Some(PathBuf::from("/tmp/work/归 档.7z")));
    }

    /// 参数的顺序：清单在前，然后 output、level；分卷与密码有才带
    #[test]
    fn arguments_carry_only_what_is_set() {
        let inputs = ["/tmp/a".to_owned(), "/tmp/b".to_owned()];
        assert_eq!(
            arguments(&inputs, Path::new("/tmp/out.zip"), 6, "", ""),
            vec![
                "compress",
                "/tmp/a",
                "/tmp/b",
                "--output",
                "/tmp/out.zip",
                "--level",
                "6"
            ]
        );
        assert_eq!(
            arguments(&inputs, Path::new("/tmp/out.zip"), 0, "pw", "dvd")[6..],
            vec!["0", "--volume-size", "dvd", "--password", "pw"]
        );
    }

    /// 密码只在格式支持、又选了加密时才带
    #[test]
    fn password_needs_an_encryptable_format() {
        assert_eq!(
            effective_password(Format::Zip, PasswordMode::Encrypt, "pw"),
            "pw"
        );
        assert_eq!(
            effective_password(Format::TarGz, PasswordMode::Encrypt, "pw"),
            ""
        );
        assert_eq!(
            effective_password(Format::Zip, PasswordMode::None, "pw"),
            ""
        );
    }

    /// 挪动：往后挪、往前挪，其余项相对顺序不变；越界或原地不动什么都不做
    #[test]
    fn move_item_keeps_the_others_in_order() {
        let mut items = vec!["a", "b", "c", "d"];
        assert!(move_item(&mut items, 0, 2));
        assert_eq!(items, ["b", "c", "a", "d"]);
        assert!(move_item(&mut items, 3, 1));
        assert_eq!(items, ["b", "d", "c", "a"]);
        assert!(move_item(&mut items, 2, 0));
        assert_eq!(items, ["c", "b", "d", "a"]);
        assert!(!move_item(&mut items, 1, 1));
        assert!(!move_item(&mut items, 1, 9));
        assert_eq!(items, ["c", "b", "d", "a"]);
    }

    /// 默认保存目录 = 首输入所在目录；清单空着时是空串
    #[test]
    fn default_dir_is_where_the_first_input_lives() {
        assert_eq!(
            default_dir(&["/tmp/work/a.txt".to_owned(), "/other/b".to_owned()]),
            "/tmp/work"
        );
        assert_eq!(default_dir(&[]), "");
    }

    /// 目录与文件名的拆法：不带尾斜杠、根下是 `/`、没有目录段是 `.`
    #[test]
    fn dir_and_name_split_like_filepath_dir() {
        assert_eq!(split_dir_name("/tmp/work/a.txt"), ("/tmp/work", "a.txt"));
        assert_eq!(split_dir_name("/a"), ("/", "a"));
        assert_eq!(split_dir_name("a.txt"), (".", "a.txt"));
    }

    /// 分卷：预设直传值、提示带体积；不分卷不带旗标
    #[test]
    fn volume_modes_map_to_arguments_and_hints() {
        assert_eq!(VolumeMode::None.argument(""), "");
        assert_eq!(VolumeMode::None.hint(), "仅产生 1 个压缩包");
        assert_eq!(VOLUME_PRESETS[0].label, "Gmail · 25MB");
        assert_eq!(VolumeMode::Preset(0).argument(""), "gmail");
        assert_eq!(
            VolumeMode::Preset(4).hint(),
            "超过 4.7GB 自动切为多卷（.001、.002…）"
        );
        assert_eq!(VolumeMode::Custom.argument(" 300MB "), "300MB");
    }

    /// 下拉的值与分卷方式互认；认不出的按缺省
    #[test]
    fn select_values_map_back_to_modes() {
        for mode in [VolumeMode::None, VolumeMode::Preset(2), VolumeMode::Custom] {
            assert_eq!(VolumeMode::from_select_value(mode.select_value()), mode);
        }
        assert_eq!(VolumeMode::from_select_value("nope"), VolumeMode::None);
        assert_eq!(Format::from_suffix(".tar.gz"), Format::TarGz);
        assert_eq!(Format::from_suffix(".rar"), Format::Zip);
        for mode in [PasswordMode::None, PasswordMode::Encrypt] {
            assert_eq!(PasswordMode::from_select_value(mode.select_value()), mode);
        }
        assert_eq!(PasswordMode::from_select_value("nope"), PasswordMode::None);
    }

    /// 摘要：产物以信封为准（分卷时是 .001），摘要带文件数与体积；信封里没有就留原来的
    #[test]
    fn summarize_reads_the_envelope() {
        let mut task = TaskInfo {
            id: "task-1".to_owned(),
            title: "out.zip".to_owned(),
            verb: "压缩".to_owned(),
            state: crate::tasks::TaskState::Running,
            percent: None,
            detail: String::new(),
            result: None,
            folder: None,
            product: Some("/tmp/out.zip".to_owned()),
        };
        let reply = Reply {
            exit_code: 0,
            data: Some(
                r#"{"archive":"/tmp/out.zip.001","file_count":12,"size_bytes":3145728}"#.to_owned(),
            ),
            error_info: None,
            stdout: None,
            stdout_base64: None,
            cancelled: false,
        };
        summarize(&reply, &mut task);
        assert_eq!(task.product.as_deref(), Some("/tmp/out.zip.001"));
        assert_eq!(task.folder.as_deref(), Some("/tmp"));
        assert_eq!(task.result.as_deref(), Some("12 个文件 · 3MB"));

        let mut bare = TaskInfo {
            result: None,
            ..task.clone()
        };
        summarize(
            &Reply {
                data: None,
                ..reply
            },
            &mut bare,
        );
        assert_eq!(bare.result.as_deref(), Some("out.zip.001"));
    }
}
