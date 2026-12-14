//! 跑外部程序：起进程、收齐两个输出流、等的时候看着取消标记。
//!
//! office 的 soffice / osascript / mdfind 与刻录的 hdiutil / drutil / xorriso 都走这里。
//! 用户取消就把子进程（连同它的整个进程组：soffice 会再拉起 soffice.bin）结束掉。

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::archive::cancel;

/// 等子进程结束时多久看一眼取消标记
const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// 一次调用的结果：退出码与两个输出流的全部字节
#[derive(Debug)]
pub(crate) struct RunOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl RunOutput {
    /// stdout 按 UTF-8 读出来看（有损）
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// 两个流合起来的末一个非空行（报错时带上的那一句）；都没有就是「没有任何输出」
    pub fn last_line(&self) -> String {
        String::from_utf8_lossy(&self.combined())
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())
            .unwrap_or("没有任何输出")
            .to_string()
    }

    /// 两个流合起来的非空行；都不超过 `max_lines` 行时全要，多了只要末 `max_lines` 行。
    /// hdiutil 这类工具头一行说原因、末一行是结论，行数少时两样都要；xorriso 的冗长日志只要结论
    pub fn tail_lines(&self, max_lines: usize) -> Vec<String> {
        let lines: Vec<String> = String::from_utf8_lossy(&self.combined())
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();
        if lines.len() <= max_lines {
            lines
        } else {
            lines[lines.len() - max_lines..].to_vec()
        }
    }

    fn combined(&self) -> Vec<u8> {
        [self.stdout.as_slice(), self.stderr.as_slice()].concat()
    }
}

/// 跑一个外部程序收齐输出。标准输入接空设备；`limit` 是最多等多久（None = 一直等到它结束或用户取消）。
/// 起不来、超时都在文案里带上 `label`（「LibreOffice」这种）
pub(crate) fn run(
    command: &mut Command,
    label: &str,
    limit: Option<Duration>,
) -> Result<RunOutput, String> {
    run_with_lines(command, label, limit, |_| {})
}

/// [`run`] 的边跑边看版：两个流各读到一行就调一次 `on_line`（去掉行尾的换行，空行不调）——
/// 刻录要几分钟，hdiutil 的过程输出得实时转发；全部字节照样带回来
pub(crate) fn run_with_lines(
    command: &mut Command,
    label: &str,
    limit: Option<Duration>,
    on_line: impl Fn(&str) + Send + Sync + 'static,
) -> Result<RunOutput, String> {
    if cancel::is_cancel_requested() {
        return Err(cancel::CANCEL_MESSAGE.to_string());
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    detach_process_group(command);
    let mut child = command.spawn().map_err(|spawn_err| {
        format!(
            "无法启动{label}：{}",
            crate::contract::gopath::go_io_error_text(&spawn_err)
        )
    })?;
    let _kill_on_exit = KillOnExit::register(&child);
    let on_line = std::sync::Arc::new(on_line);
    let stdout_reader = spawn_line_reader(child.stdout.take(), std::sync::Arc::clone(&on_line));
    let stderr_reader = spawn_line_reader(child.stderr.take(), on_line);
    let status = wait_for_child(&mut child, label, limit)?;
    Ok(RunOutput {
        exit_code: exit_code_of(status),
        stdout: stdout_reader.join().unwrap_or_default(),
        stderr: stderr_reader.join().unwrap_or_default(),
    })
}

/// 让子进程自成进程组：取消时整组一起结束（soffice 会再拉起 soffice.bin，只结束父进程会留下孤儿）
#[cfg(unix)]
fn detach_process_group(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(not(unix))]
fn detach_process_group(_command: &mut Command) {}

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
    label: &str,
    limit: Option<Duration>,
) -> Result<std::process::ExitStatus, String> {
    let deadline = limit.map(|limit| Instant::now() + limit);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if cancel::is_cancel_requested() {
                    return Err(cancel::CANCEL_MESSAGE.to_string());
                }
                return Ok(status);
            }
            Ok(None) => {}
            Err(wait_err) => {
                return Err(format!(
                    "等待{label}结束失败：{}",
                    crate::contract::gopath::go_io_error_text(&wait_err)
                ));
            }
        }
        if cancel::is_cancel_requested() {
            terminate_group(child);
            return Err(cancel::CANCEL_MESSAGE.to_string());
        }
        if deadline.is_some_and(|at| Instant::now() >= at) {
            terminate_group(child);
            return Err(format!(
                "{label} 超过 {} 秒没有结束，已终止",
                limit.map_or(0, |limit| limit.as_secs())
            ));
        }
        std::thread::sleep(CANCEL_POLL_INTERVAL);
    }
}

