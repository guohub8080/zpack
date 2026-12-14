//! 优雅取消：SIGINT / SIGTERM → 原子标记 → 工作线程与读流在检查点退出 →
//! `EngineError::Cancelled` → 门面转成「操作已被用户取消」。第二次信号由 CLI 入口直接强制退出
//! （在此之前先结束登记着的工具子进程——见 [`register_kill_on_exit`]）。

use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

/// 取消检查点抛给读流的错误文案（出口处按它还原成 `EngineError::Cancelled`）
pub const CANCEL_MESSAGE: &str = "操作已被用户取消";

/// 优雅取消标记
static CANCEL_REQUESTED: AtomicBool = AtomicBool::new(false);

/// 强制退出时要一并结束的子进程（媒体引擎正在跑的 ffmpeg / ffprobe），没有登记时是 0。
/// 只发给本进程的信号到不了子进程，本进程一走它就成了孤儿。信号处理器里要读它，所以是原子量
static KILL_ON_EXIT_PID: AtomicI32 = AtomicI32::new(0);

/// 登记强制退出时要结束的子进程；它跑完（或被结束）之后由登记方 [`release_kill_on_exit`]
pub fn register_kill_on_exit(pid: u32) {
    KILL_ON_EXIT_PID.store(pid as i32, Ordering::SeqCst);
}

/// 撤掉登记——只在这个 pid 还登记着的时候生效
pub fn release_kill_on_exit(pid: u32) {
    let _ = KILL_ON_EXIT_PID.compare_exchange(pid as i32, 0, Ordering::SeqCst, Ordering::SeqCst);
}

/// 当前登记着的子进程（0 = 没有）
pub fn kill_on_exit_pid() -> u32 {
    KILL_ON_EXIT_PID.load(Ordering::SeqCst).max(0) as u32
}

/// 强制退出之前调：结束登记着的子进程。只读原子量、调 kill——信号处理器里能用。
/// 这条路径不走清理，半成品会留下（归档家族留下的是写了一半的正式文件；媒体引擎先写临时文件，
/// 留下的是带临时名的那一个，正式路径没动）
#[cfg(unix)]
pub fn kill_registered_child() {
    let pid = KILL_ON_EXIT_PID.load(Ordering::SeqCst);
    if pid > 0 {
        // SAFETY: kill 是异步信号安全的系统调用；pid 是本进程自己起的子进程
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
    }
}

#[cfg(not(unix))]
pub fn kill_registered_child() {}

/// 请求取消（信号处理器调用）——工作线程在下一个检查点退出
pub fn request_cancel() {
    CANCEL_REQUESTED.store(true, Ordering::SeqCst);
}

/// 信号处理器的入口：第一次信号置取消标记（返回 false，引擎在检查点收尾）；
/// 已经在取消中又来一次信号则返回 true——调用方不必等清理，直接退出
pub fn on_cancel_signal() -> bool {
    CANCEL_REQUESTED.swap(true, Ordering::SeqCst)
}

/// 是否已请求取消
pub fn is_cancel_requested() -> bool {
    CANCEL_REQUESTED.load(Ordering::SeqCst)
}

/// 重置取消标记（同进程连跑多条命令时，下一条命令开跑前调用）
pub fn reset_cancel() {
    CANCEL_REQUESTED.store(false, Ordering::SeqCst);
}

/// 检查点错误：文案是标记，[`is_cancel_error`] 认它
pub fn checkpoint_error() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, CANCEL_MESSAGE)
}

/// 这个 io::Error 是否是取消检查点抛出的
pub fn is_cancel_error(io_err: &io::Error) -> bool {
    io_err.kind() == io::ErrorKind::Interrupted && io_err.to_string() == CANCEL_MESSAGE
}

/// 带取消检查点的读流：每次读之前看一眼取消标记（大条目解到一半也能及时停）
pub struct CancelAwareReader<'a, R: Read + ?Sized> {
    inner: &'a mut R,
}

