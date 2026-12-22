//! 压缩侧的条目收集：目录以目录名为包内根前缀递归（字典序）、多文件按文件名平铺进包根、
//! `.zpackignore` 与排除规则同源、目录项不写入（空目录不保留）。`core/common.go` 的
//! `collectCompressTasks` 的移植——顺序即包内顺序（同输入产出确定的归档）。
//!
//! 比 Go 多拦两类必错的输入（Go 会写出自家都解不开的归档，或卡死在管道文件上）：
//! 包内重名、非常规文件（判定在收集期，报错在各格式自己的写入口）。

use std::ffi::OsString;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::EngineError;
use super::common::{is_excluded_path, normalize_nfc_bytes};
use super::zpackignore::{IgnoreSet, ZPACKIGNORE_FILENAME};
use crate::contract::gopath;
use crate::contract::gostr::{GoStr, os_str_to_bytes};

/// 待压缩条目：源路径 + 包内名（收集阶段确定，顺序即包内顺序）
#[derive(Clone, Debug)]
pub struct CompressTask {
    /// 源文件绝对路径（原样字节——目录里的名字可能不是合法 UTF-8）
    pub source_path: OsString,
    /// 包内名，恒 `/` 风格；是否合法 UTF-8 留给各格式自己的写入口判
    pub entry_name: GoStr,
    /// 收集时的尺寸：普通文件 = 字节数；符号链接 = 目标路径串的长度（不入包，无意义）
    pub size: u64,
    /// 权限位（只取 perm 位）
    pub perm: u32,
    /// 修改时间（原始精度，各格式自己截断）
    pub modified: SystemTime,
    /// 符号链接：tar 原样保留，zip 解引用成普通文件。顶层的文件输入不算——它按目标处理
    pub is_symlink: bool,
    /// 非常规文件（FIFO / 设备 / 套接字）：任何格式都无法打包
    pub is_irregular: bool,
}

impl CompressTask {
    /// 源路径给文案用（非法字节按 U+FFFD 呈现）
    pub fn display_path(&self) -> String {
        self.source_path.to_string_lossy().into_owned()
    }
}

/// 权限位（Go `FileMode.Perm()`：只有 rwx 九位，不含 setuid / setgid / sticky）
#[cfg(unix)]
pub(super) fn perm_bits(metadata: &Metadata) -> u32 {
    use std::os::unix::fs::MetadataExt as _;
    metadata.mode() & 0o777
}

/// 非 Unix：只有只读位有意义——只读记 0444，可写记 0644
#[cfg(not(unix))]
pub(super) fn perm_bits(metadata: &Metadata) -> u32 {
    if metadata.permissions().readonly() {
        0o444
    } else {
        0o644
    }
}

/// 修改时间；文件系统给不出的一律按 Unix 纪元
fn modified_time(metadata: &Metadata) -> SystemTime {
    metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH)
}

/// 收集时的筛选口径
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryFilter {
    /// 打包口径：默认垃圾清单（`.DS_Store` / `__MACOSX` / …）+ `--exclude` + `.zpackignore`
    PackDefaults,
    /// 原样口径：格式转换用——条目一个不少。排除规则跟着调用现场走（当前目录的
    /// `.zpackignore`、源归档里自带的规则文件）会悄悄丢文件，转换不该受它们影响
    Everything,
}

/// 收集待压缩条目。目录输入递归遍历（目录名为包内根前缀），文件输入直接平铺进包根
/// （显式点名的文件不做排除）。包内重名直接报错——重名归档连自家 extract 都拒绝
pub fn collect_compress_tasks(
    inputs: &[String],
    exclude_items: &[String],
    ignores: &IgnoreSet,
) -> Result<Vec<CompressTask>, EngineError> {
    collect_inputs(inputs, exclude_items, ignores, EntryFilter::PackDefaults)
}

