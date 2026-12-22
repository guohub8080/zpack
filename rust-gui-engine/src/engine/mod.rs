//! 引擎接线：壳怎么调 zpack——起引擎子进程跑一条命令，把它的输出契约转成事件与结果。
//!
//! 壳不链接引擎库，走的是所有调用方共用的那一条契约：stdout 一个 JSON 信封、stderr 过程日志。
//! 于是每个任务各占一个进程——取消标记、7z 写入时的 chdir、引擎给自己起的 ffmpeg 子进程都只影响
//! 那一个进程，同时跑几个任务互不干扰；C 库段错误也带不走窗口。
//!
//! - [`Tasks::start`]：起子进程。stderr 逐行变成 [`Event::Log`]，其中的进度行另发一条
//!   [`Event::Progress`]
//! - [`Task::wait`]：等它结束，返回 [`Reply`]（同时发一条 [`Event::Done`]）
//! - [`Tasks::cancel`]：请求取消。等它的那个线程给引擎发 SIGTERM——引擎在检查点上删半成品、
//!   如实报取消；宽限期内没退再发一次，再不退直接结束
//!
//! 事件从读输出的线程上发出，`Send + Sync`；信号不是 `Send`，界面线程那一侧要经通道接过来再写。

pub mod locate;
pub mod progress;

mod reply;

pub use reply::Reply;

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use progress::Progress;
use reply::Exit;

/// 取消之后先等这么久再发第二个信号：引擎收到 SIGTERM 要在检查点上删半成品、结束自己的子进程
const CANCEL_GRACE: Duration = Duration::from_secs(10);

/// 等子进程结束时多久看一眼（取消标记也在这里看）
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// 子进程结束之后，最多再等这么久让它的两个输出流读到头
const READER_DEADLINE: Duration = Duration::from_secs(2);

/// `[YYYY-MM-DD HH:MM:SS]` 的长度
const TIMESTAMP_LENGTH: usize = 19;

/// 任务 ID 是空串
const EMPTY_TASK_ID: &str = "任务 ID 不能是空的";

/// 同一个任务 ID 还在跑
const DUPLICATE_PREFIX: &str = "这个任务 ID 还在用: ";

/// 引擎起不来（路径不存在、没有执行权限）
const SPAWN_PREFIX: &str = "起不了引擎 ";

/// 起不了读引擎输出的线程
const READER_THREAD: &str = "起不了读引擎输出的线程: ";

/// 引擎子进程报上来的事
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// stderr 的一行。`time` 是引擎盖的本地时间，没有时间戳的行是 `None`
    Log {
        time: Option<String>,
        message: String,
    },
    /// 进度。引擎每 5 秒打一行进度，那一行同时是一条日志；没有总量的进度行 `percent` 是 `None`
    /// （页面沿用上一次的）
    Progress(Progress),
    /// 收尾：载荷与 [`Task::wait`] 的返回值是同一份
    Done(Arc<Reply>),
}

/// 事件的出口：界面线程那一侧接通道，测试把它收进向量
pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;

/// 在跑的任务登记表
struct Registry {
    running: Mutex<HashMap<String, Arc<Shared>>>,
}

