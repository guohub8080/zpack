//! 直接执行任务的输出路径防覆盖与工作目录，对应 macOS `MyApp.swift` 的 `prepareCliArguments` / `uniquePath`。
//!
//! 资源管理器的安全保护：
//! - `compress` 已带的 `--output` 若目标已存在则自动编号（`照片.zip` → `照片 2.zip`），`.tar.gz` 一类双扩展名整体保留
//! - `compress` 没带 `--output` 时补上「首个输入的同级 `<去扩展名>.zip`」，同样防覆盖
//! - `office ofd/to-pdf/convert/clean`、`pdf merge` 的尾部输出路径同样防覆盖
//! - 工作目录一律钉住首个输入的父目录（引擎写相对路径的产物时不会跑到别处）

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 自动编号从 2 起（`照片.zip` 已存在则取 `照片 2.zip`）
pub const FIRST_DEDUPE_INDEX: u32 = 2;

/// 自动编号的上限，超过就改用时间戳后缀
pub const MAX_DEDUPE_INDEX: u32 = 9999;

/// `--output` 旗标名
pub const FLAG_OUTPUT: &str = "--output";

/// 压缩命令名
const COMMAND_COMPRESS: &str = "compress";

/// office 命令名
const COMMAND_OFFICE: &str = "office";

/// pdf 命令名
const COMMAND_PDF: &str = "pdf";

/// `pdf` 子命令里尾部参数是输出路径的那个
const PDF_OUTPUT_SUBCOMMAND: &str = "merge";

/// `office` 子命令里尾部参数是输出路径的那些
const OFFICE_OUTPUT_SUBCOMMANDS: [&str; 4] = ["ofd", "to-pdf", "convert", "clean"];

/// 尾部输出路径至少要有的参数个数（命令 + 子命令 + 至少一个输入 + 输出）
const MIN_POSITIONAL_OUTPUT_ARGS: usize = 4;

/// 补默认输出时用的扩展名
const ZIP_EXTENSION: &str = "zip";

/// 整体保留的双扩展名（小写比对）
const COMPOUND_SUFFIXES: [&str; 4] = [".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst"];

/// 一次直接执行的完整调用参数
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedInvocation {
    /// 交给 `zpack` 的参数表（已补 `--output`、已防覆盖）
    pub arguments: Vec<String>,
    /// 引擎的工作目录：首个输入的父目录
    pub working_directory: Option<PathBuf>,
    /// 本次会产生的输出文件（取消时要删的半成品）
    pub partial_output: Option<String>,
}

/// 同名输出自动编号；文件系统探测走 `exists`（测试里可换成假的）
pub fn unique_path_with(path: &str, exists: &dyn Fn(&Path) -> bool) -> String {
    let original = Path::new(path);
    if !exists(original) {
        return path.to_owned();
    }
    let parent = original.parent().unwrap_or_else(|| Path::new(""));
    let file_name = original
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (stem, suffix) = split_stem_and_suffix(&file_name);
    for index in FIRST_DEDUPE_INDEX..=MAX_DEDUPE_INDEX {
        let candidate = parent.join(format!("{stem} {index}{suffix}"));
        if !exists(&candidate) {
            return candidate.to_string_lossy().into_owned();
        }
    }
    // 编号用尽（同一目录里上万个同名文件）才退到时间戳
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    parent
        .join(format!("{stem}-{stamp}{suffix}"))
        .to_string_lossy()
        .into_owned()
}

/// 同名输出自动编号（真实文件系统）
pub fn unique_path(path: &str) -> String {
    unique_path_with(path, &|candidate: &Path| candidate.exists())
}

/// 拆成「主干 + 带点的后缀」：`.tar.gz` 一类双扩展名整体算后缀（与 macOS 一致，后缀按小写常量回写）
fn split_stem_and_suffix(file_name: &str) -> (String, String) {
    let lowered = file_name.to_lowercase();
    if let Some(compound) = COMPOUND_SUFFIXES
        .iter()
        .find(|suffix| lowered.ends_with(*suffix))
    {
        return (
            file_name[..file_name.len() - compound.len()].to_owned(),
            (*compound).to_owned(),
        );
    }
    match Path::new(file_name).extension() {
        Some(extension) => {
            let stem = Path::new(file_name)
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            (stem, format!(".{}", extension.to_string_lossy()))
        }
        None => (file_name.to_owned(), String::new()),
    }
}

