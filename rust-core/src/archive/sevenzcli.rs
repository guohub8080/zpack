//! 官方 7-Zip C++ 引擎的进程内直调（写入侧）：`internal/sevenzipcli/cli_cgo.go` 的移植。
//!
//! 静态库是各平台产线铸的同一份 7-Zip 25.01 Alone2 bundle：mac = `build_cli/mac/sevenzip_static.sh` 的
//! `libzpack_7zcli.a`（main 改名后 `ld -r` 合并的单一对象）；Windows = `build_cli/windows/sevenzip_static.sh` 的
//! `zpack_7zcli.lib`（MSVC /MD，入口 `ZpackEntry.cpp` 的 `zpack_7z_main`，接 UTF-8 参数）。链接配置由
//! `build.rs` 按库文件在不在发出 `has_sevenz_cli`。库不在（Linux 产线待铺）时这一层不可用：
//! 产物里报「需完整版」。
//!
//! 语义注记：7z 的 main 正常返回退出码（不 exit），stdio 由本层接管（`-bso0` 下 stdout 恒空）。
//! 压缩率与功能一律以 7z.exe 为准——这是「全量接入官方 C」的定案，不用 Rust 库的写入器。

/// 这个平台没有 7z 静态库时的对外文案
pub const NEEDS_FULL_BUILD_TEXT: &str = "zpack 7z 写入需完整版（本平台的 7z 静态产线尚未接入）";

/// 这一层可用吗（静态库在）
pub fn available() -> bool {
    cfg!(has_sevenz_cli)
}

#[cfg(all(has_sevenz_cli, unix))]
mod fd {
    //! Unix：libc 的管道 / 重定向小件
    pub use std::os::unix::io::RawFd;

    /// 标准错误的 fd 号
    pub const STDERR_FD: RawFd = libc::STDERR_FILENO;

    unsafe extern "C" {
        /// C 运行时的 stdout（libc crate 在 apple 目标上不导出它；符号名带前导下划线）
        #[cfg_attr(target_os = "macos", link_name = "__stdoutp")]
        static mut stdout: *mut libc::FILE;
    }

    /// 建一对管道：成功 =（读端，写端）
    pub unsafe fn pipe() -> Option<(RawFd, RawFd)> {
        let mut pipe_fds: [RawFd; 2] = [0; 2];
        if unsafe { libc::pipe(pipe_fds.as_mut_ptr()) } != 0 {
            return None;
        }
        Some((pipe_fds[0], pipe_fds[1]))
    }

    /// 复制一个 fd：失败 = None
    pub unsafe fn dup(source_fd: RawFd) -> Option<RawFd> {
        match unsafe { libc::dup(source_fd) } {
            copied_fd if copied_fd >= 0 => Some(copied_fd),
            _ => None,
        }
    }

    /// 让 `target_fd` 指向 `source_fd` 同一个目的地
    pub unsafe fn redirect(source_fd: RawFd, target_fd: RawFd) {
        unsafe { libc::dup2(source_fd, target_fd) };
    }

    pub unsafe fn close(target_fd: RawFd) {
        unsafe { libc::close(target_fd) };
    }

    /// 读一段：字节数，0 = 对端关闭，负数 = 出错
    pub unsafe fn read(source_fd: RawFd, buffer: &mut [u8]) -> isize {
        unsafe { libc::read(source_fd, buffer.as_mut_ptr().cast(), buffer.len()) }
    }

    /// 写一段：写出的字节数，负数 = 出错
    pub unsafe fn write(target_fd: RawFd, bytes: &[u8]) -> isize {
        unsafe { libc::write(target_fd, bytes.as_ptr().cast(), bytes.len()) }
    }

    /// 刚才的读 / 写失败是不是被信号打断（该重试）
    pub fn was_interrupted() -> bool {
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR)
    }

    /// 管道 / 重定向下 C stdio 不 flush 的防御：stdout 钉行缓冲
    pub unsafe fn pin_stdout_line_buffered() {
        unsafe { libc::setvbuf(stdout, std::ptr::null_mut(), libc::_IOLBF, 0) };
    }

    /// 刷空 C stdio 缓冲，避免接管恢复前 stderr 里残留未写出的字节
    pub unsafe fn flush_stdio() {
        unsafe { libc::fflush(std::ptr::null_mut()) };
    }
}

#[cfg(all(has_sevenz_cli, windows))]
mod fd {
    //! Windows 走 UCRT：7z 对象是 /MD 编的，它的 stdout / stderr（FILE*）落在同一个 ucrtbase 的 fd 表上，
    //! 接管 fd 2 就接到它的输出（_dup2 换掉的就是这张表里的项；与 Rust 同一套动态 CRT）
    use std::ffi::{c_int, c_uint, c_void};

    /// UCRT 的 fd 句柄
    pub type RawFd = c_int;

