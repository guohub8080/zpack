//! 壳的文件小函数：清单行要的体积、保存位置要不要加序号，都从这里问。
//! 只读不写——写文件的活全在引擎。

use std::path::{Path, PathBuf};

/// 同名探测最多试到这个序号；都占了就原样返回，交给引擎按「已存在则覆盖」处理
const MAX_UNIQUE_INDEX: u32 = 9999;

/// 一条路径的档案
#[derive(Debug, Clone, PartialEq)]
pub struct PathInfo {
    /// 原样带回的路径
    pub path: String,
    /// 读不到（不存在 / 没权限）时为 false，原因在 `error`
    pub exists: bool,
    pub is_dir: bool,
    /// 文件的字节数。目录在浅查（`deep` 为假）时为 None——求和要遍历整棵树，另发一次深查
    pub size: Option<u64>,
    pub error: Option<String>,
}

/// 量一批路径。浅查只看文件本身（`stat` 一次）；深查把目录树里的常规文件加起来。
/// 符号链接按它指到的那个算（同 `stat`）；目录树里的符号链接不跟随、不计数
pub fn measure(paths: &[String], deep: bool) -> Vec<PathInfo> {
    paths
        .iter()
        .map(|path| {
            let mut info = PathInfo {
                path: path.clone(),
                exists: false,
                is_dir: false,
                size: None,
                error: None,
            };
            match std::fs::metadata(path) {
                Ok(metadata) => {
                    info.exists = true;
                    if metadata.is_dir() {
                        info.is_dir = true;
                        if deep {
                            info.size = Some(tree_bytes(Path::new(path)));
                        }
                    } else {
                        info.size = Some(metadata.len());
                    }
                }
                Err(error) => info.error = Some(format!("读不到路径：{error}")),
            }
            info
        })
        .collect()
}

/// 目录树里的字节数：只数常规文件；读不了的子树静默跳过。遍历用显式的栈，目录再深也不占调用栈
fn tree_bytes(root: &Path) -> u64 {
    let mut pending = vec![root.to_path_buf()];
    let mut total = 0;
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            // DirEntry::metadata 不跟随符号链接：链接本身不是常规文件
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if metadata.is_file() {
                total += metadata.len();
            }
        }
    }
    total
}

/// 同名不覆盖（纯函数版，怎么判「已占」由调用方给）：`out.zip` 已在 → `out 2.zip` → `out 3.zip`…；都没占就原样。
/// 扩展名只看文件名里最后一个点（点在开头也算）
pub fn numbered_path(path: &Path, is_taken: impl Fn(&Path) -> bool) -> PathBuf {
    if !is_taken(path) {
        return path.to_path_buf();
    }
    let text = path.to_string_lossy();
    let (stem, extension) = split_extension(&text);
    for index in 2..=MAX_UNIQUE_INDEX {
        let candidate = PathBuf::from(format!("{stem} {index}{extension}"));
        if !is_taken(&candidate) {
            return candidate;
        }
    }
    path.to_path_buf()
}

/// 路径拆成「去掉扩展名的部分」与「扩展名」；没有扩展名时后半为空串
fn split_extension(path: &str) -> (&str, &str) {
    let name_start = path
        .rfind(std::path::is_separator)
        .map_or(0, |position| position + 1);
    match path[name_start..].rfind('.') {
        Some(dot) => path.split_at(name_start + dot),
        None => (path, ""),
    }
}

/// 路径的最后一段（文件名）；没有分隔符就是整串
pub fn file_name(path: &str) -> &str {
    path.rsplit(std::path::is_separator).next().unwrap_or(path)
}

/// 路径所在的目录（不带尾斜杠，同 Go 的 filepath.Dir）：文件直接在根下时是 `/`，
/// 没有目录段是当前目录 `.`
pub fn parent_dir(path: &str) -> String {
    match path.rfind(std::path::is_separator) {
        Some(0) => "/".to_owned(),
        Some(position) => path[..position].to_owned(),
        None => ".".to_owned(),
    }
}

/// 相对路径按 `base` 目录算成绝对路径；已经是绝对路径、或 `base` 是当前目录（没有可依托的
/// 目录）就原样带回。从程序坞启动的壳没有工作目录可言——相对路径原样交给引擎会落到根目录
pub fn resolve_beside(path: &str, base: &str) -> String {
    if Path::new(path).is_absolute() || base == "." || base.is_empty() {
        return path.to_owned();
    }
    Path::new(base).join(path).to_string_lossy().into_owned()
}

/// 桌面目录在系统里的名字（三个平台都是它）
const DESKTOP_DIR_NAME: &str = "Desktop";

