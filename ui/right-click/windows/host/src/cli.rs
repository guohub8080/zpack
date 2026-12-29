//! 命令行。两条通道：
//! - 外壳扩展调用：`--zpack-job-file <路径>`（没有别的参数）
//! - 人用：`--register` / `--unregister` / `--status` / `--help`，外加几个选项
//!
//! 退出码：0 成功；1 用法错误；2 任务执行失败；3 注册/注销失败；4 `--status` 发现未注册。

use std::path::PathBuf;

use zpack_explorer_core::job::JOB_FILE_FLAG;
use zpack_explorer_core::registration::RegistrationScope;

/// 注册
pub const FLAG_REGISTER: &str = "--register";

/// 注销
pub const FLAG_UNREGISTER: &str = "--unregister";

/// 查看登记状态
pub const FLAG_STATUS: &str = "--status";

/// 帮助
pub const FLAG_HELP: &str = "--help";

/// 帮助（短旗标）
const FLAG_HELP_SHORT: &str = "-h";

/// 指定桌面版安装目录
pub const FLAG_INSTALL_DIR: &str = "--install-dir";

/// 注册范围：`user`（默认）/ `machine`
pub const FLAG_SCOPE: &str = "--scope";

/// 只打印将要做的事，不动文件不动注册表
pub const FLAG_DRY_RUN: &str = "--dry-run";

/// 注册/注销后顺手重启资源管理器（任务栏会闪一下）
pub const FLAG_RESTART_EXPLORER: &str = "--restart-explorer";

/// 选项值也可以写成 `--scope=machine`
const FLAG_VALUE_SEPARATOR: char = '=';

/// 一切顺利
pub const EXIT_OK: i32 = 0;

/// 用法错误
pub const EXIT_USAGE: i32 = 1;

/// 任务执行失败（含任务文件读不出）
pub const EXIT_JOB_FAILED: i32 = 2;

/// 注册 / 注销失败
pub const EXIT_SETUP_FAILED: i32 = 3;

/// `--status`：未注册
pub const EXIT_NOT_REGISTERED: i32 = 4;

/// 帮助正文
pub const HELP_TEXT: &str = "\
zpack 资源管理器右键菜单 · 任务宿主

用法:
  zpack-explorer-host --register [--install-dir <目录>] [--scope user|machine] [--dry-run] [--restart-explorer]
      登记「zpack ▸」右键菜单。默认只对当前用户生效（不需要管理员）；
      --scope machine 对所有用户生效（需要管理员）；--install-dir 指定桌面版安装目录
      （默认从卸载登记项自动发现）。
  zpack-explorer-host --unregister [--scope user|machine] [--dry-run] [--restart-explorer]
      去掉右键菜单。未注册时也返回 0。
  zpack-explorer-host --status
      打印登记状态；已注册返回 0，未注册返回 4。
  zpack-explorer-host --zpack-job-file <json>
      由外壳扩展调用：读任务文件并执行（gui 类移交桌面版；direct 类输入不超过 100 MB 的在后台
      静默直跑、不弹窗，超过的与失败的一样转交桌面版对应页面）。

退出码: 0 成功 · 1 用法错误 · 2 任务失败 · 3 注册/注销失败 · 4 未注册
";

/// 解析出来的命令
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// 外壳扩展交来的任务
    RunJob { job_file: PathBuf },
    Register {
        install_dir: Option<PathBuf>,
        scope: RegistrationScope,
        dry_run: bool,
        restart_explorer: bool,
    },
    Unregister {
        scope: RegistrationScope,
        dry_run: bool,
        restart_explorer: bool,
    },
    Status,
    Help,
}

/// 注册 / 注销共用的选项
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct SetupOptions {
    scope: Option<RegistrationScope>,
    dry_run: bool,
    restart_explorer: bool,
}