    /// 标准错误的 fd 号（UCRT 约定）
    pub const STDERR_FD: RawFd = 2;

    /// UCRT 的 _O_BINARY（libc crate 没导出）：管道按字节走，不做 CRLF 翻译
    const BINARY_MODE: c_int = 0x8000;

    // 这些都在 ucrtbase 里（Rust 自己链的动态 UCRT），不用另加链接指令
    unsafe extern "C" {
        fn _pipe(fds: *mut RawFd, size: c_uint, mode: c_int) -> c_int;
        fn _dup(source_fd: RawFd) -> RawFd;
        fn _dup2(source_fd: RawFd, target_fd: RawFd) -> c_int;
        fn _close(target_fd: RawFd) -> c_int;
        fn _read(source_fd: RawFd, buffer: *mut c_void, count: c_uint) -> c_int;
        fn _write(target_fd: RawFd, bytes: *const c_void, count: c_uint) -> c_int;
        fn fflush(stream: *mut c_void) -> c_int;
    }

    /// 建一对管道：成功 =（读端，写端）。带 _O_NOINHERIT——子进程不继承，免得写端被别处攥着不关、
    /// 读线程等不到 EOF
    pub unsafe fn pipe() -> Option<(RawFd, RawFd)> {
        let mut pipe_fds: [RawFd; 2] = [0; 2];
        if unsafe { _pipe(pipe_fds.as_mut_ptr(), 0, BINARY_MODE | libc::O_NOINHERIT) } != 0 {
            return None;
        }
        Some((pipe_fds[0], pipe_fds[1]))
    }

    /// 复制一个 fd：失败 = None
    pub unsafe fn dup(source_fd: RawFd) -> Option<RawFd> {
        match unsafe { _dup(source_fd) } {
            copied_fd if copied_fd >= 0 => Some(copied_fd),
            _ => None,
        }
    }

    /// 让 `target_fd` 指向 `source_fd` 同一个目的地
    pub unsafe fn redirect(source_fd: RawFd, target_fd: RawFd) {
        unsafe { _dup2(source_fd, target_fd) };
    }

    pub unsafe fn close(target_fd: RawFd) {
        unsafe { _close(target_fd) };
    }

    /// 读一段：字节数，0 = 对端关闭，负数 = 出错
    pub unsafe fn read(source_fd: RawFd, buffer: &mut [u8]) -> isize {
        unsafe { _read(source_fd, buffer.as_mut_ptr().cast(), buffer.len() as c_uint) as isize }
    }

    /// 写一段：写出的字节数，负数 = 出错
    pub unsafe fn write(target_fd: RawFd, bytes: &[u8]) -> isize {
        unsafe { _write(target_fd, bytes.as_ptr().cast(), bytes.len() as c_uint) as isize }
    }

    /// 刚才的读 / 写失败是不是被信号打断：Windows 上没有这回事
    pub fn was_interrupted() -> bool {
        false
    }

    /// 管道 / 重定向下 C stdio 不 flush 的防御（Unix 侧把 stdout 钉行缓冲）。Windows 上不调：
    /// UCRT 的 `setvbuf(..., _IOLBF, 0)` 对 size=0 会触发参数校验 fastfail（0xc0000409）；
    /// `-bso0` 下 7z 本就不往 stdout 写，不需要这道防御
    pub unsafe fn pin_stdout_line_buffered() {}

    /// 刷空 C stdio 缓冲，避免接管恢复前 stderr 里残留未写出的字节
    pub unsafe fn flush_stdio() {
        unsafe { fflush(std::ptr::null_mut()) };
    }
}

#[cfg(has_sevenz_cli)]
mod engine {
    use std::ffi::{CString, c_char, c_int};

    use super::fd::{self, RawFd};

    /// 捕获时单行的长度上限（Go 的 scanner 缓冲上限同值）；超长的一行到这就截断先交
    const MAX_LINE_BYTES: usize = 1024 * 1024;

    /// 读管道的缓冲（字节）
    const READ_BUFFER_BYTES: usize = 64 * 1024;

    unsafe extern "C" {
        /// 7-Zip 的 main 改名而来（mac：MainAr.cpp 的 main 直接改名；Windows：ZpackEntry.cpp 的 UTF-8 入口）
        #[link_name = "zpack_7z_main"]
        fn zpack_7z_main(argc: c_int, argv: *const *const c_char) -> c_int;
    }