impl Registry {
    /// 登记表里还有谁（按 ID 排序）
    #[cfg(any(test, feature = "test-support"))]
    fn ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.lock().keys().cloned().collect();
        ids.sort();
        ids
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<Shared>>> {
        // 登记表只是一张名单：别的线程拿着锁时出了 panic，这里照常接着用
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// 一个任务的共享状态：事件出口与取消标记（等它的线程、页面两侧都看得到）
struct Shared {
    sink: Sink,
    cancel_requested: AtomicBool,
}

impl Shared {
    fn log(&self, time: Option<&str>, message: &str) {
        (self.sink)(Event::Log {
            time: time.map(str::to_owned),
            message: message.to_owned(),
        });
    }
}

/// 引擎与任务登记：壳的全局状态。克隆是廉价的（大家看的是同一张登记表）
#[derive(Clone)]
pub struct Tasks {
    registry: Arc<Registry>,
    /// 点名的引擎；None = 按 [`locate`] 的规则找
    engine: Option<PathBuf>,
    cancel_grace: Duration,
}

impl Default for Tasks {
    fn default() -> Self {
        Tasks::new()
    }
}

impl Tasks {
    /// 按定位规则找引擎
    pub fn new() -> Self {
        Tasks::build(None, CANCEL_GRACE)
    }

    /// 点名引擎（测试用脚本冒充）
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_engine(engine: impl Into<PathBuf>) -> Self {
        Tasks::build(Some(engine.into()), CANCEL_GRACE)
    }

    /// 引擎在哪：点了名的就是它；没点名按定位规则现找。找不到时为 None（设置页点名说没找到）
    pub fn engine_path(&self) -> Option<PathBuf> {
        self.engine.clone().or_else(|| locate::locate().ok())
    }

    fn build(engine: Option<PathBuf>, cancel_grace: Duration) -> Self {
        Tasks {
            registry: Arc::new(Registry {
                running: Mutex::new(HashMap::new()),
            }),
            engine,
            cancel_grace,
        }
    }

    /// 起一条命令。`task_id` 由页面生成；同一个 ID 还在跑时拒绝。标准输入不接；
    /// `working_dir` 不给就沿用壳的当前目录（从程序坞启动时是 `/`，输出路径不写清楚的命令会
    /// 失败——页面一律传绝对路径）
    pub fn start(
        &self,
        task_id: &str,
        args: &[String],
        working_dir: Option<&Path>,
        sink: Sink,
    ) -> Result<Task, String> {
        self.start_with_input(task_id, args, working_dir, sink, None)
    }

    /// 同 [`Self::start`]，并把 `input` 喂给引擎的标准输入。文本内容一律走 stdin 而不是 argv：
    /// 引擎把首个不以「-」开头的参数当文本，明文以「-」开头（如 Markdown 列表）时会被当成旗标
    /// 跳过、悄悄加密了空内容；argv 另有平台长度上限（Windows 命令行 32767 字符）
    pub fn start_with_input(
        &self,
        task_id: &str,
        args: &[String],
        working_dir: Option<&Path>,
        sink: Sink,
        input: Option<Vec<u8>>,
    ) -> Result<Task, String> {
        let engine = match &self.engine {
            Some(engine) => engine.clone(),
            None => locate::locate()?,
        };
        if task_id.is_empty() {
            return Err(EMPTY_TASK_ID.to_owned());
        }
        let mut command = Command::new(&engine);
        command
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let input = match input {
            Some(bytes) => {
                command.stdin(Stdio::piped());
                bytes
            }
            None => {
                command.stdin(Stdio::null());
                Vec::new()
            }
        };
        if let Some(working_dir) = working_dir {
            command.current_dir(working_dir);
        }
        // Windows：从没有控制台的进程里起控制台程序，会闪一个黑窗
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            /// 不给子进程开控制台窗口
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut running = self.registry.lock();
        if running.contains_key(task_id) {
            return Err(format!("{DUPLICATE_PREFIX}{task_id}"));
        }
        let spawn_error =
            |io_err: &io::Error| format!("{}{}：{io_err}", SPAWN_PREFIX, engine.display());
        let mut child = command.spawn().map_err(|io_err| spawn_error(&io_err))?;
        let shared = Arc::new(Shared {
            sink,
            cancel_requested: AtomicBool::new(false),
        });
        // 有标准输入就另起一个线程喂：喂完关管道（引擎读到 EOF 才动手）；它没读就退了时
        // 写入会断，不用管
        if !input.is_empty()
            && let Some(mut stdin) = child.stdin.take()
        {
            let _ = thread::Builder::new()
                .name("zpack-engine-stdin".to_owned())
                .spawn(move || {
                    let _ = stdin.write_all(&input);
                });
        }

        // 两个输出流各占一个线程：stderr 逐行转成事件，stdout 整段收回内存
        let stderr_pipe = child.stderr.take().expect("stderr 接了管道");
        let (stderr_sender, stderr_lines) = mpsc::channel();
        let stderr_shared = Arc::clone(&shared);
        let stderr_reader = thread::Builder::new()
            .name("zpack-engine-stderr".to_owned())
            .spawn(move || read_stderr(stderr_pipe, &stderr_shared, stderr_sender))
            .map_err(|io_err| format!("{READER_THREAD}{io_err}"));
        let mut stdout_pipe = child.stdout.take().expect("stdout 接了管道");
        let (stdout_sender, stdout_bytes) = mpsc::channel();
        let stdout_reader = thread::Builder::new()
            .name("zpack-engine-stdout".to_owned())
            .spawn(move || {
                let mut buffer = Vec::new();
                let result = stdout_pipe.read_to_end(&mut buffer).map(|_| buffer);
                let _ = stdout_sender.send(result);
            })
            .map_err(|io_err| format!("{READER_THREAD}{io_err}"));
        // 读不了输出就别让它跑：结束引擎再报错
        for reader in [stderr_reader, stdout_reader] {
            if let Err(error) = reader {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        }

        running.insert(task_id.to_owned(), Arc::clone(&shared));
        Ok(Task {
            registry: Arc::clone(&self.registry),
            task_id: task_id.to_owned(),
            shared,
            child,
            stdout: stdout_bytes,
            stderr: stderr_lines,
            cancel_grace: self.cancel_grace,
            finished: false,
        })
    }

    /// 跑一条短命令到结束（工具箱页用：没有进度、不进看板），返回它的结果。阻塞——放到阻塞
    /// 线程上跑；`input` 给了就喂给标准输入
    pub fn run(
        &self,
        task_id: &str,
        args: &[String],
        input: Option<Vec<u8>>,
    ) -> Result<Reply, String> {
        let task = self.start_with_input(task_id, args, None, Arc::new(|_| {}), input)?;
        Ok(task.wait())
    }

    /// 请求取消：等它的那个线程看到标记后给引擎发信号。任务不在（没起过或已经结束）返回 false
    pub fn cancel(&self, task_id: &str) -> bool {
        let Some(shared) = self.registry.lock().get(task_id).cloned() else {
            return false;
        };
        shared.cancel_requested.store(true, Ordering::SeqCst);
        true
    }

    /// 请求取消所有在跑的任务，返回取消了的个数（应用退出时用：不给引擎发信号它们会接着跑）
    pub fn cancel_all(&self) -> usize {
        let running = self.registry.lock();
        let count = running.len();
        for shared in running.values() {
            shared.cancel_requested.store(true, Ordering::SeqCst);
        }
        count
    }

    /// 等登记表清空（每个任务都收了尾）最多 `limit` 这么久；清空了返回 true
    #[cfg(any(test, feature = "test-support"))]
    pub fn wait_until_idle(&self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while !self.registry.lock().is_empty() {
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(POLL_INTERVAL);
        }
        true
    }

    /// 在跑的任务 ID（按字典序）
    #[cfg(any(test, feature = "test-support"))]
    pub fn running_ids(&self) -> Vec<String> {
        self.registry.ids()
    }
}

/// 起好了、还没收尾的一个任务。放着不等（被丢下）时结束引擎——不留一个没人看的进程
pub struct Task {
    registry: Arc<Registry>,
    task_id: String,
    shared: Arc<Shared>,
    child: Child,
    stdout: Receiver<io::Result<Vec<u8>>>,
    /// stderr 的第一行正文（信封之外的失败原因）
    stderr: Receiver<Option<String>>,
    cancel_grace: Duration,
    finished: bool,
}

impl Task {
    /// 等引擎结束：发一条 done 事件，返回结果。阻塞——放到阻塞线程上跑
    pub fn wait(mut self) -> Reply {
        let exit = self.wait_for_exit();
        // 取消标记在进程退出的这一刻就定下：读输出流还要一会儿，那之后才来的取消不算这一次的
        let cancelled = self.shared.cancel_requested.load(Ordering::SeqCst);
        let stdout = collect(&self.stdout)
            .and_then(|result| result.ok())
            .unwrap_or_default();
        let first_line = collect(&self.stderr).flatten();
        self.finish();
        let reply = Arc::new(reply::build(
            exit,
            &stdout,
            first_line.as_deref(),
            cancelled,
        ));
        (self.shared.sink)(Event::Done(Arc::clone(&reply)));
        Arc::unwrap_or_clone(reply)
    }

    /// 等子进程，隔一会儿看一眼取消标记；取消之后按宽限期升级
    fn wait_for_exit(&mut self) -> Exit {
        let mut stage = 0u8;
        let mut asked_at: Option<Instant> = None;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return exit_of(&status),
                Ok(None) => {}
                Err(_) => {
                    return Exit {
                        code: None,
                        signal: None,
                    };
                }
            }
            if self.shared.cancel_requested.load(Ordering::SeqCst) {
                let waited = asked_at.get_or_insert_with(Instant::now).elapsed();
                stage = self.escalate(stage, waited);
            }
            thread::sleep(POLL_INTERVAL);
        }
    }

    /// 取消的升级：第一次发 SIGTERM；宽限期过了没退再发一次（引擎收到第二个信号就不等清理直接走）；
    /// 再过一个宽限期直接结束它。信号只在这个线程里发——子进程还没回收，它的 pid 不会被别的进程顶用
    fn escalate(&mut self, stage: u8, waited: Duration) -> u8 {
        let next = match stage {
            0 => 1,
            1 if waited >= self.cancel_grace => 2,
            2 if waited >= self.cancel_grace * 2 => 3,
            _ => return stage,
        };
        if next == 3 {
            let _ = self.child.kill();
        } else {
            self.terminate();
        }
        next
    }

    /// 请引擎停下：unix 发 SIGTERM（它自己收尾）；Windows 没有这个信号，只能直接结束
    #[cfg(unix)]
    fn terminate(&mut self) {
        // SAFETY: kill 只对 pid 做一件事；pid 是本进程刚起的子进程，还没回收
        unsafe {
            libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM);
        }
    }