/// 原样收集：不套任何排除规则（格式转换的中转目录用）
pub fn collect_all_entries(inputs: &[String]) -> Result<Vec<CompressTask>, EngineError> {
    collect_inputs(inputs, &[], &IgnoreSet::default(), EntryFilter::Everything)
}

fn collect_inputs(
    inputs: &[String],
    exclude_items: &[String],
    ignores: &IgnoreSet,
    filter: EntryFilter,
) -> Result<Vec<CompressTask>, EngineError> {
    let mut tasks: Vec<CompressTask> = Vec::new();
    for input in inputs {
        let absolute_input = gopath::abs(input).unwrap_or_else(|_| input.clone());
        // 存在性看符号链接的目标（Go `os.Stat`）：任何 stat 失败都按不存在报
        let metadata = std::fs::metadata(&absolute_input)
            .map_err(|_| EngineError::Message(format!("路径不存在：{absolute_input}")))?;
        if !metadata.is_dir() {
            let normalized_base = normalize_nfc_bytes(gopath::base(&absolute_input).as_bytes());
            tasks.push(CompressTask {
                source_path: absolute_input.clone().into(),
                entry_name: normalized_base,
                size: metadata.len(),
                perm: perm_bits(&metadata),
                modified: modified_time(&metadata),
                is_symlink: false,
                is_irregular: !metadata.is_file(),
            });
            continue;
        }
        let input_root = PathBuf::from(&absolute_input);
        // 根目录是 `/` 时没有根名：条目名直接是绝对路径去掉前导斜杠
        let root_name = if absolute_input == "/" {
            Vec::new()
        } else {
            normalize_nfc_bytes(gopath::base(&absolute_input).as_bytes()).into_bytes()
        };
        walk_input_dir(
            &WalkContext {
                input_root: &input_root,
                root_name: &root_name,
                exclude_items,
                ignores,
                filter,
            },
            &input_root,
            b"",
            &mut tasks,
        )?;
    }
    reject_duplicate_names(&tasks)?;
    Ok(tasks)
}

/// 遍历期间不变的部分：输入根、包内的根前缀、排除规则与筛选口径
struct WalkContext<'a> {
    input_root: &'a Path,
    /// 包内的根前缀（空 = 输入根就是 `/`）
    root_name: &'a [u8],
    exclude_items: &'a [String],
    ignores: &'a IgnoreSet,
    filter: EntryFilter,
}