    /// 进程内执行 7z CLI main，返回退出码
    /// （0=成功 1=警告 2=致命错误 7=命令行错误 8=内存不足 255=用户中断）
    pub fn run(args: &[CString]) -> i32 {
        unsafe { fd::pin_stdout_line_buffered() };
        // C argv 惯例：argv[0] = 程序名，实参从 argv[1] 起，末位 NULL
        let program_name = CString::new("7z").expect("程序名不含 NUL");
        let mut argv: Vec<*const c_char> = Vec::with_capacity(args.len() + 2);
        argv.push(program_name.as_ptr());
        argv.extend(args.iter().map(|arg| arg.as_ptr()));
        argv.push(std::ptr::null());
        unsafe { zpack_7z_main((args.len() + 1) as c_int, argv.as_ptr()) }
    }

    /// 执行期间临时接管 fd 2：7z 的输出全部经管道捕获（逐行记录 + 实时回放到真 stderr——
    /// 终端与 GUI 子进程 stderr 均不失明），返回退出码与捕获的全部行。
    /// 同窗口内本进程其他 stderr 写入（进度条等）也走同一管道被忠实转发
    pub fn run_captured(args: &[CString]) -> (i32, Vec<String>) {
        let Some((read_fd, write_fd)) = (unsafe { fd::pipe() }) else {
            return (run(args), Vec::new());
        };
        let Some(saved_stderr) = (unsafe { fd::dup(fd::STDERR_FD) }) else {
            unsafe {
                fd::close(read_fd);
                fd::close(write_fd);
            }
            return (run(args), Vec::new());
        };
        let forwarder = std::thread::spawn(move || forward_lines(read_fd, saved_stderr));
        unsafe { fd::redirect(write_fd, fd::STDERR_FD) };
        let exit_code = run(args);
        // 先刷 C stdio 缓冲、再恢复 fd 2、最后关写端：读线程随 EOF 收尾
        unsafe {
            fd::flush_stdio();
            fd::redirect(saved_stderr, fd::STDERR_FD);
            fd::close(write_fd);
        }
        let captured = forwarder.join().unwrap_or_default();
        (exit_code, captured)
    }

    /// 读线程：把管道里的内容逐行转发到接管前的 fd（直写旧 fd——此刻 fd 2 指向管道，经它会成环），
    /// 同时把行收集起来；EOF 后关掉两端并交回
    fn forward_lines(read_fd: RawFd, forward_fd: RawFd) -> Vec<String> {
        let mut captured = Vec::new();
        let mut pending: Vec<u8> = Vec::new();
        let mut buffer = [0u8; READ_BUFFER_BYTES];
        loop {
            let read_len = unsafe { fd::read(read_fd, &mut buffer) };
            if read_len < 0 {
                if fd::was_interrupted() {
                    continue;
                }
                break;
            }
            if read_len == 0 {
                break;
            }
            for &line_byte in &buffer[..read_len as usize] {
                if line_byte == b'\n' {
                    emit_line(&mut pending, forward_fd, &mut captured);
                } else {
                    pending.push(line_byte);
                    if pending.len() >= MAX_LINE_BYTES {
                        emit_line(&mut pending, forward_fd, &mut captured);
                    }
                }
            }
        }
        // 末尾没有换行的残行
        emit_line(&mut pending, forward_fd, &mut captured);
        unsafe {
            fd::close(read_fd);
            fd::close(forward_fd);
        }
        captured
    }

    /// 交出一行：转发到真 stderr（补上换行）并记录
    fn emit_line(pending: &mut Vec<u8>, forward_fd: RawFd, captured: &mut Vec<String>) {
        // Windows 的 C stdio 是文本模式：换行写进管道是 \r\n——行尾的 \r 是翻译出来的，不是内容
        if cfg!(windows) && pending.last() == Some(&b'\r') {
            pending.pop();
        }
        if pending.is_empty() {
            return;
        }
        let line = String::from_utf8_lossy(pending).into_owned();
        pending.clear();
        let mut forwarded = line.clone().into_bytes();
        forwarded.push(b'\n');
        write_all_fd(forward_fd, &forwarded);
        captured.push(line);
    }

    /// 裸 fd 上写尽一段（处理短写与被信号打断）
    fn write_all_fd(target_fd: RawFd, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let written = unsafe { fd::write(target_fd, bytes) };
            if written < 0 {
                if fd::was_interrupted() {
                    continue;
                }
                return; // 真 stderr 写不了（已被关闭 / 重定向到坏处）：日志本就可丢
            }
            bytes = &bytes[written as usize..];
        }
    }
}

#[cfg(has_sevenz_cli)]
pub use engine::{run, run_captured};

#[cfg(not(has_sevenz_cli))]
mod unavailable {
    use std::ffi::CString;

    /// 桩：调用方以 `available()` 先行拦截，这里给个致命错误码兜底
    pub fn run(_args: &[CString]) -> i32 {
        2
    }

    /// 桩：同 `run` 语义（不可达路径）
    pub fn run_captured(_args: &[CString]) -> (i32, Vec<String>) {
        (2, Vec::new())
    }
}

#[cfg(not(has_sevenz_cli))]
pub use unavailable::{run, run_captured};
