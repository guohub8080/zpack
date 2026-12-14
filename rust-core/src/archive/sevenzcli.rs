//! 官方 7-Zip C++ 引擎的进程内直调（写入侧）：`internal/sevenzipcli/cli_cgo.go` 的移植。
//!
//! 静态库 = `build_cli/mac/sevenzip_static.sh` 产出的 `internal/sevenzipcli/libs/libzpack_7zcli.a`
//! （7-Zip 25.01 Alone2 bundle 的 main 改名后 `ld -r` 合并的单一对象），链接配置由 `build.rs`
//! 按库文件在不在发出 `has_sevenz_cli`。库不在（Windows / Linux 产线待铺）时这一层不可用：
//! 开发期整条转给 Go，产物里报「需完整版」。
//!
//! 语义注记：7z 的 main 正常返回退出码（不 exit），stdio 由本层接管（`-bso0` 下 stdout 恒空）。
//! 压缩率与功能一律以 7z.exe 为准——这是「全量接入官方 C」的定案，不用 Rust 库的写入器。

/// 这个平台没有 7z 静态库时的对外文案
pub const NEEDS_FULL_BUILD_TEXT: &str = "zpack 7z 写入需完整版（本平台的 7z 静态产线尚未接入）";

/// 这一层可用吗（静态库在）
pub fn available() -> bool {
    cfg!(has_sevenz_cli)
}

#[cfg(has_sevenz_cli)]
mod engine {
    use std::ffi::{CString, c_char, c_int};
    use std::os::unix::io::RawFd;

    unsafe extern "C" {
        /// C 运行时的 stdout（libc crate 在 apple 目标上不导出它；符号名带前导下划线）
        #[cfg_attr(target_os = "macos", link_name = "__stdoutp")]
        static mut stdout: *mut libc::FILE;
    }

    /// 捕获时单行的长度上限（Go 的 scanner 缓冲上限同值）；超长的一行到这就截断先交
    const MAX_LINE_BYTES: usize = 1024 * 1024;

    /// 读管道的缓冲（字节）
    const READ_BUFFER_BYTES: usize = 64 * 1024;

    unsafe extern "C" {
        /// 7-Zip 的 main 改名而来
        #[link_name = "zpack_7z_main"]
        fn zpack_7z_main(argc: c_int, argv: *const *mut c_char) -> c_int;
    }

    /// 进程内执行 7z CLI main，返回退出码
    /// （0=成功 1=警告 2=致命错误 7=命令行错误 8=内存不足 255=用户中断）
    pub fn run(args: &[CString]) -> i32 {
        // 管道 / 重定向下 C stdio 不 flush 的防御：stdout 钉行缓冲
        unsafe {
            libc::setvbuf(stdout, std::ptr::null_mut(), libc::_IOLBF, 0);
        }
        // C argv 惯例：argv[0] = 程序名，实参从 argv[1] 起，末位 NULL
        let program_name = CString::new("7z").expect("程序名不含 NUL");
        let mut argv: Vec<*mut c_char> = Vec::with_capacity(args.len() + 2);
        argv.push(program_name.as_ptr() as *mut c_char);
        argv.extend(args.iter().map(|arg| arg.as_ptr() as *mut c_char));
        argv.push(std::ptr::null_mut());
        unsafe { zpack_7z_main((args.len() + 1) as c_int, argv.as_ptr()) }
    }

    /// 执行期间临时接管 fd 2：7z 的输出全部经管道捕获（逐行记录 + 实时回放到真 stderr——
    /// 终端与 GUI 子进程 stderr 均不失明），返回退出码与捕获的全部行。
    /// 同窗口内本进程其他 stderr 写入（进度条等）也走同一管道被忠实转发
    pub fn run_captured(args: &[CString]) -> (i32, Vec<String>) {
        let mut pipe_fds: [c_int; 2] = [0; 2];
        if unsafe { libc::pipe(pipe_fds.as_mut_ptr()) } != 0 {
            return (run(args), Vec::new());
        }
        let saved_stderr = unsafe { libc::dup(libc::STDERR_FILENO) };
        if saved_stderr < 0 {
            unsafe {
                libc::close(pipe_fds[0]);
                libc::close(pipe_fds[1]);
            }
            return (run(args), Vec::new());
        }
        let (read_fd, write_fd) = (pipe_fds[0], pipe_fds[1]);
        let forwarder = std::thread::spawn(move || forward_lines(read_fd, saved_stderr));
        unsafe {
            libc::dup2(write_fd, libc::STDERR_FILENO);
        }
        let exit_code = run(args);
        // 先恢复 fd 2 再关写端：读线程随 EOF 收尾
        unsafe {
            libc::dup2(saved_stderr, libc::STDERR_FILENO);
            libc::close(write_fd);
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
            let read_len = unsafe { libc::read(read_fd, buffer.as_mut_ptr().cast(), buffer.len()) };
            if read_len < 0 {
                let errno = std::io::Error::last_os_error().raw_os_error();
                if errno == Some(libc::EINTR) {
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
            libc::close(read_fd);
            libc::close(forward_fd);
        }
        captured
    }

    /// 交出一行：转发到真 stderr（补上换行）并记录
    fn emit_line(pending: &mut Vec<u8>, forward_fd: RawFd, captured: &mut Vec<String>) {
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
    fn write_all_fd(fd: RawFd, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let written = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
            if written < 0 {
                let errno = std::io::Error::last_os_error().raw_os_error();
                if errno == Some(libc::EINTR) {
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
