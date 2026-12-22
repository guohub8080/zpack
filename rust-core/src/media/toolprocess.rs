//! 媒体引擎怎么跑 ffmpeg / ffprobe：每次调用起一个短命的子进程，子进程里进程内直调官方 main。
//!
//! 为什么隔离开：官方 CLI 的 main 一个进程只能跑一次（见 [`super::ffmpegcli`] 的头注——ffmpeg 真转码之后
//! 再调一次就解引用空指针，ffprobe 第二次会带上第一次的选项）。引擎的一条命令要探测再转码，有时探测
//! 好几次。顺带拿到的是崩溃隔离：C 代码段错误只带走子进程，引擎如实报失败。
//!
//! 为什么是「自己拉起自己」：单文件不变——不释放任何文件、不依赖机器上有没有 ffmpeg。退役的旧方案
//! （释放 35MB 的 ffmpeg.exe 再起子进程）的四宗罪都不沾：零磁盘残留、不触发杀软、无并发冲突、
//! 开销只是一次进程启动。Windows 没有 fork，「拉起自己」是两个平台共用的一个机制（右键宿主与 GUI
//! 本来就是拉 CLI 子进程的）。子进程 = 引擎所在的 CLI 可执行文件 + 内部命令（`zpack __ffmpeg …` /
//! `__ffprobe …`，不进帮助目录、不打开始日志），输出流由这里的管道接管。
//!
//! 取消：等子进程的时候看着取消标记（`archive::cancel`）。信号只发给本进程时（GUI 的「停止」、`kill <pid>`）
//! 子进程收不到，得由这里结束它；终端里按 Ctrl+C 时子进程自己也收到信号、以失败的退出码收场——同样按取消报。

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use crate::archive::EngineError;
use crate::archive::cancel;

use super::ffmpegcli::Tool;

/// 开发期的排障开关：设了它，每次起工具都把参数打到 stderr，工具的 stderr 原样转发一份
/// （缺省只把 stderr 的末一行放进错误信息——「转码失败」查不下去时打开看全文）
const TOOL_TRACE_ENV: &str = "ZPACK_TOOL_TRACE";

/// 等子进程结束时多久看一眼取消标记
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(50);

fn tool_tracing() -> bool {
    std::env::var_os(TOOL_TRACE_ENV).is_some()
}

/// 一次调用的结果：退出码与两个输出流的全部字节
#[derive(Debug)]
pub struct ToolRun {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl ToolRun {
    /// stdout 按 UTF-8 读出来看（有损）
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// stderr 按 UTF-8 读出来看（有损）
    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// 给工具起子进程的运行器：认得「哪个可执行文件里有这两个工具」
#[derive(Debug, Clone)]
pub struct ToolRunner {
    /// CLI 的可执行文件（子进程就是它 + 内部命令）
    program: PathBuf,
}

impl ToolRunner {
    /// 引擎跑在 CLI 进程里时用：子进程就是本进程的可执行文件。
    /// 嵌在别的程序里跑引擎的宿主（GUI）要用 [`ToolRunner::new`] 指到 CLI
    pub fn current() -> Result<Self, String> {
        let program = std::env::current_exe()
            .map_err(|run_err| format!("取不到自己的可执行文件路径：{run_err}"))?;
        Ok(Self { program })
    }

    /// `program` = 带这两个工具的 CLI 可执行文件
    pub fn new(program: impl AsRef<Path>) -> Self {
        Self {
            program: program.as_ref().to_path_buf(),
        }
    }

    /// 起一个子进程跑 `tool`：标准输入接空设备（工具不读父进程的输入），两个输出流接管道。
    /// 静态完整版拉起自身内部命令；未静态内嵌时若检测到开发期外置回退工具则直接拉起外置二进制
    pub fn spawn(&self, tool: Tool, args: &[String]) -> Result<Child, String> {
        let mut command = if tool.builtin_available() {
            if tool_tracing() {
                eprintln!(
                    "[zpack 工具调用] {} {}",
                    tool.internal_command(),
                    args.join(" ")
                );
            }
            let mut cmd = Command::new(&self.program);
            cmd.arg(tool.internal_command()).args(args);
            cmd
        } else if let Some(external_bin) = tool.resolve_external() {
            if tool_tracing() {
                eprintln!(
                    "[zpack 外置工具调用] {} {}",
                    external_bin.display(),
                    args.join(" ")
                );
            }
            let mut cmd = Command::new(&external_bin);
            cmd.args(args);
            cmd
        } else {
            return Err(super::ffmpegcli::needs_full_build_text(tool.name()));
        };

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            /// Windows 下禁止子进程弹出黑色控制台闪烁窗口（CREATE_NO_WINDOW）
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|run_err| {
                format!(
                    "无法启动 {}（{}）：{run_err}",
                    tool.name(),
                    self.program.display()
                )
            })
    }