    #[cfg(not(unix))]
    fn terminate(&mut self) {
        let _ = self.child.kill();
    }

    /// 收尾：从登记表里撤掉
    fn finish(&mut self) {
        self.finished = true;
        self.registry.lock().remove(&self.task_id);
    }
}

impl std::fmt::Debug for Task {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Task")
            .field("task_id", &self.task_id)
            .field("finished", &self.finished)
            .finish()
    }
}

impl Drop for Task {
    /// 没等到结束就被丢下：结束引擎、回收、撤掉登记
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.finish();
        }
    }
}

/// 等一个输出流读出头（或读到头）的结果；引擎已经退了，最多再等 [`READER_DEADLINE`]
/// （它拉起的子进程要是还攥着管道，读流不会结束，不能无限等）
fn collect<T>(receiver: &Receiver<T>) -> Option<T> {
    receiver.recv_timeout(READER_DEADLINE).ok()
}

/// stderr 逐行读：每行发一条日志，进度行另发一条进度；第一行正文留给结果（信封之外的失败原因）
fn read_stderr(stream: impl Read, shared: &Shared, done: Sender<Option<String>>) {
    let mut reader = BufReader::new(stream);
    let mut first_line = None;
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        let Ok(read) = reader.read_until(b'\n', &mut buffer) else {
            break;
        };
        if read == 0 {
            break;
        }
        let line = String::from_utf8_lossy(&buffer);
        let line = line.trim_end_matches(['\r', '\n']);
        let (time, message) = split_timestamp(line);
        if first_line.is_none() && !message.is_empty() {
            first_line = Some(message.to_owned());
        }
        if message.is_empty() {
            continue;
        }
        shared.log(time, message);
        if let Some(progress) = progress::parse(message) {
            (shared.sink)(Event::Progress(progress));
        }
    }
    let _ = done.send(first_line);
}

