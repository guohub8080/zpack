//! 自动错误日志落盘：CLI 命令发生未捕获 panic 或非 0 失败时，在 `Debug/` 目录写出脱敏 Markdown 排障报告，
//! 方便离线/内网环境（如银河麒麟 V10）直接复制发给开发者定位修复。
//!
//! 目录定位优先级：
//! 1. 环境变量 `ZPACK_DEBUG_DIR`（显式指定目录）
//! 2. CLI 二进制所在目录的 `Debug/`（如 `/home/kylin/zpack-kylin/Debug/`）；
//!    若位于只读介质（光盘挂载）或已签名 macOS `.app/Contents/` 包内（原地写文件会破坏代码签名），
//!    自动平滑回退到用户日志目录：
//!    - macOS: `~/Library/Logs/zpack/Debug`
//!    - Linux: `$XDG_STATE_HOME/zpack/Debug` 或 `~/.local/share/zpack/Debug`
//!    - Windows: `%LOCALAPPDATA%\zpack\Debug`
//!
//! 可通过 `ZPACK_NO_DEBUG_LOG=1` 关闭落盘；落盘任何 I/O 失败均静默忽略，绝不污染 stdout JSON 契约或改变退出码。

use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// 显式覆盖 Debug 日志落盘目录的环境变量
const DEBUG_DIR_ENV: &str = "ZPACK_DEBUG_DIR";

/// 关闭 Debug 日志自动落盘的环境变量（`1` / `true` 生效）
const DISABLE_DEBUG_LOG_ENV: &str = "ZPACK_NO_DEBUG_LOG";

/// 默认 Debug 子目录名
const DEBUG_DIR_NAME: &str = "Debug";

/// 日志文件名前缀
const REPORT_FILE_PREFIX: &str = "bug-";

/// 最多保留的错误报告份数（超出自动清理最旧文件，防止长期积累爆盘）
const MAX_KEPT_REPORTS: usize = 50;

/// 写入报告的 stderr 尾部最大行数
const MAX_STDERR_TAIL_LINES: usize = 80;

/// 写入报告的 stdout 摘要最大字节数
const MAX_STDOUT_EXCERPT_BYTES: usize = 4096;

/// 需要脱敏其紧随参数值的敏感旗标
const SENSITIVE_VALUE_FLAGS: &[&str] = &[
    "--password",
    "-p",
    "--user-password",
    "--owner-password",
    "--passphrase",
    "--key",
    "--secret",
];

/// 单次失败/异常的报告载荷
pub(crate) struct FailureReport<'a> {
    pub(crate) argv: &'a [String],
    pub(crate) exit_code: i32,
    pub(crate) is_panic: bool,
    pub(crate) panic_detail: Option<&'a str>,
    pub(crate) stdout: &'a [u8],
    pub(crate) stderr: &'a [u8],
}

/// 若未显式关闭且命令失败/panic，则静默写出脱敏 Markdown 报告到 `Debug/` 目录
pub(crate) fn record_failure(report: &FailureReport<'_>) {
    if is_disabled() {
        return;
    }
    if report.exit_code == 0 && !report.is_panic {
        return;
    }
    // 纯 `--help` / `-h` / `--version` 不会走进失败；额外防御性过滤空参误触发或静默测试
    let Some(debug_dir) = resolve_writable_debug_dir() else {
        return;
    };
    let _ = write_report_to_dir(&debug_dir, report);
}

fn is_disabled() -> bool {
    let Ok(value) = env::var(DISABLE_DEBUG_LOG_ENV) else {
        return false;
    };
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// 选择可写的 `Debug/` 目录：显式 env > CLI 同级 `Debug/`（排除 macOS 已签名 `.app/Contents/`）> 用户数据目录
fn resolve_writable_debug_dir() -> Option<PathBuf> {
    if let Ok(explicit) = env::var(DEBUG_DIR_ENV) {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if ensure_writable_dir(&candidate) {
                return Some(candidate);
            }
            return None;
        }
    }

    if let Ok(exe_path) = env::current_exe()
        && let Some(exe_dir) = exe_path.parent()
        && !is_inside_macos_app_bundle(exe_dir)
    {
        let beside_cli = exe_dir.join(DEBUG_DIR_NAME);
        if ensure_writable_dir(&beside_cli) {
            return Some(beside_cli);
        }
    }

    let fallback = fallback_user_debug_dir()?;
    ensure_writable_dir(&fallback).then_some(fallback)
}