    /// 同 [`ToolRunner::spawn`]，但允许调用方通过标准输入管道喂入内存字节（用于零落盘图片/音频管道编码）
    pub fn run_with_stdin(
        &self,
        tool: Tool,
        args: &[String],
        stdin_bytes: &[u8],
        limit: Option<Duration>,
    ) -> Result<ToolRun, String> {
        if cancel::is_cancel_requested() {
            return Err(cancelled_run());
        }
        let mut command = if tool.builtin_available() {
            let mut cmd = Command::new(&self.program);
            cmd.arg(tool.internal_command()).args(args);
            cmd
        } else if let Some(external_bin) = tool.resolve_external() {
            let mut cmd = Command::new(&external_bin);
            cmd.args(args);
            cmd
        } else {
            return Err(super::ffmpegcli::needs_full_build_text(tool.name()));
        };

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|run_err| {
                format!(
                    "无法启动 {}（{}）：{run_err}",
                    tool.name(),
                    self.program.display()
                )
            })?;
        let kill_on_exit = KillOnExit::register(&child);
        let mut stdin_pipe = child.stdin.take();
        let payload = stdin_bytes.to_vec();
        let writer_handle = std::thread::spawn(move || {
            if let Some(mut pipe) = stdin_pipe.take() {
                let _ = pipe.write_all(&payload);
                let _ = pipe.flush();
            }
        });
        let stdout_reader = spawn_reader(child.stdout.take());
        let stderr_reader = spawn_reader(child.stderr.take());
        let status = wait_for_child(&mut child, tool, limit);
        let _ = writer_handle.join();
        let stdout = stdout_reader.join().unwrap_or_default();
        let stderr = stderr_reader.join().unwrap_or_default();
        drop(kill_on_exit);
        let status = status?;
        Ok(ToolRun {
            exit_code: status.code().unwrap_or(1),
            stdout,
            stderr,
        })
    }

    /// 跑完收齐。两个流各起一个读线程——子进程可能先把任一根管道写满，串行读会互相等死。
    /// 用户取消时子进程被结束掉，返回 [`cancel::CANCEL_MESSAGE`]（调用方经 [`tool_error`] 还原成取消错误）
    pub fn run(&self, tool: Tool, args: &[String]) -> Result<ToolRun, String> {
        self.run_limited(tool, args, None)
    }

    /// 同 [`ToolRunner::run`]，但最多等 `limit` 这么久：到点就把子进程结束掉、收掉，报超时。
    /// 解码器碰到截断的输入可能一直转下去（截断的 JPEG XL 实测如此），没有上限调用方就永远等不到结果
    pub fn run_with_timeout(
        &self,
        tool: Tool,
        args: &[String],
        limit: Duration,
    ) -> Result<ToolRun, String> {
        self.run_limited(tool, args, Some(limit))
    }

    /// [`ToolRunner::run`] 的本体：`limit` 是等子进程的上限（None = 一直等到它结束或用户取消）
    fn run_limited(
        &self,
        tool: Tool,
        args: &[String],
        limit: Option<Duration>,
    ) -> Result<ToolRun, String> {
        if cancel::is_cancel_requested() {
            return Err(cancelled_run());
        }
        let mut child = self.spawn(tool, args)?;
        let kill_on_exit = KillOnExit::register(&child);
        let stdout_reader = spawn_reader(child.stdout.take());
        let stderr_reader = spawn_reader(child.stderr.take());
        let status = wait_for_child(&mut child, tool, limit);
        drop(kill_on_exit);
        let status = status?;
        let stderr = stderr_reader.join().unwrap_or_default();
        trace_stderr(&stderr);
        Ok(ToolRun {
            exit_code: exit_code_of(status),
            stdout: stdout_reader.join().unwrap_or_default(),
            stderr,
        })
    }