/// `[YYYY-MM-DD HH:MM:SS] 正文` → (时间, 正文)；没有这种前缀就整行是正文
fn split_timestamp(line: &str) -> (Option<&str>, &str) {
    let bytes = line.as_bytes();
    // 方括号里的时间戳占 1..=TIMESTAMP_LENGTH 这几位，闭括号在它后面，正文再往后一位
    let open_bracket = 1;
    let close_bracket = TIMESTAMP_LENGTH + 1;
    if bytes.first() == Some(&b'[')
        && bytes.get(close_bracket) == Some(&b']')
        && is_timestamp(&bytes[open_bracket..close_bracket])
    {
        return (
            Some(&line[open_bracket..close_bracket]),
            line[close_bracket + 1..].trim_start(),
        );
    }
    (None, line)
}

/// `YYYY-MM-DD HH:MM:SS`：每一位都对上才算（`[警告] …` 这类方括号开头的行不碰）
fn is_timestamp(bytes: &[u8]) -> bool {
    bytes.len() == TIMESTAMP_LENGTH
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            10 => *byte == b' ',
            13 | 16 => *byte == b':',
            _ => byte.is_ascii_digit(),
        })
}

#[cfg(unix)]
fn exit_of(status: &std::process::ExitStatus) -> Exit {
    use std::os::unix::process::ExitStatusExt;
    Exit {
        code: status.code(),
        signal: status.signal(),
    }
}