impl<'a, R: Read + ?Sized> CancelAwareReader<'a, R> {
    pub fn new(inner: &'a mut R) -> Self {
        CancelAwareReader { inner }
    }
}

impl<R: Read + ?Sized> Read for CancelAwareReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if is_cancel_requested() {
            return Err(checkpoint_error());
        }
        self.inner.read(buf)
    }
}

/// 校验用的一次读多少
const DRAIN_BUFFER_BYTES: usize = 64 * 1024;

/// 校验用的「读到尾」：把一条读流解到 EOF，内容丢掉，内存有界；返回读过的字节数。
/// 不用 `io::copy`：它对 `Interrupted` 类的错误一律重试，而取消检查点抛的正是这一类——取消之后
/// 它只会原地空转，一次 Ctrl-C 停不下来（第二次信号才强制退出）。真被信号打断的读照旧重试
pub fn drain(reader: &mut impl Read) -> io::Result<u64> {
    let mut buffer = vec![0u8; DRAIN_BUFFER_BYTES];
    let mut drained: u64 = 0;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(drained),
            Ok(read_len) => drained += read_len as u64,
            Err(cancel_err) if is_cancel_error(&cancel_err) => return Err(cancel_err),
            Err(interrupted) if interrupted.kind() == io::ErrorKind::Interrupted => {}
            Err(read_err) => return Err(read_err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 检查点错误能被认出来；取消后读流立刻报错
    #[test]
    fn checkpoint_error_is_recognizable() {
        reset_cancel();
        let mut plain = "payload".as_bytes();
        let mut reader = CancelAwareReader::new(&mut plain);
        let mut probe = [0u8; 4];
        assert_eq!(reader.read(&mut probe).unwrap(), 4);

        request_cancel();
        let read_err = reader.read(&mut probe).err().unwrap();
        assert!(is_cancel_error(&read_err));
        assert!(!is_cancel_error(&io::Error::from(
            io::ErrorKind::Interrupted
        )));
        reset_cancel();
    }

    /// 校验用的读到尾：读到多少记多少；取消检查点的错误读一次就原样返回（`io::copy` 会对它
    /// 原地重试）；真被信号打断的读重试到读完
    #[test]
    fn drain_stops_at_the_cancel_checkpoint() {
        /// 前几次读各回一样东西，回完给 EOF
        struct Scripted {
            steps: Vec<Result<usize, io::Error>>,
            reads: usize,
        }
        impl Read for Scripted {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.reads += 1;
                match self.steps.pop() {
                    Some(Ok(count)) => Ok(count.min(buf.len())),
                    Some(Err(error)) => Err(error),
                    None => Ok(0),
                }
            }
        }

        let mut plain = "payload".as_bytes();
        assert_eq!(drain(&mut plain).unwrap(), 7);

        let mut cancelled = Scripted {
            steps: (0..3).map(|_| Err(checkpoint_error())).collect(),
            reads: 0,
        };
        let read_err = drain(&mut cancelled).unwrap_err();
        assert!(is_cancel_error(&read_err));
        assert_eq!(cancelled.reads, 1, "取消之后不再读");

        let interrupted = io::Error::new(io::ErrorKind::Interrupted, "syscall interrupted");
        let mut signalled = Scripted {
            steps: vec![Ok(5), Err(interrupted)],
            reads: 0,
        };
        assert_eq!(drain(&mut signalled).unwrap(), 5);
        assert_eq!(signalled.reads, 3, "被信号打断的那一次之后接着读");
    }

    /// 强制退出时结束的子进程：登记、撤登记只认自己的 pid
    #[test]
    fn kill_on_exit_registry_is_per_pid() {
        register_kill_on_exit(4242);
        assert_eq!(kill_on_exit_pid(), 4242);
        release_kill_on_exit(1111);
        assert_eq!(kill_on_exit_pid(), 4242, "别的 pid 撤不掉这次登记");
        release_kill_on_exit(4242);
        assert_eq!(kill_on_exit_pid(), 0);
    }
}