/// 补 `--output` 并防覆盖；文件系统探测走 `exists`
pub fn prepare_arguments_with(
    cli_args: &[String],
    paths: &[String],
    exists: &dyn Fn(&Path) -> bool,
) -> PreparedInvocation {
    let mut arguments = cli_args.to_vec();
    let first_cmd = arguments.first().map(String::as_str).unwrap_or("");
    let second_cmd = arguments.get(1).map(String::as_str).unwrap_or("");
    let working_directory = paths
        .first()
        .and_then(|first| Path::new(first).parent())
        .map(Path::to_path_buf);
    let mut partial_output: Option<String> = None;

    if let Some(output_flag_idx) = arguments.iter().position(|arg| arg == FLAG_OUTPUT) {
        if let Some(candidate) = arguments.get(output_flag_idx + 1) {
            let safe_output = unique_path_with(candidate, exists);
            arguments[output_flag_idx + 1] = safe_output.clone();
            partial_output = Some(safe_output);
        }
    } else if first_cmd == COMMAND_COMPRESS {
        if let Some(first_path) = paths.first() {
            let first = Path::new(first_path);
            // 这里拼的是文件名不是路径：主干可能自带点（`a.b.jpg` → `a.b`），不能用 `with_extension`
            let candidate = first
                .parent()
                .unwrap_or_else(|| Path::new(""))
                .join(format!("{}.{ZIP_EXTENSION}", archive_stem(first)));
            let safe_output = unique_path_with(&candidate.to_string_lossy(), exists);
            arguments.push(FLAG_OUTPUT.to_owned());
            arguments.push(safe_output.clone());
            partial_output = Some(safe_output);
        }
    } else if ((first_cmd == COMMAND_OFFICE && OFFICE_OUTPUT_SUBCOMMANDS.contains(&second_cmd))
        || (first_cmd == COMMAND_PDF && second_cmd == PDF_OUTPUT_SUBCOMMAND))
        && arguments.len() >= MIN_POSITIONAL_OUTPUT_ARGS
    {
        let last_idx = arguments.len() - 1;
        let safe_output = unique_path_with(&arguments[last_idx], exists);
        arguments[last_idx] = safe_output.clone();
        partial_output = Some(safe_output);
    }

    PreparedInvocation {
        arguments,
        working_directory,
        partial_output,
    }
}

/// 补 `--output` 并防覆盖（真实文件系统）
pub fn prepare_arguments(cli_args: &[String], paths: &[String]) -> PreparedInvocation {
    prepare_arguments_with(cli_args, paths, &|candidate: &Path| candidate.exists())
}

