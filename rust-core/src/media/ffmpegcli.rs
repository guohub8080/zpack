//! 官方 FFmpeg 的进程内直调：`zpack ffmpeg` 透传与内部命令 `__ffmpeg` / `__ffprobe` 的实现。
//! 不是 Go——两份对象库由 Rust 直接链接，配置在 `build.rs`。
//!
//! 对象库 = `build_cli/mac/ffmpeg_static.sh` 产出的 `internal/ffmpegcli/libs/libzpack_ffmpeg_cli.a`
//! 与 `libzpack_ffprobe_cli.a`（fftools 的 main 改名：`zpack_ffmpeg_cli_main` / `zpack_ffprobe_cli_main`），
//! 依赖的静态 libav 家族与编码器在产线前缀里。库不在时对应的 `cfg` 不发，命令报「需完整版」。
//! ffprobe 那一份是自成一套的私有副本（它引用到的 fftools 对象各编一份、外部符号全加前缀）——
//! 两个工具各有一份 program_name 之类的全局量，同名定义同进一个二进制时链接器只警告，原因见
//! `build_cli/mac/ffprobe_static.sh` 头注。
//!
//! **一个进程只能调一次**（2026-12-10 实测，n8.1.2；n9.0 的上游源码同样的写法，未实跑）：
//! - ffmpeg 的清理函数释放 output_files / input_files / filtergraphs / decoders 这几个全局数组，但不把计数
//!   归零——真转码之后再调一次（哪怕只是 `-version`），清理里 `of_free(&output_files[i])` 解引用空指针；
//! - ffprobe 的 do_show_* 是静态全局量——第二次调用会带上第一次的 `-show_entries` 选项。
//!
//! 所以：`zpack ffmpeg` 透传调完进程即退；引擎里要多次调用（探测 + 转码）的场合走 [`super::toolprocess`]，
//! 每次调用起一个子进程、在子进程里调这里。`-version` / `-h` 这类不建任何输出的调用重复调是安全的。
//!
//! 语义注记：n8 / n9 的两个 main 正常路径都是 `return`（不是无限 `exit`），调完进程还活着——所以能接着
//! 打印 zpack 的 JSON 信封。stdio 全是 ffmpeg 原生语义。零文件释放、零缓存目录。
//!
//! 为什么不手写 libav 的 FFI：媒体家族要的 demux / 解码 / 滤镜 / 编码 / mux，ffmpeg CLI 自己就是最成熟的
//! 编排（线程、滤镜图、像素格式协商都是它管）；流信息有 ffprobe 的 JSON 这个官方机器接口。手写 FFI 得逐个
//! 对结构体布局（AVFrame / AVCodecContext 上百个字段），错一个就是内存破坏——不值得。

use std::ffi::CString;

/// 这个平台没有对应静态库时的对外文案
pub fn needs_full_build_text(tool_name: &str) -> String {
    format!("zpack {tool_name} 需完整版（本平台的 ffmpeg 静态产线尚未接入）")
}

/// 内置的两个命令行工具
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Ffmpeg,
    Ffprobe,
}

impl Tool {
    /// 它的对象库在不在
    pub fn available(self) -> bool {
        match self {
            Tool::Ffmpeg => cfg!(has_ffmpeg_cli),
            Tool::Ffprobe => cfg!(has_ffprobe_cli),
        }
    }

    /// 工具名，也是 main 的 argv[0]（报错与用法文本里引用的程序名）
    pub fn name(self) -> &'static str {
        match self {
            Tool::Ffmpeg => "ffmpeg",
            Tool::Ffprobe => "ffprobe",
        }
    }

    /// 内部命令名：`zpack __ffmpeg …` / `zpack __ffprobe …`——引擎给工具起子进程时用，
    /// 不进命令目录（帮助里没有）
    pub fn internal_command(self) -> &'static str {
        match self {
            Tool::Ffmpeg => "__ffmpeg",
            Tool::Ffprobe => "__ffprobe",
        }
    }

    /// 从内部命令名认工具
    pub fn from_internal_command(command_name: &str) -> Option<Self> {
        match command_name {
            "__ffmpeg" => Some(Tool::Ffmpeg),
            "__ffprobe" => Some(Tool::Ffprobe),
            _ => None,
        }
    }
}

/// ffmpeg CLI 的对象库在不在
pub fn ffmpeg_available() -> bool {
    Tool::Ffmpeg.available()
}

/// 进程内直调一次：stdio 原样，返回退出码。对象库不在时返回 None（调用方报「需完整版」）
pub fn run_once(tool: Tool, args: &[CString]) -> Option<i32> {
    tool.available().then(|| engine::run_once(tool, args))
}

#[cfg(any(has_ffmpeg_cli, has_ffprobe_cli))]
mod engine {
    use std::ffi::{CStr, CString, c_char, c_int, c_void};

    use super::Tool;

    /// libavutil 的 AV_LOG_INFO：新进程里日志级别的初值
    const AV_LOG_INFO: c_int = 32;

    /// 两个 main 的 argv[0]（报错与用法文本里引用的程序名）
    const FFMPEG_NAME: &CStr = c"ffmpeg";
    const FFPROBE_NAME: &CStr = c"ffprobe";

