//! 「输入一个文件、产出一个文件」这类命令共用的小件：旗标扫描、路径的绝对化与存在性、
//! 输出文件的快照与失败时的清理。image 与 pdf 两个命令面都用它。

use crate::archive::EngineError;
use crate::contract::Outcome;
use crate::contract::gopath;

/// 逐个扫参数：`value_flags` 里的带值旗标把「旗标名 + 下一个参数」交给 `take`（旗标缺值交给 `missing`）；
/// 其余以 `-` 开头的静默忽略；不以 `-` 开头的是位置参数
pub(super) fn scan_positional(
    command_args: &[String],
    value_flags: &[&str],
    take: impl FnMut(&str, &str) -> Result<(), Outcome>,
    missing: impl FnMut(&str) -> Outcome,
) -> Result<Vec<String>, Outcome> {
    scan_positional_with_flags(command_args, value_flags, &[], take, missing)
        .map(|(positional, _)| positional)
}

/// [`scan_positional`] 的带布尔旗标版：`boolean_flags` 里出现过的旗标（`--quiet` 这种不带值的）
/// 按出现顺序随位置参数一并返回
pub(super) fn scan_positional_with_flags<'a>(
    command_args: &'a [String],
    value_flags: &[&str],
    boolean_flags: &[&str],
    mut take: impl FnMut(&str, &str) -> Result<(), Outcome>,
    mut missing: impl FnMut(&str) -> Outcome,
) -> Result<(Vec<String>, Vec<&'a str>), Outcome> {
    let mut positional = Vec::new();
    let mut boolean_flags_seen = Vec::new();
    let mut arg_idx = 0;
    while arg_idx < command_args.len() {
        let token = command_args[arg_idx].as_str();
        if value_flags.contains(&token) {
            match command_args.get(arg_idx + 1) {
                Some(value) => take(token, value)?,
                None => return Err(missing(token)),
            }
            arg_idx += 1;
        } else if boolean_flags.contains(&token) {
            boolean_flags_seen.push(token);
        } else if !token.starts_with('-') {
            positional.push(token.to_string());
        }
        arg_idx += 1;
    }
    Ok((positional, boolean_flags_seen))
}

/// 相对路径按当前目录补全（取不到当前目录时原样返回）
pub(super) fn absolute(path: &str) -> String {
    gopath::abs(path).unwrap_or_else(|_| path.to_string())
}

/// 路径存在吗（文件、目录都算——同 `os.Stat`）
pub(super) fn path_exists(absolute_path: &str) -> bool {
    std::fs::metadata(absolute_path).is_ok()
}

/// `os.Stat` 失败时的报错
pub(super) fn missing_path(absolute_path: &str) -> Outcome {
    Outcome::error(format!("路径不存在：{absolute_path}"))
}

/// 输出文件在调用之前的样子：`None` = 不存在，有 = 当时的长度
pub(super) type OutputSnapshot = Option<u64>;

pub(super) fn snapshot(output_path: &str) -> OutputSnapshot {
    std::fs::metadata(output_path)
        .ok()
        .map(|metadata| metadata.len())
}

/// 引擎报错：只清这次调用自己造出来的半成品（新出现的文件，或被写了半截、长度变了的旧文件），
/// 用户原有的文件原样留着，再输出原因。Go 这里无条件删——就地压缩一失败就把源文件删了
/// （`image compress x.png --target-size 100KB` 报「png 无质量维度」的同时 x.png 没了）
pub(super) fn engine_failure(
    output_path: &str,
    before: OutputSnapshot,
    engine_err: EngineError,
) -> Outcome {
    let untouched = before.is_some() && snapshot(output_path) == before;
    if !untouched {
        let _ = std::fs::remove_file(output_path);
    }
    Outcome::error(engine_err.to_string())
}