/// 递归遍历一个输入目录。`relative_dir` 是当前目录相对输入根的路径（空 = 根）
fn walk_input_dir(
    context: &WalkContext,
    directory: &Path,
    relative_dir: &[u8],
    tasks: &mut Vec<CompressTask>,
) -> Result<(), EngineError> {
    let WalkContext {
        input_root,
        root_name,
        exclude_items,
        ignores,
        filter,
    } = *context;
    let read_failed = |io_err: std::io::Error| {
        EngineError::Message(format!(
            "读取目录失败: {}",
            gopath::go_path_error_os("open", directory.as_os_str(), &io_err)
        ))
    };
    let mut children: Vec<(OsString, std::fs::FileType)> = Vec::new();
    for entry in std::fs::read_dir(directory).map_err(read_failed)? {
        let entry = entry.map_err(read_failed)?;
        let file_type = entry.file_type().map_err(read_failed)?;
        children.push((entry.file_name(), file_type));
    }
    // 字典序 = Go `filepath.WalkDir` 的遍历顺序（按名字的原始字节比较）
    children.sort_by(|(left_name, _), (right_name, _)| {
        os_str_to_bytes(left_name)
            .as_bytes()
            .cmp(os_str_to_bytes(right_name).as_bytes())
    });
    for (child_name, child_type) in children {
        let raw_name_bytes = os_str_to_bytes(&child_name);
        let name_bytes = normalize_nfc_bytes(raw_name_bytes.as_bytes()).into_bytes();
        let is_dir = child_type.is_dir();
        // 指向目录的符号链接不跟随（`is_dir` 取链接自身的类型）：当普通条目处理
        let mut relative_path = relative_dir.to_vec();
        if !relative_path.is_empty() {
            relative_path.push(b'/');
        }
        relative_path.extend_from_slice(&name_bytes);
        if filter == EntryFilter::PackDefaults {
            // `.zpackignore` 文件本身始终排除；排除规则拿相对输入根的路径匹配，命中的目录整棵剪掉
            if name_bytes == ZPACKIGNORE_FILENAME.as_bytes()
                || ignores.excludes(input_root, &relative_path, is_dir)
                || is_excluded_path(&relative_path, is_dir, exclude_items)
            {
                continue;
            }
        }
        let child_path = directory.join(&child_name);
        if is_dir {
            walk_input_dir(context, &child_path, &relative_path, tasks)?;
            continue;
        }
        let stat_failed = |io_err: std::io::Error| {
            EngineError::Message(format!(
                "读取目录失败: {}",
                gopath::go_path_error_os("lstat", child_path.as_os_str(), &io_err)
            ))
        };
        let metadata = std::fs::symlink_metadata(&child_path).map_err(stat_failed)?;
        let mut entry_name = root_name.to_vec();
        if !entry_name.is_empty() {
            entry_name.push(b'/');
        }
        entry_name.extend_from_slice(&relative_path);
        let is_symlink = metadata.file_type().is_symlink();
        tasks.push(CompressTask {
            source_path: child_path.into_os_string(),
            entry_name: GoStr::from_bytes(entry_name),
            size: metadata.len(),
            perm: perm_bits(&metadata),
            modified: modified_time(&metadata),
            is_symlink,
            is_irregular: !is_symlink && !metadata.is_file(),
        });
    }
    Ok(())
}

/// 包内重名拒绝：`compress a/x.txt b/x.txt` 这类输入会解出两条同名条目
fn reject_duplicate_names(tasks: &[CompressTask]) -> Result<(), EngineError> {
    let mut seen_names = std::collections::HashSet::new();
    for task in tasks {
        if !seen_names.insert(task.entry_name.as_bytes()) {
            return Err(EngineError::Message(format!(
                "条目名重复，无法打包: {}",
                task.entry_name.lossy_text()
            )));
        }
    }
    Ok(())
}