#[cfg(not(unix))]
fn exit_of(status: &std::process::ExitStatus) -> Exit {
    Exit {
        code: status.code(),
        signal: None,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// 测试里的宽限期： stubborn 的那一个用例不用真等十秒
    const FAST_GRACE: Duration = Duration::from_millis(300);

    /// 等事件出现的上限
    const EVENT_DEADLINE: Duration = Duration::from_secs(10);

    /// 假引擎：按第一个参数分派的 shell 脚本
    const FAKE_ENGINE: &str = r#"#!/bin/sh
case "$1" in
  ok)
    echo '[2026-12-10 12:00:00] zpack compress 开始执行' >&2
    echo '[2026-12-10 12:00:01] 压缩中 █████░░░░ 25.0% | 500.0MB/2.0GB | 100.0MB/s | 1/4 文件 | 剩余 15秒' >&2
    echo '{"is_success":true,"data":{"archive":"/tmp/a.zip","file_count":3}}'
    ;;
  fail)
    echo '{"is_success":false,"error_info":"路径不存在：/x"}'
    exit 1
    ;;
  text)
    printf 'one\ntwo\n'
    ;;
  binary)
    printf '\377\000hi'
    ;;
  crash)
    echo 'Error: boom' >&2
    exit 3
    ;;
  echo)
    for argument in "$@"; do printf '%s\n' "$argument"; done
    ;;
  spin)
    trap 'echo "{\"is_success\":false,\"error_info\":\"操作已被用户取消\"}"; exit 1' TERM
    while true; do
      echo '[2026-12-10 12:00:00] 压缩中 █░░░░░░░░░░░░░░░░░░░░░░░░ 5.0% | 1/20 文件' >&2
      sleep 0.1
    done
    ;;
  stubborn)
    trap '' TERM
    echo 'stubborn 就绪' >&2
    while true; do sleep 0.1; done
    ;;