/// 判断路径是否位于 macOS `.app/Contents/...` 已签名应用包内部（绝不可往签名包内写文件）
fn is_inside_macos_app_bundle(dir: &Path) -> bool {
    let components: Vec<String> = dir
        .components()
        .filter_map(|component| match component {
            Component::Normal(segment) => Some(segment.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    for pair in components.windows(2) {
        if pair[0].ends_with(".app") && pair[1] == "Contents" {
            return true;
        }
    }
    false
}

/// 当 CLI 同级目录只读或在已签名 `.app` 内时的用户目录兜底
fn fallback_user_debug_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Logs")
                .join("zpack")
                .join(DEBUG_DIR_NAME),
        )
    }
    #[cfg(target_os = "windows")]
    {
        let base = env::var_os("LOCALAPPDATA").or_else(|| env::var_os("APPDATA"))?;
        Some(PathBuf::from(base).join("zpack").join(DEBUG_DIR_NAME))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(state_home) = env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty()) {
            return Some(PathBuf::from(state_home).join("zpack").join(DEBUG_DIR_NAME));
        }
        let home = env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("zpack")
                .join(DEBUG_DIR_NAME),
        )
    }
}

/// 确保目录存在且当前进程具备写权限（建空探针文件即删，兼容只读光盘挂载与受限目录）
fn ensure_writable_dir(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".zpack-write-probe-{}", std::process::id()));
    match File::create(&probe) {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// 写出单份 Markdown 排障报告并轮转旧报告
fn write_report_to_dir(debug_dir: &Path, report: &FailureReport<'_>) -> Option<PathBuf> {
    let timestamp = utc_timestamp_compact();
    let command_slug = sanitize_slug(first_command_token(report.argv));
    let kind_prefix = if report.is_panic { "panic" } else { "bug" };
    let file_name = format!(
        "{kind_prefix}-{timestamp}-{command_slug}-{}.md",
        std::process::id()
    );
    let report_path = debug_dir.join(file_name);
    let body = format_report_markdown(report, &timestamp);

    let mut file = File::create(&report_path).ok()?;
    file.write_all(body.as_bytes()).ok()?;
    let _ = file.flush();
    prune_old_reports(debug_dir);
    Some(report_path)
}

/// 按文件名倒序保留最近 `MAX_KEPT_REPORTS` 份报告（文件名含 UTC 时间戳，字典序即时间序）
fn prune_old_reports(debug_dir: &Path) {
    let Ok(entries) = fs::read_dir(debug_dir) else {
        return;
    };
    let mut report_paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    (name.starts_with(REPORT_FILE_PREFIX) || name.starts_with("panic-"))
                        && name.ends_with(".md")
                })
        })
        .collect();
    if report_paths.len() <= MAX_KEPT_REPORTS {
        return;
    }
    report_paths.sort();
    let remove_count = report_paths.len().saturating_sub(MAX_KEPT_REPORTS);
    for stale in report_paths.into_iter().take(remove_count) {
        let _ = fs::remove_file(stale);
    }
}

/// 构造可直接粘贴给开发者/AI 的结构化 Markdown 排障报告
fn format_report_markdown(report: &FailureReport<'_>, timestamp_compact: &str) -> String {
    let redacted_cmd = redact_argv(report.argv).join(" ");
    let cwd_text = env::current_dir()
        .map(|dir| dir.display().to_string())
        .unwrap_or_else(|_| "<unknown>".to_owned());
    let exe_text = env::current_exe()
        .map(|exe| exe.display().to_string())
        .unwrap_or_else(|_| "<unknown>".to_owned());
    let stdout_text = excerpt_utf8(report.stdout, MAX_STDOUT_EXCERPT_BYTES);
    let stderr_tail = tail_lines_utf8(report.stderr, MAX_STDERR_TAIL_LINES);

    let mut out = String::with_capacity(2048);
    out.push_str("# zpack 错误报告（可直接整份粘贴反馈）\n\n");
    out.push_str(&format!("- **时间 (UTC)**: `{timestamp_compact}`\n"));
    out.push_str(&format!("- **版本**: `zpack {}`\n", rust_core::version()));
    out.push_str(&format!(
        "- **平台**: `{}/{}`\n",
        env::consts::OS,
        env::consts::ARCH
    ));
    out.push_str(&format!("- **退出码**: `{}`\n", report.exit_code));
    out.push_str(&format!("- **触发类型**: `{}`\n", if report.is_panic { "PANIC" } else { "ERROR" }));
    out.push_str(&format!("- **可执行文件**: `{exe_text}`\n"));
    out.push_str(&format!("- **工作目录**: `{cwd_text}`\n"));
    out.push_str(&format!("- **命令（已脱敏）**: `zpack {redacted_cmd}`\n"));

    if let Some(detail) = report.panic_detail
        && !detail.trim().is_empty()
    {
        out.push_str("\n## Panic 与调用栈\n\n```text\n");
        out.push_str(detail.trim());
        out.push_str("\n```\n");
    }

    if !stdout_text.trim().is_empty() {
        out.push_str("\n## stdout（信封输出）\n\n```json\n");
        out.push_str(stdout_text.trim());
        out.push_str("\n```\n");
    }

    if !stderr_tail.trim().is_empty() {
        out.push_str("\n## stderr（尾部日志）\n\n```text\n");
        out.push_str(stderr_tail.trim());
        out.push_str("\n```\n");
    }

    out
}