/// 归档输出名的主干：文件去掉最后一个扩展名（`a.b.jpg` → `a.b`）；目录用整个目录名
/// （`my.project` → `my.project`，目录名里的点不是扩展名，吃掉就变成了 `my.zip`）
pub fn archive_stem(path: &Path) -> String {
    let name = if path.is_dir() { path.file_name() } else { path.file_stem() };
    name.map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 假文件系统：只认这几个路径存在
    fn existing(list: &[&str]) -> impl Fn(&Path) -> bool {
        let set: Vec<PathBuf> = list.iter().map(PathBuf::from).collect();
        move |candidate: &Path| set.iter().any(|known| known == candidate)
    }

    #[test]
    fn unique_path_numbers_plain_and_compound_suffixes() {
        let exists = existing(&[r"C:\out\照片.zip", r"C:\out\照片 2.zip", r"C:\out\release.tar.gz"]);
        assert_eq!(unique_path_with(r"C:\out\新.zip", &exists), r"C:\out\新.zip");
        assert_eq!(unique_path_with(r"C:\out\照片.zip", &exists), r"C:\out\照片 3.zip");
        assert_eq!(unique_path_with(r"C:\out\release.tar.gz", &exists), r"C:\out\release 2.tar.gz");
        assert_eq!(unique_path_with(r"C:\out\照片.jpg", &exists), r"C:\out\照片.jpg");
    }

    #[test]
    fn unique_path_falls_back_to_timestamp_when_numbers_run_out() {
        let result = unique_path_with(r"C:\out\a.zip", &|_: &Path| true);
        assert!(result.starts_with(r"C:\out\a-"), "{result}");
        assert!(result.ends_with(".zip"), "{result}");
    }

    #[test]
    fn existing_output_flag_value_is_renumbered_and_remembered_as_partial() {
        let exists = existing(&[r"C:\out\demo.zip"]);
        let prepared = prepare_arguments_with(
            &["compress".to_owned(), "a".to_owned(), "--output".to_owned(), r"C:\out\demo.zip".to_owned()],
            &[r"C:\out\a".to_owned()],
            &exists,
        );
        assert_eq!(prepared.arguments, vec!["compress", "a", "--output", r"C:\out\demo 2.zip"]);
        assert_eq!(prepared.partial_output.as_deref(), Some(r"C:\out\demo 2.zip"));
        assert_eq!(prepared.working_directory, Some(PathBuf::from(r"C:\out")));
    }

    #[test]
    fn compress_without_output_gets_sibling_zip_of_first_input() {
        let exists = existing(&[r"C:\photos\photo.jpg", r"C:\photos\photo.zip"]);
        let prepared = prepare_arguments_with(
            &["compress".to_owned(), r"C:\photos\photo.jpg".to_owned(), r"C:\photos\b.png".to_owned()],
            &[r"C:\photos\photo.jpg".to_owned(), r"C:\photos\b.png".to_owned()],
            &exists,
        );
        assert_eq!(
            prepared.arguments,
            vec!["compress", r"C:\photos\photo.jpg", r"C:\photos\b.png", "--output", r"C:\photos\photo 2.zip"]
        );

        // 主干自带点不能被当成扩展名吃掉
        let dotted = prepare_arguments_with(
            &["compress".to_owned(), r"C:\photos\a.b.jpg".to_owned()],
            &[r"C:\photos\a.b.jpg".to_owned()],
            &|_: &Path| false,
        );
        assert_eq!(dotted.arguments.last().unwrap(), r"C:\photos\a.b.zip");
    }

    #[test]
    fn a_dotted_directory_keeps_its_whole_name_as_the_archive_stem() {
        let scratch = tempfile::tempdir().expect("临时目录");
        let folder = scratch.path().join("my.project");
        std::fs::create_dir(&folder).expect("建带点的目录");
        let folder = folder.to_string_lossy().into_owned();
        let arguments = vec![COMMAND_COMPRESS.to_owned(), folder.clone()];
        let prepared = prepare_arguments_with(&arguments, std::slice::from_ref(&folder), &|_: &Path| false);
        let output = Path::new(prepared.partial_output.as_deref().expect("应有输出"));
        assert_eq!(output.file_name().unwrap().to_string_lossy(), "my.project.zip");
        assert_eq!(archive_stem(Path::new(&folder)), "my.project");
        assert_eq!(archive_stem(Path::new(r"C:\photos\a.b.jpg")), "a.b");
    }

    #[test]
    fn office_and_pdf_merge_tail_outputs_are_protected_but_extract_is_untouched() {
        let exists = existing(&[r"C:\doc\out.pdf", r"C:\doc\merged.pdf"]);
        let office = prepare_arguments_with(
            &["office".to_owned(), "to-pdf".to_owned(), "in.docx".to_owned(), r"C:\doc\out.pdf".to_owned()],
            &[r"C:\doc\in.docx".to_owned()],
            &exists,
        );
        assert_eq!(office.arguments[3], r"C:\doc\out 2.pdf");
        let merge = prepare_arguments_with(
            &["pdf".to_owned(), "merge".to_owned(), "a.pdf".to_owned(), r"C:\doc\merged.pdf".to_owned()],
            &[r"C:\doc\a.pdf".to_owned()],
            &exists,
        );
        assert_eq!(merge.arguments[3], r"C:\doc\merged 2.pdf");

        let extract = prepare_arguments_with(
            &["extract".to_owned(), r"C:\doc\demo.zip".to_owned()],
            &[r"C:\doc\demo.zip".to_owned()],
            &|_: &Path| true,
        );
        assert_eq!(extract.arguments, vec!["extract", r"C:\doc\demo.zip"]);
        assert_eq!(extract.partial_output, None);
    }

    #[test]
    fn split_keeps_single_extension_in_suffix() {
        assert_eq!(split_stem_and_suffix("report.v2.pdf"), ("report.v2".to_owned(), ".pdf".to_owned()));
        assert_eq!(split_stem_and_suffix("README"), ("README".to_owned(), String::new()));
    }
}