    /// 边跑边读 stdout：每读到一行调一次 `on_line`（引擎拿它看进度），stderr 另起线程收齐。
    /// stdout 的全部字节照样带回来。取消的语义同 [`ToolRunner::run`]（每读到一行看一眼取消标记）
    pub fn run_streaming(
        &self,
        tool: Tool,
        args: &[String],
        on_line: &mut dyn FnMut(&str),
    ) -> Result<ToolRun, String> {
        if cancel::is_cancel_requested() {
            return Err(cancelled_run());
        }
        let mut child = self.spawn(tool, args)?;
        let kill_on_exit = KillOnExit::register(&child);
        let stderr_reader = spawn_reader(child.stderr.take());
        let mut stdout = Vec::new();
        if let Some(mut stream) = child.stdout.take() {
            let mut reader = BufReader::new(&mut stream);
            while !cancel::is_cancel_requested() {
                let mut line = Vec::new();
                let read = loop {
                    match reader.read_until(b'\n', &mut line) {
                        Ok(count) => break Ok(count),
                        Err(read_err) if read_err.kind() == ErrorKind::Interrupted => continue,
                        Err(read_err) => break Err(read_err),
                    }
                };
                match read {
                    // EOF，或管道坏了（子进程随后写不出去，自己会失败退出）
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        stdout.extend_from_slice(&line);
                        on_line(&String::from_utf8_lossy(&line));
                    }
                }
            }
        }
        let status = wait_for_child(&mut child, tool, None);
        drop(kill_on_exit);
        let status = status?;
        let stderr = stderr_reader.join().unwrap_or_default();
        trace_stderr(&stderr);
        Ok(ToolRun {
            exit_code: exit_code_of(status),
            stdout,
            stderr,
        })
    }
}

/// 子进程在跑的这段时间里把它登记成「强制退出时一并结束」（第二次信号直接退出，不走这里的收尾——
/// 见 `archive::cancel::kill_registered_child`）。撤登记只在自己那个 pid 还登记着时生效
struct KillOnExit(u32);

impl KillOnExit {
    fn register(child: &Child) -> Self {
        let pid = child.id();
        cancel::register_kill_on_exit(pid);
        Self(pid)
    }
}

impl Drop for KillOnExit {
    fn drop(&mut self) {
        cancel::release_kill_on_exit(self.0);
    }
}

/// 等子进程结束，期间看着取消标记：用户取消就先把子进程结束掉、收掉，再报取消；
/// 给了 `limit` 的话超过这个时长也一样结束掉、报超时
fn wait_for_child(
    child: &mut Child,
    tool: Tool,
    limit: Option<Duration>,
) -> Result<ExitStatus, String> {
    let deadline = limit.map(|limit| Instant::now() + limit);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if cancel::is_cancel_requested() {
                    return Err(cancelled_run());
                }
                return Ok(status);
            }
            Ok(None) => {}
            Err(wait_err) => {
                return Err(format!("等待内置 {} 结束失败：{wait_err}", tool.name()));
            }
        }
        if cancel::is_cancel_requested() {
            terminate_child(child);
            return Err(cancelled_run());
        }
        if deadline.is_some_and(|at| Instant::now() >= at) {
            terminate_child(child);
            return Err(format!(
                "内置 {} 超过 {} 秒没有结束，已终止（输入可能已损坏）",
                tool.name(),
                limit.map_or(0, |limit| limit.as_secs())
            ));
        }
        std::thread::sleep(CANCEL_POLL_INTERVAL);
    }
}

/// 结束子进程并收掉它（不留僵尸、不放着它继续占资源）
fn terminate_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// 工具调用因取消而中止时的错误文案
fn cancelled_run() -> String {
    cancel::CANCEL_MESSAGE.to_string()
}

/// 工具调用的失败 → 引擎错误：取消还原成 [`EngineError::Cancelled`]（门面转成「操作已被用户取消」），其余文案照用。
/// 直接用 [`ToolRunner`] 的宿主（GUI）处理调用结果时也要经它
pub fn tool_error(text: String) -> EngineError {
    if text == cancel::CANCEL_MESSAGE {
        EngineError::Cancelled
    } else {
        EngineError::Message(text)
    }
}

/// 排障开关打开时把工具的 stderr 转发出来
fn trace_stderr(stderr: &[u8]) {
    if tool_tracing() && !stderr.is_empty() {
        eprintln!(
            "[zpack 工具 stderr] {}",
            String::from_utf8_lossy(stderr).trim_end()
        );
    }
}

/// 把一根管道读到 EOF 的线程
fn spawn_reader(stream: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut stream) = stream {
            let _ = stream.read_to_end(&mut bytes);
        }
        bytes
    })
}

/// 退出码；被信号终结时按 shell 的惯例记 128 + 信号号
fn exit_code_of(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + crate::contract::signal_number(&status))
}
