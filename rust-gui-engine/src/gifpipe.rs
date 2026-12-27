//! 流式 RGBA 原始帧 → `zpack ffmpeg` 双遍最优调色板（`palettegen` + `paletteuse`）GIF 编码管道。
//!
//! 前端在固定像素尺寸的 Canvas 上按关键帧和系统字体描边逐帧光栅化后，分批写入本管道的 `stdin`：
//! - 全程零临时序列图落盘，内存占用恒定（仅当前批次几帧 RGBA 缓冲 + FFmpeg 内部滤镜帧）；
//! - 取消或异常中断时立即强杀引擎子进程并清理未写完的半成品 `.gif`。

use std::io::{BufWriter, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use serde::Serialize;

use crate::engine::{Tasks, inject_dev_ffmpeg_env, locate};
use crate::paths::remove_partial_task_outputs;

/// 等待 stderr 读取线程收尾的超时上限
const STDERR_JOIN_TIMEOUT: Duration = Duration::from_secs(3);

/// 完成编码后的产物报告
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GifEncodeFinishReport {
    pub output_path: String,
    pub size_bytes: u64,
}

/// 单个正在流式写入 RGBA 帧的 GIF 编码子进程会话
pub struct GifEncodeSession {
    child: Child,
    stdin_writer: Option<BufWriter<ChildStdin>>,
    stderr_rx: Receiver<String>,
    output_path: PathBuf,
    frame_byte_len: usize,
    frames_written: u32,
}

impl GifEncodeSession {
    /// 启动一条等待接收 `width × height` RGBA 帧流的 `zpack ffmpeg` 子进程
    pub fn start(
        tasks: &Tasks,
        width: u32,
        height: u32,
        fps: f64,
        max_colors: u32,
        transparent_bg: bool,
        output_path: PathBuf,
    ) -> Result<Self, String> {
        if !(16..=2160).contains(&width) || !(16..=2160).contains(&height) {
            return Err(format!("GIF 画布尺寸超出合理范围（16..2160）：{width}×{height}"));
        }
        if !fps.is_finite() || !(1.0..=60.0).contains(&fps) {
            return Err(format!("GIF 帧率需在 1..60 fps 之间，收到：{fps}"));
        }
        let palette_colors = max_colors.clamp(4, 256);

        let engine = tasks
            .engine_path()
            .or_else(|| locate::locate().ok())
            .ok_or_else(|| "未找到 zpack 引擎二进制".to_owned())?;

        if let Some(parent) = output_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("创建输出目录失败（{}）：{err}", parent.display()))?;
        }

        let reserve_transparent = if transparent_bg { 1 } else { 0 };
        let stats_mode = if transparent_bg || palette_colors < 256 {
            "full"
        } else {
            "diff"
        };
        let vf_graph = if transparent_bg {
            format!(
                "split[s0][s1];[s0]palettegen=max_colors={palette_colors}:reserve_transparent={reserve_transparent}:stats_mode={stats_mode}[p];[s1][p]paletteuse=dither=sierra2_4a:alpha_threshold=128"
            )
        } else {
            format!(
                "split[s0][s1];[s0]palettegen=max_colors={palette_colors}:reserve_transparent=0:stats_mode={stats_mode}[p];[s1][p]paletteuse=dither=sierra2_4a:diff_mode=rectangle"
            )
        };

        let mut command = Command::new(&engine);
        command
            .args([
                "ffmpeg",
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-s",
                &format!("{width}x{height}"),
                "-r",
                &format!("{fps:.3}"),
                "-i",
                "pipe:0",
                "-vf",
                &vf_graph,
                "-loop",
                "0",
            ])
            .arg(&output_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        inject_dev_ffmpeg_env(&mut command, &engine);

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            /// 不弹出控制台黑窗
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = command
            .spawn()
            .map_err(|err| format!("启动 GIF 编码进程失败：{err}"))?;

        let stdin_pipe = child
            .stdin
            .take()
            .ok_or_else(|| "无法打开 GIF 编码标准输入管道".to_owned())?;
        let mut stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| "无法打开 GIF 编码错误输出管道".to_owned())?;

        let (stderr_tx, stderr_rx) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("zpack-gifpipe-stderr".to_owned())
            .spawn(move || {
                let mut text = String::new();
                let _ = stderr_pipe.read_to_string(&mut text);
                let _ = stderr_tx.send(text);
            });

        let frame_byte_len = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);

        Ok(Self {
            child,
            stdin_writer: Some(BufWriter::with_capacity(
                frame_byte_len.clamp(64 * 1024, 2 * 1024 * 1024),
                stdin_pipe,
            )),
            stderr_rx,
            output_path,
            frame_byte_len,
            frames_written: 0,
        })
    }

    /// 推送一帧或连续多帧原始 RGBA 字节（长度须为单帧 `width * height * 4` 的正整数倍）
    pub fn push_rgba_bytes(&mut self, chunk: &[u8]) -> Result<u32, String> {
        if chunk.is_empty() {
            return Ok(self.frames_written);
        }
        if self.frame_byte_len == 0 || !chunk.len().is_multiple_of(self.frame_byte_len) {
            return Err(format!(
                "RGBA 帧字节长度不匹配：收到 {} 字节，单帧应为 {} 字节",
                chunk.len(),
                self.frame_byte_len
            ));
        }
        let writer = self
            .stdin_writer
            .as_mut()
            .ok_or_else(|| "GIF 编码输入流已关闭".to_owned())?;
        if let Err(write_err) = writer.write_all(chunk) {
            let err_detail = self
                .stderr_rx
                .recv_timeout(Duration::from_millis(400))
                .unwrap_or_default();
            let detail = err_detail.trim();
            return Err(if detail.is_empty() {
                format!("写入 GIF 帧流失败：{write_err}")
            } else {
                format!("GIF 编码中断：{detail}")
            });
        }
        self.frames_written += (chunk.len() / self.frame_byte_len) as u32;
        Ok(self.frames_written)
    }

    /// 关闭帧输入管道，触发 FFmpeg 生成全局最优 256 色调色板并完成 GIF 落盘
    pub fn finish(mut self) -> Result<GifEncodeFinishReport, String> {
        if let Some(mut writer) = self.stdin_writer.take() {
            let _ = writer.flush();
            drop(writer);
        }
        if self.frames_written == 0 {
            self.kill_and_cleanup();
            return Err("未写入任何有效画面帧，已取消生成".to_owned());
        }

        let status = self
            .child
            .wait()
            .map_err(|err| format!("等待 GIF 编码收尾失败：{err}"))?;
        let stderr_text = self
            .stderr_rx
            .recv_timeout(STDERR_JOIN_TIMEOUT)
            .unwrap_or_default();

        let child_pid = self.child.id();
        if !status.success() {
            remove_partial_task_outputs(&self.output_path, Some(child_pid));
            let detail = stderr_text.trim();
            return Err(if detail.is_empty() {
                format!("GIF 编码失败（退出码 {:?}）", status.code())
            } else {
                format!("GIF 编码失败：{detail}")
            });
        }

        let meta = std::fs::metadata(&self.output_path).map_err(|err| {
            format!(
                "GIF 编码完成但未找到输出文件（{}）：{err}",
                self.output_path.display()
            )
        })?;

        Ok(GifEncodeFinishReport {
            output_path: self.output_path.to_string_lossy().into_owned(),
            size_bytes: meta.len(),
        })
    }

    /// 用户中途点击停止或页面卸载时，立即强杀子进程并清理未完成的 `.gif` 半成品
    pub fn abort(mut self) {
        self.kill_and_cleanup();
    }

    fn kill_and_cleanup(&mut self) {
        self.stdin_writer.take();
        let child_pid = self.child.id();
        let _ = self.child.kill();
        let _ = self.child.wait();
        remove_partial_task_outputs(&self.output_path, Some(child_pid));
    }
}