/// 输入总字节（进度条用）
pub fn total_input_bytes(tasks: &[CompressTask]) -> i64 {
    tasks
        .iter()
        .filter(|task| !task.is_symlink)
        .map(|task| task.size)
        .sum::<u64>() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(label: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("zpack-collect-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            ScratchDir(dir)
        }

        fn path(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }

        fn put(&self, relative: &str, content: &[u8]) {
            let target = self.0.join(relative);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(target, content).unwrap();
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn entry_names(tasks: &[CompressTask]) -> Vec<String> {
        tasks
            .iter()
            .map(|task| task.entry_name.lossy_text())
            .collect()
    }

    /// 目录递归（字典序）+ 默认垃圾清单 + `--exclude` glob
    #[test]
    fn walk_order_and_excludes() {
        let source = ScratchDir::new("walk");
        source.put("b.txt", b"b");
        source.put("a.txt", b"a");
        source.put("sub/.DS_Store", b"junk");
        source.put("sub/._a", b"fork");
        source.put("sub/node_modules/lib.js", b"lib");
        source.put("sub/keep.txt", b"keep");
        let base_name = source.0.file_name().unwrap().to_string_lossy().into_owned();
        let inputs = vec![source.path()];

        let tasks = collect_compress_tasks(&inputs, &[], &IgnoreSet::default()).unwrap();
        assert_eq!(
            entry_names(&tasks),
            vec![
                format!("{base_name}/a.txt"),
                format!("{base_name}/b.txt"),
                format!("{base_name}/sub/keep.txt"),
                format!("{base_name}/sub/node_modules/lib.js"),
            ]
        );

        // 不带 `/` 的模式匹配任意一层的名字
        let excludes = vec!["node_modules".to_string()];
        let tasks = collect_compress_tasks(&inputs, &excludes, &IgnoreSet::default()).unwrap();
        assert_eq!(entry_names(&tasks).len(), 3);
        assert_eq!(
            total_input_bytes(&tasks),
            (b"a".len() + b"b".len() + b"keep".len()) as i64
        );
    }

    /// `.zpackignore`：目录限定 / 任意层 / 反选 / 自身排除；多文件平铺；重名拒绝
    #[test]
    fn ignore_rules_and_flat_inputs() {
        let source = ScratchDir::new("ignore");
        source.put("main.go", b"code");
        source.put("dist/bundle.js", b"build");
        source.put("keep/data.txt", b"keep");
        source.put("debug.log", b"log");
        source.put("important.log", b"important");
        source.put(".zpackignore", "dist/\n*.log\n!important.log\n".as_bytes());
        let base_name = source.0.file_name().unwrap().to_string_lossy().into_owned();
        let inputs = vec![source.path()];

        let ignores = IgnoreSet::load(&inputs);
        let tasks = collect_compress_tasks(&inputs, &[], &ignores).unwrap();
        assert_eq!(
            entry_names(&tasks),
            vec![
                format!("{base_name}/important.log"),
                format!("{base_name}/keep/data.txt"),
                format!("{base_name}/main.go"),
            ]
        );

        // 显式点名的文件不做排除，平铺进包根（不带目录前缀）
        let files = vec![
            format!("{}/debug.log", source.path()),
            format!("{}/dist/bundle.js", source.path()),
        ];
        let ignores = IgnoreSet::load(&files);
        let tasks = collect_compress_tasks(&files, &[], &ignores).unwrap();
        assert_eq!(entry_names(&tasks), vec!["debug.log", "bundle.js"]);

        // 重名拒绝
        let duplicated = vec![
            format!("{}/keep/data.txt", source.path()),
            format!("{}/keep/data.txt", source.path()),
        ];
        let dup_err = collect_compress_tasks(&duplicated, &[], &IgnoreSet::default()).unwrap_err();
        assert_eq!(
            dup_err,
            EngineError::Message("条目名重复，无法打包: data.txt".to_string())
        );
    }

    /// 不存在的输入点名报出；符号链接与非常规文件的标记
    #[test]
    fn missing_input_and_link_flags() {
        let missing = collect_compress_tasks(
            &["/nonexistent-zpack-probe/dir".to_string()],
            &[],
            &IgnoreSet::default(),
        )
        .unwrap_err();
        assert_eq!(
            missing,
            EngineError::Message("路径不存在：/nonexistent-zpack-probe/dir".to_string())
        );

        #[cfg(unix)]
        {
            let source = ScratchDir::new("links");
            source.put("a.txt", b"hello");
            std::os::unix::fs::symlink("a.txt", source.0.join("a-link.txt")).unwrap();
            std::os::unix::fs::symlink("../outside", source.0.join("dir-link")).unwrap();
            let inputs = vec![source.path()];
            let tasks = collect_compress_tasks(&inputs, &[], &IgnoreSet::default()).unwrap();
            let by_name: std::collections::HashMap<String, &CompressTask> = tasks
                .iter()
                .map(|task| (task.entry_name.lossy_text(), task))
                .collect();
            let link = by_name
                .get(&format!(
                    "{}/a-link.txt",
                    source.0.file_name().unwrap().to_string_lossy()
                ))
                .unwrap();
            assert!(link.is_symlink && !link.is_irregular);
            assert_eq!(link.size, "a.txt".len() as u64);
            let dir_link = by_name
                .get(&format!(
                    "{}/dir-link",
                    source.0.file_name().unwrap().to_string_lossy()
                ))
                .unwrap();
            assert!(dir_link.is_symlink && !dir_link.is_irregular);
            for task in tasks.iter().filter(|task| !task.is_symlink) {
                assert_eq!(task.perm, 0o644, "{}", task.display_path());
            }
        }
    }
}