/// 解析命令行；出错时返回一句话的用法说明
pub fn parse<I, S>(arguments: I) -> Result<Command, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut words = arguments.into_iter().map(|word| word.as_ref().to_owned()).collect::<Vec<String>>();
    if words.is_empty() {
        return Ok(Command::Help);
    }
    let head = words.remove(0);
    match head.as_str() {
        FLAG_HELP | FLAG_HELP_SHORT => Ok(Command::Help),
        FLAG_STATUS => match words.first() {
            None => Ok(Command::Status),
            Some(extra) => Err(format!("--status 不接受参数：{extra}")),
        },
        JOB_FILE_FLAG => {
            let [job_file] = words.as_slice() else {
                return Err(format!("{JOB_FILE_FLAG} 后面要跟任务文件路径"));
            };
            if job_file.starts_with("--") {
                return Err(format!("{JOB_FILE_FLAG} 后面要跟任务文件路径，而不是 {job_file}"));
            }
            Ok(Command::RunJob { job_file: PathBuf::from(job_file) })
        }
        FLAG_REGISTER => {
            let (install_dir, options) = parse_setup_options(words, true)?;
            Ok(Command::Register {
                install_dir,
                scope: options.scope.unwrap_or(RegistrationScope::CurrentUser),
                dry_run: options.dry_run,
                restart_explorer: options.restart_explorer,
            })
        }
        FLAG_UNREGISTER => {
            let (_, options) = parse_setup_options(words, false)?;
            Ok(Command::Unregister {
                scope: options.scope.unwrap_or(RegistrationScope::CurrentUser),
                dry_run: options.dry_run,
                restart_explorer: options.restart_explorer,
            })
        }
        other => Err(format!("不认识的参数：{other}")),
    }
}

/// 解析 `--register` / `--unregister` 后面的选项；返回（安装目录, 其余选项）
fn parse_setup_options(words: Vec<String>, allow_install_dir: bool) -> Result<(Option<PathBuf>, SetupOptions), String> {
    let mut install_dir = None;
    let mut options = SetupOptions::default();
    let mut cursor = words.into_iter();
    while let Some(word) = cursor.next() {
        let (flag, inline_value) = match word.split_once(FLAG_VALUE_SEPARATOR) {
            Some((flag, value)) if flag.starts_with("--") => (flag.to_owned(), Some(value.to_owned())),
            _ => (word, None),
        };
        let take_value = |flag: &str| -> Result<String, String> {
            inline_value
                .map(Ok)
                .unwrap_or_else(|| cursor.next().ok_or_else(|| format!("{flag} 后面要跟一个值")))
        };
        match flag.as_str() {
            FLAG_SCOPE => options.scope = Some(RegistrationScope::parse(&take_value(FLAG_SCOPE)?)?),
            FLAG_DRY_RUN => options.dry_run = true,
            FLAG_RESTART_EXPLORER => options.restart_explorer = true,
            FLAG_INSTALL_DIR if allow_install_dir => install_dir = Some(PathBuf::from(take_value(FLAG_INSTALL_DIR)?)),
            FLAG_INSTALL_DIR => return Err(format!("--unregister 不接受 {FLAG_INSTALL_DIR}")),
            other => return Err(format!("不认识的选项：{other}")),
        }
    }
    Ok((install_dir, options))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_arguments_or_help_yield_help() {
        assert_eq!(parse(Vec::<String>::new()), Ok(Command::Help));
        assert_eq!(parse(["--help"]), Ok(Command::Help));
        assert_eq!(parse(["-h"]), Ok(Command::Help));
        assert_eq!(parse(["--status"]), Ok(Command::Status));
        assert!(parse(["--status", "x"]).is_err());
    }

    #[test]
    fn job_file_flag_takes_exactly_one_path() {
        assert_eq!(
            parse(["--zpack-job-file", r"C:\tmp\job-1.json"]),
            Ok(Command::RunJob { job_file: PathBuf::from(r"C:\tmp\job-1.json") })
        );
        assert!(parse(["--zpack-job-file"]).is_err());
        assert!(parse(["--zpack-job-file", "--dry-run"]).is_err());
        assert!(parse(["--zpack-job-file", "a.json", "b.json"]).is_err());
    }

    #[test]
    fn register_options_in_both_spellings() {
        assert_eq!(
            parse(["--register"]),
            Ok(Command::Register {
                install_dir: None,
                scope: RegistrationScope::CurrentUser,
                dry_run: false,
                restart_explorer: false,
            })
        );
        assert_eq!(
            parse(["--register", "--install-dir", r"C:\Apps\zpack", "--scope=machine", "--dry-run", "--restart-explorer"]),
            Ok(Command::Register {
                install_dir: Some(PathBuf::from(r"C:\Apps\zpack")),
                scope: RegistrationScope::Machine,
                dry_run: true,
                restart_explorer: true,
            })
        );
        assert!(parse(["--register", "--scope"]).is_err());
        assert!(parse(["--register", "--scope", "everyone"]).is_err());
        assert!(parse(["--register", "--install-dir"]).is_err());
    }

    #[test]
    fn unregister_rejects_install_dir() {
        assert_eq!(
            parse(["--unregister", "--scope", "machine"]),
            Ok(Command::Unregister {
                scope: RegistrationScope::Machine,
                dry_run: false,
                restart_explorer: false,
            })
        );
        assert!(parse(["--unregister", "--install-dir", r"C:\x"]).is_err());
        assert!(parse(["--wat"]).is_err());
    }
}