/// 结束子进程的整个进程组并收掉它（不留僵尸、不放着它继续占资源）
#[cfg(unix)]
fn terminate_group(child: &mut Child) {
    let process_group_id = child.id() as i32;
    // SAFETY: kill 是异步信号安全的系统调用；负的 pid 是本进程自己起的那个进程组（起进程时
    // 让它自成一组，组号就是子进程的 pid）
    unsafe {
        libc::kill(-process_group_id, libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(not(unix))]
fn terminate_group(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// 把一根管道读到 EOF 的线程：读到的每一行交给 `on_line`，全部字节带回来
fn spawn_line_reader<F: Fn(&str) + Send + Sync + 'static>(
    stream: Option<impl Read + Send + 'static>,
    on_line: std::sync::Arc<F>,
) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let Some(mut stream) = stream else {
            return bytes;
        };
        let mut reader = BufReader::new(&mut stream);
        loop {
            let mut line = Vec::new();
            let read = loop {
                match reader.read_until(b'\n', &mut line) {
                    Ok(count) => break Ok(count),
                    // 被信号打断的读重来
                    Err(read_err) if read_err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(read_err) => break Err(read_err),
                }
            };
            match read {
                // EOF，或管道坏了（子进程随后写不出去，自己会失败退出）
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    bytes.extend_from_slice(&line);
                    let text = String::from_utf8_lossy(&line);
                    let text = text.trim_end_matches(['\n', '\r']);
                    if !text.is_empty() {
                        on_line(text);
                    }
                }
            }
        }
        bytes
    })
}

/// 退出码；被信号终结时按 shell 的惯例记 128 + 信号号
fn exit_code_of(status: std::process::ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + crate::contract::signal_number(&status))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 收齐两个流、退出码照传；PATH 上找得到与找不到；起不来时带上标签
    #[test]
    fn runs_a_command_and_captures_both_streams() {
        #[cfg(unix)]
        {
            let mut command = Command::new("sh");
            command.args(["-c", "echo out; echo err 1>&2; exit 7"]);
            let output = run(&mut command, "测试程序", None).expect("跑得起来");
            assert_eq!(output.exit_code, 7);
            assert_eq!(output.stdout_text(), "out\n");
            assert_eq!(String::from_utf8_lossy(&output.stderr), "err\n");
            assert_eq!(output.last_line(), "err");

            let mut silent = Command::new("true");
            let output = run(&mut silent, "测试程序", None).expect("跑得起来");
            assert_eq!(output.last_line(), "没有任何输出");
            assert_eq!(output.tail_lines(3), Vec::<String>::new());

            let mut missing = Command::new("zpack-no-such-program-please");
            let failure = run(&mut missing, "测试程序", None).expect_err("程序不存在");
            assert!(failure.starts_with("无法启动测试程序："), "{failure}");
        }
    }

    /// 边跑边看：两个流的每一行按读到的顺序交给回调，空行不调；全部字节照样带回来
    #[test]
    fn streaming_hands_over_every_line() {
        #[cfg(unix)]
        {
            let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let seen = std::sync::Arc::clone(&lines);
            let mut command = Command::new("sh");
            command.args(["-c", "printf 'first\\n\\nsecond\\r\\n'; printf 'oops' >&2"]);
            let output = run_with_lines(&mut command, "测试程序", None, move |line| {
                seen.lock().expect("日志锁").push(line.to_string());
            })
            .expect("跑得起来");
            assert_eq!(output.exit_code, 0);
            assert_eq!(output.stdout_text(), "first\n\nsecond\r\n");
            assert_eq!(String::from_utf8_lossy(&output.stderr), "oops");
            let expected: Vec<String> = ["first", "second", "oops"]
                .iter()
                .map(|line| line.to_string())
                .collect();
            let mut seen = lines.lock().expect("日志锁").clone();
            // 两个流各起一个线程，先后不保证；每一行恰好一次
            seen.sort();
            let mut expected = expected;
            expected.sort();
            assert_eq!(seen, expected);
            assert_eq!(
                output.tail_lines(2),
                vec!["second".to_string(), "oops".to_string()]
            );
        }
    }

    /// 子进程再拉起的进程也在同一个进程组里：超时结束时一并结束
    #[test]
    fn timeout_kills_the_whole_process_group() {
        #[cfg(unix)]
        {
            let marker =
                std::env::temp_dir().join(format!("zpack-process-timeout-{}", std::process::id()));
            let _ = std::fs::remove_file(&marker);
            let script = format!(
                "(sleep 1; touch '{}') & echo started; sleep 30",
                marker.to_string_lossy()
            );
            let mut command = Command::new("sh");
            command.args(["-c", &script]);
            let failure =
                run(&mut command, "测试程序", Some(Duration::from_millis(300))).expect_err("超时");
            assert!(
                failure.starts_with("测试程序 超过 0 秒没有结束"),
                "{failure}"
            );
            // 后台那个 sleep 没活到 touch 那一刻
            std::thread::sleep(Duration::from_millis(1500));
            assert!(!marker.exists(), "同组的后台进程也该被结束");
        }
    }
}