/// 家目录（找不到是当前目录）
pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 桌面目录：家目录下的 Desktop。没有输入文件的页（新建图片）产物缺省落在这儿
pub fn desktop_dir() -> PathBuf {
    home_dir().join(DESKTOP_DIR_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// 一个用例一个草稿目录；名字带进程号与序号——并行的用例各写各的
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT_ID: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "zpack-files-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("建目录");
            Scratch(dir)
        }

        fn path(&self, relative: &str) -> PathBuf {
            self.0.join(relative)
        }

        fn write(&self, relative: &str, bytes: &[u8]) -> PathBuf {
            let path = self.path(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("建父目录");
            }
            std::fs::write(&path, bytes).expect("写文件");
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn text(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    /// 一条读得到的路径的档案
    fn info(path: &Path, is_dir: bool, size: Option<u64>) -> PathInfo {
        PathInfo {
            path: text(path),
            exists: true,
            is_dir,
            size,
            error: None,
        }
    }

    #[test]
    fn shallow_measure_reports_files_and_leaves_directories_unsized() {
        let scratch = Scratch::new();
        let file = scratch.write("a.bin", b"12345");
        let folder = scratch.path("folder");
        std::fs::create_dir_all(folder.join("inner")).expect("建子目录");
        std::fs::write(folder.join("inner/deep.bin"), b"1234567890").expect("写子目录里的文件");
        let missing = scratch.path("nope.bin");

        let infos = measure(&[text(&file), text(&folder), text(&missing)], false);
        assert_eq!(infos[0], info(&file, false, Some(5)));
        assert_eq!(infos[1], info(&folder, true, None), "浅查不遍历目录");
        assert!(!infos[2].exists);
        assert!(
            infos[2]
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with("读不到路径：")),
            "读不到要说原因：{:?}",
            infos[2].error
        );
    }

    #[test]
    fn deep_measure_sums_the_whole_tree() {
        let scratch = Scratch::new();
        scratch.write("tree/a.bin", b"1234567890");
        scratch.write("tree/deep/b.bin", b"12345");
        let folder = scratch.path("tree");

        let infos = measure(&[text(&folder)], true);
        assert_eq!(infos[0], info(&folder, true, Some(15)));
    }

    #[cfg(unix)]
    #[test]
    fn deep_measure_does_not_follow_symlinks() {
        let scratch = Scratch::new();
        scratch.write("tree/a.bin", b"12345");
        let outside = scratch.write("outside.bin", b"12345678901234567890");
        std::os::unix::fs::symlink(&outside, scratch.path("tree/link.bin")).expect("建符号链接");
        let folder = scratch.path("tree");

        let infos = measure(&[text(&folder)], true);
        assert_eq!(
            infos[0],
            info(&folder, true, Some(5)),
            "链接指到的文件不算进这棵树"
        );
    }

    #[test]
    fn numbered_path_appends_a_number_before_the_extension() {
        let taken: std::collections::HashSet<PathBuf> = ["out.zip", "out 2.zip", "out 3.zip"]
            .iter()
            .map(PathBuf::from)
            .collect();
        let is_taken = |path: &Path| taken.contains(path);
        assert_eq!(
            numbered_path(Path::new("free.zip"), is_taken),
            PathBuf::from("free.zip")
        );
        assert_eq!(
            numbered_path(Path::new("out.zip"), is_taken),
            PathBuf::from("out 4.zip")
        );
        assert_eq!(
            numbered_path(Path::new("out.tar.gz"), |path| path
                == Path::new("out.tar.gz")),
            PathBuf::from("out.tar 2.gz")
        );
        assert_eq!(
            numbered_path(Path::new("noext"), |path| path == Path::new("noext")),
            PathBuf::from("noext 2")
        );
    }

    #[test]
    fn numbered_path_gives_up_after_the_last_index() {
        assert_eq!(
            numbered_path(Path::new("out.zip"), |_| true),
            PathBuf::from("out.zip")
        );
    }

    #[test]
    fn extension_starts_at_the_last_dot_of_the_file_name() {
        assert_eq!(split_extension("/a/b/out.tar.gz"), ("/a/b/out.tar", ".gz"));
        assert_eq!(split_extension("/a.b/out"), ("/a.b/out", ""));
        assert_eq!(split_extension("/a/.bashrc"), ("/a/", ".bashrc"));
    }

    /// 文件名与所在目录的拆法：不带尾斜杠、根下是 `/`、没有目录段是 `.`
    #[test]
    fn names_and_parents_split_like_filepath() {
        assert_eq!(file_name("/tmp/work/a.zip"), "a.zip");
        assert_eq!(file_name("a.zip"), "a.zip");
        assert_eq!(file_name("/"), "");
        assert_eq!(parent_dir("/tmp/work/a.zip"), "/tmp/work");
        assert_eq!(parent_dir("/a.zip"), "/");
        assert_eq!(parent_dir("a.zip"), ".");
    }

    /// 相对路径按给的目录算；绝对路径原样；没有可依托的目录（当前目录）也原样
    #[test]
    fn relative_paths_resolve_against_a_base_directory() {
        assert_eq!(resolve_beside("out.enc", "/tmp/work"), "/tmp/work/out.enc");
        assert_eq!(
            resolve_beside("sub/out.enc", "/tmp/work"),
            "/tmp/work/sub/out.enc"
        );
        assert_eq!(resolve_beside("/abs/out.enc", "/tmp/work"), "/abs/out.enc");
        assert_eq!(resolve_beside("out.enc", "."), "out.enc");
        assert_eq!(resolve_beside("out.enc", ""), "out.enc");
    }
}