esac
"#;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("zpack-engine-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("建目录");
            let engine = dir.join("fake-zpack");
            std::fs::write(&engine, FAKE_ENGINE).expect("写脚本");
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755))
                .expect("给执行位");
            Scratch(dir)
        }

        /// 用假引擎、短宽限期的登记表
        fn tasks(&self) -> Tasks {
            Tasks::build(Some(self.0.join("fake-zpack")), FAST_GRACE)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 事件的收集器
    fn collector() -> (Sink, Arc<Mutex<Vec<Event>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink_events = Arc::clone(&events);
        let sink: Sink = Arc::new(move |event: Event| {
            sink_events
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(event);
        });
        (sink, events)
    }

    fn events_of(events: &Arc<Mutex<Vec<Event>>>) -> Vec<Event> {
        events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 等到出现第一条指定名字的事件（至多 [`EVENT_DEADLINE`]）
    fn wait_for_event(events: &Arc<Mutex<Vec<Event>>>, name: &str) -> Event {
        let deadline = Instant::now() + EVENT_DEADLINE;
        loop {
            if let Some(event) = events_of(events)
                .into_iter()
                .find(|event| kind_of(event) == name)
            {
                return event;
            }
            assert!(
                Instant::now() < deadline,
                "等了 {EVENT_DEADLINE:?} 没等到 {name} 事件"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn kind_of(event: &Event) -> &'static str {
        match event {
            Event::Log { .. } => "log",
            Event::Progress(_) => "progress",
            Event::Done(_) => "done",
        }
    }

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// 一条日志事件
    fn log(time: Option<&str>, message: &str) -> Event {
        Event::Log {
            time: time.map(str::to_owned),
            message: message.to_owned(),
        }
    }

    /// 结果里的 data 当 JSON 读
    fn data_json(reply: &Reply) -> serde_json::Value {
        serde_json::from_str(reply.data.as_deref().expect("结果带 data")).expect("data 是 JSON")
    }

    /// 成功的命令：日志逐行成事件（时间戳拆开）、进度行另发一条进度、最后一条是 done，
    /// 返回值与 done 的载荷是同一份；收尾后登记表是空的
    #[test]
    fn successful_command_streams_events_then_done() {
        let scratch = Scratch::new("ok");
        let tasks = scratch.tasks();
        let (sink, events) = collector();
        let task = tasks
            .start("t1", &args(&["ok"]), None, sink)
            .expect("起任务");
        assert_eq!(tasks.running_ids(), vec!["t1".to_owned()]);
        let reply = task.wait();
        assert_eq!(tasks.running_ids(), Vec::<String>::new());
        let events = events_of(&events);
        assert_eq!(events.len(), 4, "{events:?}");
        assert_eq!(
            events[0],
            log(Some("2026-12-10 12:00:00"), "zpack compress 开始执行")
        );
        assert_eq!(
            events[1],
            log(
                Some("2026-12-10 12:00:01"),
                "压缩中 █████░░░░ 25.0% | 500.0MB/2.0GB | 100.0MB/s | 1/4 文件 | 剩余 15秒"
            )
        );
        assert_eq!(
            events[2],
            Event::Progress(Progress {
                percent: Some(25.0),
                detail: "500.0MB/2.0GB · 100.0MB/s · 1/4 文件 · 剩余 15秒".to_owned(),
            })
        );
        assert!(matches!(&events[3], Event::Done(done) if **done == reply));
        assert_eq!(reply.exit_code, 0);
        assert_eq!(
            data_json(&reply),
            serde_json::json!({"archive": "/tmp/a.zip", "file_count": 3})
        );
        // data 是原样切出来的那一段：键序与引擎写的一样
        assert_eq!(
            reply.data.as_deref(),
            Some(r#"{"archive":"/tmp/a.zip","file_count":3}"#)
        );
    }

    /// 失败信封、信封之外的失败（stderr 的第一行当原因）、纯文本、二进制
    #[test]
    fn other_outputs_shape_the_reply() {
        let scratch = Scratch::new("outputs");
        let tasks = scratch.tasks();
        let (sink, events) = collector();
        let reply = tasks
            .start("fail", &args(&["fail"]), None, sink)
            .expect("起任务")
            .wait();
        assert_eq!(reply.exit_code, 1);
        assert_eq!(reply.error_info.as_deref(), Some("路径不存在：/x"));
        assert!(reply.data.is_none());
        assert_eq!(events_of(&events).len(), 1, "失败信封之外没有日志");

        let (sink, events) = collector();
        let reply = tasks
            .start("crash", &args(&["crash"]), None, sink)
            .expect("起任务")
            .wait();
        assert_eq!(reply.exit_code, 3);
        assert_eq!(reply.error_info.as_deref(), Some("Error: boom"));
        let logs: Vec<Event> = events_of(&events)
            .into_iter()
            .filter(|event| matches!(event, Event::Log { .. }))
            .collect();
        assert_eq!(logs[0], log(None, "Error: boom"), "没有时间戳的行不带 time");

        let (sink, _) = collector();
        let reply = tasks
            .start("text", &args(&["text"]), None, sink)
            .expect("起任务")
            .wait();
        assert_eq!(reply.stdout.as_deref(), Some("one\ntwo\n"));

        let (sink, _) = collector();
        let reply = tasks
            .start("binary", &args(&["binary"]), None, sink)
            .expect("起任务")
            .wait();
        assert_eq!(reply.stdout_base64.as_deref(), Some("/wBoaQ=="));
    }

    /// 参数原样到引擎：带空格与中文的路径不被拆开
    #[test]
    fn arguments_reach_the_engine_verbatim() {
        let scratch = Scratch::new("args");
        let tasks = scratch.tasks();
        let (sink, _) = collector();
        let reply = tasks
            .start(
                "echo",
                &args(&["echo", "/tmp/有 空格/a b.txt", "--output=x y"]),
                None,
                sink,
            )
            .expect("起任务")
            .wait();
        assert_eq!(
            reply.stdout.as_deref(),
            Some("echo\n/tmp/有 空格/a b.txt\n--output=x y\n")
        );
    }

    /// 取消一个配合的引擎：收到 SIGTERM 后它自己收尾、报取消——不用等到宽限期
    #[test]
    fn cancel_lets_a_cooperative_engine_finish() {
        let scratch = Scratch::new("cancel");
        let tasks = scratch.tasks();
        let (sink, events) = collector();
        let task = tasks
            .start("spin", &args(&["spin"]), None, sink)
            .expect("起任务");
        wait_for_event(&events, "progress");
        assert!(tasks.cancel("spin"));
        let started = Instant::now();
        let reply = task.wait();
        assert!(
            started.elapsed() < FAST_GRACE,
            "配合的引擎不该等到宽限期：{:?}",
            started.elapsed()
        );
        assert_eq!(reply.exit_code, 1);
        assert_eq!(reply.error_info.as_deref(), Some("操作已被用户取消"));
        assert!(reply.cancelled);
        assert!(!tasks.cancel("spin"), "收尾之后就不在登记表里了");
    }

    /// 不理信号的引擎：宽限期过了再发一次，再过一个宽限期直接结束
    #[test]
    fn stubborn_engine_is_killed_after_two_graces() {
        let scratch = Scratch::new("stubborn");
        let tasks = scratch.tasks();
        let (sink, events) = collector();
        let task = tasks
            .start("stubborn", &args(&["stubborn"]), None, sink)
            .expect("起任务");
        wait_for_event(&events, "log");
        assert!(tasks.cancel("stubborn"));
        let started = Instant::now();
        let reply = task.wait();
        let elapsed = started.elapsed();
        assert!(elapsed >= FAST_GRACE * 2, "至少等满两个宽限期：{elapsed:?}");
        // 退出码 -1：被 SIGKILL 结束的进程没有退出码
        assert_eq!(reply.exit_code, reply::SIGNALLED_EXIT);
        assert_eq!(reply.error_info.as_deref(), Some("stubborn 就绪"));
        assert!(reply.cancelled);
    }

    /// 引擎还没跑起来就取消；重复的 ID 被拒；空的 ID 被拒
    #[test]
    fn early_cancel_duplicate_and_empty_ids() {
        let scratch = Scratch::new("early");
        let tasks = scratch.tasks();
        let (sink, _) = collector();
        let task = tasks
            .start("early", &args(&["spin"]), None, sink)
            .expect("起任务");
        assert!(tasks.cancel("early"));
        assert!(task.wait().cancelled);
        assert!(!tasks.cancel("early"));

        let (sink, _) = collector();
        let task = tasks
            .start("dup", &args(&["spin"]), None, sink)
            .expect("起任务");
        let (sink, _) = collector();
        assert_eq!(
            tasks
                .start("dup", &args(&["spin"]), None, sink)
                .unwrap_err(),
            "这个任务 ID 还在用: dup"
        );
        let (sink, _) = collector();
        assert_eq!(
            tasks.start("", &args(&["spin"]), None, sink).unwrap_err(),
            "任务 ID 不能是空的"
        );
        drop(task);
        assert_eq!(
            tasks.running_ids(),
            Vec::<String>::new(),
            "丢下的任务被撤掉"
        );
    }

    /// 引擎不在：起不了就说清楚是哪个路径
    #[test]
    fn missing_engine_is_reported() {
        let tasks = Tasks::with_engine("/nonexistent-zpack-probe/no-such-zpack");
        let (sink, _) = collector();
        let error = tasks.start("t1", &args(&["ok"]), None, sink).unwrap_err();
        assert!(
            error.starts_with("起不了引擎 /nonexistent-zpack-probe/no-such-zpack："),
            "{error}"
        );
    }

    /// 取消全部：在跑的都打上标记，等它们收尾
    #[test]
    fn cancel_all_marks_every_running_task() {
        let scratch = Scratch::new("all");
        let tasks = scratch.tasks();
        let (first_sink, first_events) = collector();
        let (second_sink, second_events) = collector();
        let first = tasks
            .start("first", &args(&["spin"]), None, first_sink)
            .expect("起任务");
        let second = tasks
            .start("second", &args(&["spin"]), None, second_sink)
            .expect("起任务");
        wait_for_event(&first_events, "progress");
        wait_for_event(&second_events, "progress");
        assert_eq!(
            tasks.running_ids(),
            vec!["first".to_owned(), "second".to_owned()]
        );
        assert_eq!(tasks.cancel_all(), 2);
        for task in [first, second] {
            assert!(task.wait().cancelled);
        }
        assert!(tasks.wait_until_idle(Duration::from_secs(1)));
    }

    /// 仓库构建出来的引擎：端到端用例拿它当被调方。环境变量 ZPACK_BIN 可以指到别处
    /// （相对路径按仓库根算——门禁脚本导出的就是这种写法）
    fn real_engine() -> Tasks {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let engine = match std::env::var_os("ZPACK_BIN") {
            Some(named) => repo_root.join(named),
            None => repo_root.join("target/debug").join(locate::ENGINE_NAME),
        };
        assert!(
            engine.is_file(),
            "先构建引擎（cargo build -p zpack）——端到端用例拿它当被调方：{}",
            engine.display()
        );
        Tasks::with_engine(engine)
    }

    /// 造一个大文件：随机字母数字（压缩要花时间），同一段重复铺满（造得快）
    fn write_big_file(path: &Path, bytes: usize) {
        const SEGMENT: usize = 4 << 20;
        const ALPHABET: &[u8; 62] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut segment = Vec::with_capacity(SEGMENT);
        for _ in 0..SEGMENT {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            segment.push(ALPHABET[(state % 62) as usize]);
        }
        let mut file = std::fs::File::create(path).expect("建文件");
        for _ in 0..bytes / SEGMENT {
            std::io::Write::write_all(&mut file, &segment).expect("写文件");
        }
    }

    /// 真引擎：列一个归档——第一件事是开始日志，信封里的 data 原样回到页面
    #[test]
    fn real_engine_lists_an_archive() {
        let scratch = Scratch::new("real");
        let tasks = real_engine();
        let source = scratch.0.join("a.txt");
        let archive = scratch.0.join("out.zip");
        std::fs::write(&source, "hello").expect("写文件");
        let (sink, _) = collector();
        let created = tasks
            .start(
                "make",
                &args(&[
                    "compress",
                    source.to_str().unwrap(),
                    "--output",
                    archive.to_str().unwrap(),
                ]),
                None,
                sink,
            )
            .expect("起任务")
            .wait();
        assert_eq!(created.exit_code, 0, "{created:?}");

        let (sink, events) = collector();
        let reply = tasks
            .start(
                "real",
                &args(&["list", archive.to_str().unwrap()]),
                None,
                sink,
            )
            .expect("起任务")
            .wait();
        let events = events_of(&events);
        assert!(
            matches!(&events[0], Event::Log { message, .. } if message == "zpack list 开始执行"),
            "第一件事是开始日志：{:?}",
            events[0]
        );
        assert!(matches!(&events.last(), Some(Event::Done(done)) if **done == reply));
        assert!(reply.is_ok());
        let data = data_json(&reply);
        assert_eq!(data["format"], "zip");
        assert_eq!(data["entry_count"], 1);
        assert_eq!(data["file_count"], 1);
    }

    /// 真引擎 + SIGTERM：压缩进行中取消，引擎自己删半成品、如实报取消
    #[test]
    fn real_engine_cancels_cooperatively() {
        let scratch = Scratch::new("real-cancel");
        let tasks = real_engine();
        let big = scratch.0.join("big.bin");
        /// 够压缩好几秒的量
        const BIG_BYTES: usize = 512 << 20;
        /// 归档文件落到盘上这么多，才算真的在写了
        const WRITTEN_BEFORE_CANCEL: u64 = 8 << 20;
        write_big_file(&big, BIG_BYTES);
        let archive = scratch.0.join("out.zip");
        let (sink, events) = collector();
        let task = tasks
            .start(
                "cancel",
                &args(&[
                    "compress",
                    big.to_str().unwrap(),
                    "--output",
                    archive.to_str().unwrap(),
                    "--level",
                    "9",
                ]),
                None,
                sink,
            )
            .expect("起任务");
        let deadline = Instant::now() + Duration::from_secs(60);
        while std::fs::metadata(&archive)
            .map(|metadata| metadata.len())
            .unwrap_or(0)
            < WRITTEN_BEFORE_CANCEL
        {
            assert!(Instant::now() < deadline, "等了一分钟归档还没开始写");
            assert!(
                !events_of(&events)
                    .iter()
                    .any(|event| kind_of(event) == "done"),
                "压缩在取消之前就跑完了——把这个测试里的大文件再调大些"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert!(tasks.cancel("cancel"));
        let started = Instant::now();
        let reply = task.wait();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "取消之后 {:?} 才退",
            started.elapsed()
        );
        assert_eq!(reply.exit_code, 1);
        assert_eq!(
            reply.error_info.as_deref(),
            Some("操作已被用户取消（半成品已清理）")
        );
        assert!(reply.cancelled);
        assert!(!archive.exists(), "半成品归档要删掉");
    }

    /// 方括号开头但不是时间戳的行原样是正文
    #[test]
    fn only_timestamps_are_split() {
        assert_eq!(
            split_timestamp("[2026-12-10 12:00:00] 正文"),
            (Some("2026-12-10 12:00:00"), "正文")
        );
        assert_eq!(split_timestamp("[警告] 正文"), (None, "[警告] 正文"));
        assert_eq!(split_timestamp("没有方括号"), (None, "没有方括号"));
        assert_eq!(
            split_timestamp("[2026/12/10 12:00:00] 正文"),
            (None, "[2026/12/10 12:00:00] 正文")
        );
    }
}