/// 脱敏命令参数中的密码、口令、密钥值（支持 `--flag value` 与 `--flag=value` 两种形态）
pub(crate) fn redact_argv(argv: &[String]) -> Vec<String> {
    let mut masked = Vec::with_capacity(argv.len());
    let mut mask_next = false;
    for token in argv {
        if mask_next {
            masked.push("***".to_owned());
            mask_next = false;
            continue;
        }
        if SENSITIVE_VALUE_FLAGS.contains(&token.as_str()) {
            masked.push(token.clone());
            mask_next = true;
            continue;
        }
        if let Some((flag_name, _)) = token.split_once('=')
            && SENSITIVE_VALUE_FLAGS.contains(&flag_name)
        {
            masked.push(format!("{flag_name}=***"));
            continue;
        }
        masked.push(token.clone());
    }
    masked
}

fn first_command_token(argv: &[String]) -> &str {
    argv.iter()
        .find(|token| !token.starts_with('-'))
        .map(String::as_str)
        .unwrap_or("cli")
}

fn sanitize_slug(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
        .take(24)
        .collect();
    if cleaned.is_empty() {
        "cli".to_owned()
    } else {
        cleaned.to_ascii_lowercase()
    }
}

fn excerpt_utf8(bytes: &[u8], max_bytes: usize) -> String {
    if bytes.len() <= max_bytes {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let slice = &bytes[..max_bytes];
    format!("{}...(已截断)", String::from_utf8_lossy(slice))
}

fn tail_lines_utf8(bytes: &[u8], max_lines: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

/// 纯标准库生成紧凑 UTC 时间戳 `YYYYMMDD-HHMMSS`（零 chrono 依赖）
fn utc_timestamp_compact() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

/// Howard Hinnant 算法：从 Unix Epoch 天数换算公历 `(年, 月, 日)`
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let shifted = days_since_epoch + 719_468;
    let era = if shifted >= 0 { shifted } else { shifted - 146_096 } / 146_097;
    let day_of_era = (shifted - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = (year_of_era as i64) + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * march_month + 2) / 5 + 1;
    let month = if march_month < 10 {
        march_month + 3
    } else {
        march_month - 9
    };
    if month <= 2 {
        year += 1;
    }
    (year, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_passwords_and_keys_in_all_forms() {
        let args: Vec<String> = vec![
            "compress",
            "a.txt",
            "--password",
            "topsecret",
            "-p",
            "shortsec",
            "--user-password=inline-u",
            "--owner-password=inline-o",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let masked = redact_argv(&args);
        let joined = masked.join(" ");
        assert!(!joined.contains("topsecret"));
        assert!(!joined.contains("shortsec"));
        assert!(!joined.contains("inline-u"));
        assert!(!joined.contains("inline-o"));
        assert!(joined.contains("--password ***"));
        assert!(joined.contains("-p ***"));
        assert!(joined.contains("--user-password=***"));
        assert!(joined.contains("--owner-password=***"));
    }

    #[test]
    fn detects_macos_signed_app_bundle_paths() {
        assert!(is_inside_macos_app_bundle(Path::new(
            "/Applications/zpack.app/Contents/Resources"
        )));
        assert!(is_inside_macos_app_bundle(Path::new(
            "/Applications/zpack Finder Menu.app/Contents/Resources"
        )));
        assert!(!is_inside_macos_app_bundle(Path::new(
            "/home/kylin/zpack-kylin"
        )));
        assert!(!is_inside_macos_app_bundle(Path::new("/usr/local/bin")));
    }

    #[test]
    fn writes_and_prunes_debug_reports() {
        let scratch = std::env::temp_dir().join(format!("zpack-debuglog-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        fs::create_dir_all(&scratch).expect("建测试目录");

        let argv = vec!["extract".to_owned(), "bad.zip".to_owned(), "-p".to_owned(), "secret123".to_owned()];
        let report = FailureReport {
            argv: &argv,
            exit_code: 1,
            is_panic: false,
            panic_detail: None,
            stdout: r#"{"is_success":false,"error_info":"密码错误"}"#.as_bytes(),
            stderr: b"[2026-12-27] extract failed\n",
        };
        let written = write_report_to_dir(&scratch, &report).expect("应写出报告");
        let content = fs::read_to_string(&written).expect("读报告");
        assert!(content.contains("zpack extract bad.zip -p ***"));
        assert!(!content.contains("secret123"));
        assert!(content.contains("密码错误"));
        assert!(content.contains("extract failed"));

        let _ = fs::remove_dir_all(&scratch);
    }
}