    /// libavutil 日志回调的类型（只按地址传递；调用它的是 C）
    type LogCallback = unsafe extern "C" fn(*mut c_void, c_int, *const c_char, *mut c_void);

    /// CLI 的 main：类型与两个改名后的 C 函数
    type CliMain = unsafe extern "C" fn(c_int, *const *mut c_char) -> c_int;

    unsafe extern "C" {
        /// C 运行时的 stdout（libc crate 在 apple 目标上不导出它；符号名带前导下划线）
        #[cfg_attr(target_os = "macos", link_name = "__stdoutp")]
        static mut stdout: *mut libc::FILE;

        /// libavutil 的日志回调（默认是 av_log_default_callback，写 stderr）
        fn av_log_set_callback(callback: LogCallback);

        fn av_log_set_level(level: c_int);

        fn av_log_set_flags(flags: c_int);

        /// 只把它的地址交回给 `av_log_set_callback`，不在 Rust 侧调用——第四个参数是 va_list，这里只是占位
        #[link_name = "av_log_default_callback"]
        fn av_log_default_callback(
            context: *mut c_void,
            level: c_int,
            format: *const c_char,
            arguments: *mut c_void,
        );
    }

    #[cfg(has_ffmpeg_cli)]
    unsafe extern "C" {
        /// ffmpeg 的 main 改名而来
        #[link_name = "zpack_ffmpeg_cli_main"]
        fn zpack_ffmpeg_cli_main(argc: c_int, argv: *const *mut c_char) -> c_int;
    }

    #[cfg(has_ffprobe_cli)]
    unsafe extern "C" {
        /// ffprobe 的 main 改名而来
        #[link_name = "zpack_ffprobe_cli_main"]
        fn zpack_ffprobe_cli_main(argc: c_int, argv: *const *mut c_char) -> c_int;
    }

    /// 进程内直调一次（对象库在不在由调用方先查）：先把 libavutil 的日志全局量复位到新进程的初值，
    /// 调完把 C stdio 的缓冲刷出去（Rust 退出时不替 C 刷）
    pub fn run_once(tool: Tool, args: &[CString]) -> i32 {
        reset_log_state();
        // SAFETY: 调用期间 argv 的各个字符串都活着
        let exit_code = unsafe {
            match tool {
                #[cfg(has_ffmpeg_cli)]
                Tool::Ffmpeg => call_main(zpack_ffmpeg_cli_main, FFMPEG_NAME, args),
                #[cfg(not(has_ffmpeg_cli))]
                Tool::Ffmpeg => 1,
                #[cfg(has_ffprobe_cli)]
                Tool::Ffprobe => call_main(zpack_ffprobe_cli_main, FFPROBE_NAME, args),
                #[cfg(not(has_ffprobe_cli))]
                Tool::Ffprobe => 1,
            }
        };
        unsafe {
            libc::fflush(std::ptr::null_mut());
        }
        exit_code
    }

    /// libavutil 的日志回调 / 级别 / 标志是进程级的全局量：`-version`、`-h` 会把回调换成只写 stdout 的
    /// log_callback_help 且不还原。复位到新进程的初值（默认回调 / INFO / 无标志）
    fn reset_log_state() {
        // SAFETY: 三个函数只写 libavutil 自己的全局量；av_log_default_callback 只取地址
        unsafe {
            av_log_set_callback(av_log_default_callback);
            av_log_set_level(AV_LOG_INFO);
            av_log_set_flags(0);
        }
    }

    /// 调 C main：stdout 钉成行缓冲（管道 / 重定向下 C stdio 不 flush 的防御），
    /// argv[0] = 程序名（报错与用法文本里引用它），实参从 argv[1] 起，末位 NULL
    unsafe fn call_main(main: CliMain, program_name: &'static CStr, args: &[CString]) -> i32 {
        let mut argv: Vec<*mut c_char> = Vec::with_capacity(args.len() + 2);
        argv.push(program_name.as_ptr() as *mut c_char);
        argv.extend(args.iter().map(|arg| arg.as_ptr() as *mut c_char));
        argv.push(std::ptr::null_mut());
        unsafe {
            libc::setvbuf(stdout, std::ptr::null_mut(), libc::_IOLBF, 0);
            main(args.len() as c_int + 1, argv.as_ptr())
        }
    }
}

#[cfg(not(any(has_ffmpeg_cli, has_ffprobe_cli)))]
mod engine {
    use std::ffi::CString;

    use super::Tool;

    /// 桩：调用方以 `Tool::available()` 先行拦截，这里给个失败码兜底
    pub fn run_once(_tool: Tool, _args: &[CString]) -> i32 {
        1
    }
}

#[cfg(all(test, any(has_ffmpeg_cli, has_ffprobe_cli)))]
mod tests {
    use super::*;

    /// 内部命令名与工具一一对应
    #[test]
    fn internal_commands_map_to_tools() {
        for tool in [Tool::Ffmpeg, Tool::Ffprobe] {
            assert_eq!(
                Tool::from_internal_command(tool.internal_command()),
                Some(tool)
            );
        }
        assert_eq!(Tool::from_internal_command("ffmpeg"), None);
        assert_eq!(Tool::from_internal_command("__ffprob"), None);
    }
}
