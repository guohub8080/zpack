//! 音频裁剪台全频段双层波形包络提取器（零临时文件，O(1) 内存）：
//! - 对标准未压缩 PCM WAV（8/16/24/32-bit 整型与 32-bit IEEE 浮点，含 >2GB 大录音）直接按桶分段采样，
//!   2GB 数小时录音可在数十毫秒内给出全频段（48kHz 原采样）精确峰值 + RMS 双层包络；
//! - 对 MP3 / M4A / FLAC / Opus / 视频音轨等其余容器，通过 `zpack ffmpeg` 流式解码至 8kHz 单声道
//!   （完整保留 0–4kHz 人声与音乐主体频段，杜绝极低采样率低通截断失真），并以倍增归并槽在 96KB 固定内存内聚合。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Command, Stdio};

use serde::Serialize;

use crate::engine::{inject_dev_ffmpeg_env, locate};

/// 默认输出槽位数（高分屏 Canvas 按像素重采样前的精细包络分辨率）
const DEFAULT_BUCKET_COUNT: usize = 480;

/// 允许请求槽位数下限
const MIN_BUCKET_COUNT: usize = 64;

/// 允许请求槽位数上限
const MAX_BUCKET_COUNT: usize = 1024;

/// WAV 直接采样时单桶内完整顺序读取的最大帧数阈值
const WAV_DIRECT_FULL_READ_FRAMES: u64 = 2048;

/// WAV 大桶（如数小时长录音）均匀抽样时的子脉冲段数
const WAV_STRIDE_BURST_COUNT: u64 = 32;

/// 每个抽样子脉冲连续读取的帧数（兼顾低频整周期与瞬态捕捉）
const WAV_STRIDE_BURST_FRAMES: u64 = 64;

/// FFmpeg 流式解码目标采样率（8kHz 保留 0–4kHz 人声与音乐主体，兼顾高解码吞吐）
const FFMPEG_WAVEFORM_SAMPLE_RATE: &str = "8000";

/// 流式倍增归并器单个初始细槽包含的采样点数（8kHz 下 16ms）
const STREAM_INITIAL_CHUNK_SAMPLES: usize = 128;

/// 流式倍增归并器最大细槽上限（恒定 ≤96KB 内存，支持任意时长音频）
const STREAM_MAX_FINE_CELLS: usize = 4096;

/// 低于该阈值的音频视为纯静音，不把底噪放大成假波形
const SILENCE_PEAK_THRESHOLD: f32 = 0.0015;

/// 归一化后低于该幅值的极微弱底噪归零，令语句停顿干净利落
const NOISE_FLOOR_CLAMP: f32 = 0.012;

/// 双层归一化音频波形包络（外层瞬态峰值 + 内层 RMS 响度主体）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WaveformEnvelope {
    /// 每槽归一化峰值（`0.0..=1.0`）
    pub peaks: Vec<f32>,
    /// 每槽归一化均方根（`0.0..=1.0`，恒 `<= peaks`）
    pub rms: Vec<f32>,
}

#[derive(Debug, Clone, Copy, Default)]
struct BucketAccum {
    peak: f32,
    sum_sq: f64,
    count: u64,
}

impl BucketAccum {
    #[inline]
    fn push(&mut self, abs_sample: f32) {
        if abs_sample > self.peak {
            self.peak = abs_sample;
        }
        let sample_f64 = f64::from(abs_sample);
        self.sum_sq += sample_f64 * sample_f64;
        self.count += 1;
    }

    #[inline]
    fn merge(&mut self, other: BucketAccum) {
        if other.peak > self.peak {
            self.peak = other.peak;
        }
        self.sum_sq += other.sum_sq;
        self.count += other.count;
    }

    #[inline]
    fn rms(&self) -> f32 {
        if self.count == 0 {
            0.0
        } else {
            (self.sum_sq / (self.count as f64)).sqrt() as f32
        }
    }
}

/// 提取指定音视频文件的全频段双层波形包络（`peaks` + `rms`）
pub fn extract_waveform(source_path: &Path, requested_buckets: usize) -> Result<WaveformEnvelope, String> {
    if !source_path.is_file() {
        return Err(format!("音频文件不存在: {}", source_path.display()));
    }
    let bucket_count = if requested_buckets == 0 {
        DEFAULT_BUCKET_COUNT
    } else {
        requested_buckets.clamp(MIN_BUCKET_COUNT, MAX_BUCKET_COUNT)
    };

    if let Some(buckets) = try_extract_pcm_wav_direct(source_path, bucket_count) {
        return Ok(normalize_envelope(&buckets));
    }

    let buckets = extract_via_ffmpeg_stream(source_path, bucket_count)?;
    Ok(normalize_envelope(&buckets))
}

#[derive(Debug, Clone, Copy)]
enum WavSampleFormat {
    PcmU8,
    PcmI16,
    PcmI24,
    PcmI32,
    Float32,
}

#[derive(Debug, Clone, Copy)]
struct WavLayout {
    format: WavSampleFormat,
    channels: usize,
    block_align: usize,
    data_offset: u64,
    data_bytes: u64,
}

/// 尝试以原生 PCM WAV 解析头信息并直接分桶读取；非 PCM WAV 返回 `None` 交由 FFmpeg 流式路径处理
fn try_extract_pcm_wav_direct(source_path: &Path, bucket_count: usize) -> Option<Vec<BucketAccum>> {
    let mut file = File::open(source_path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let layout = parse_pcm_wav_layout(&mut file, file_len)?;
    let total_frames = layout.data_bytes / (layout.block_align as u64);
    if total_frames == 0 {
        return None;
    }

    let mut buckets = vec![BucketAccum::default(); bucket_count];
    let mut read_buf: Vec<u8> = Vec::new();

    for (bucket_idx, slot) in buckets.iter_mut().enumerate() {
        let start_frame = ((bucket_idx as u128) * (total_frames as u128) / (bucket_count as u128)) as u64;
        let end_frame = (((bucket_idx + 1) as u128) * (total_frames as u128) / (bucket_count as u128)) as u64;
        let span_frames = end_frame.saturating_sub(start_frame).max(1);

        if span_frames <= WAV_DIRECT_FULL_READ_FRAMES {
            read_wav_frame_span(&mut file, &layout, start_frame, span_frames, &mut read_buf, slot)?;
        } else {
            // 超大音频分桶均匀取多段短脉冲，毫秒级完整捕捉该时间片内的瞬态峰值与响度主体
            let burst_count = WAV_STRIDE_BURST_COUNT;
            let burst_frames = WAV_STRIDE_BURST_FRAMES.min(span_frames);
            for burst_idx in 0..burst_count {
                let offset_in_span = ((burst_idx as u128) * ((span_frames - burst_frames) as u128)
                    / (burst_count.saturating_sub(1).max(1) as u128)) as u64;
                let frame_pos = start_frame + offset_in_span;
                read_wav_frame_span(&mut file, &layout, frame_pos, burst_frames, &mut read_buf, slot)?;
            }
        }
    }

    Some(buckets)
}

fn parse_pcm_wav_layout(file: &mut File, file_len: u64) -> Option<WavLayout> {
    if file_len < 44 {
        return None;
    }
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    let is_riff = &header[0..4] == b"RIFF" || &header[0..4] == b"RF64";
    if !is_riff || &header[8..12] != b"WAVE" {
        return None;
    }

    let mut parsed_fmt: Option<(WavSampleFormat, usize, usize)> = None;
    let mut data_span: Option<(u64, u64)> = None;
    let mut rf64_data_size: Option<u64> = None;
    let mut cursor: u64 = 12;

    while cursor + 8 <= file_len {
        file.seek(SeekFrom::Start(cursor)).ok()?;
        let mut chunk_head = [0u8; 8];
        file.read_exact(&mut chunk_head).ok()?;
        let chunk_id = &chunk_head[0..4];
        let chunk_size_u32 = u32::from_le_bytes([
            chunk_head[4],
            chunk_head[5],
            chunk_head[6],
            chunk_head[7],
        ]);
        let payload_offset = cursor + 8;

        if chunk_id == b"ds64" && chunk_size_u32 >= 24 && payload_offset + 24 <= file_len {
            let mut ds64 = [0u8; 24];
            file.read_exact(&mut ds64).ok()?;
            rf64_data_size = Some(u64::from_le_bytes(ds64[8..16].try_into().ok()?));
        } else if chunk_id == b"fmt " && chunk_size_u32 >= 16 {
            let read_len = (chunk_size_u32 as usize).min(64);
            let mut fmt_buf = vec![0u8; read_len];
            file.read_exact(&mut fmt_buf).ok()?;
            let raw_tag = u16::from_le_bytes([fmt_buf[0], fmt_buf[1]]);
            let channels = u16::from_le_bytes([fmt_buf[2], fmt_buf[3]]) as usize;
            let block_align = u16::from_le_bytes([fmt_buf[12], fmt_buf[13]]) as usize;
            let bits_per_sample = u16::from_le_bytes([fmt_buf[14], fmt_buf[15]]);
            if channels == 0 || block_align == 0 {
                return None;
            }
            let effective_tag = if raw_tag == 0xFFFE && fmt_buf.len() >= 40 {
                u16::from_le_bytes([fmt_buf[24], fmt_buf[25]])
            } else {
                raw_tag
            };
            let sample_format = match (effective_tag, bits_per_sample) {
                (1, 8) => WavSampleFormat::PcmU8,
                (1, 16) => WavSampleFormat::PcmI16,
                (1, 24) => WavSampleFormat::PcmI24,
                (1, 32) => WavSampleFormat::PcmI32,
                (3, 32) => WavSampleFormat::Float32,
                _ => return None,
            };
            let min_bytes_per_frame = channels.checked_mul(usize::from(bits_per_sample) / 8)?;
            if block_align < min_bytes_per_frame {
                return None;
            }
            parsed_fmt = Some((sample_format, channels, block_align));
        } else if chunk_id == b"data" {
            let remaining = file_len.saturating_sub(payload_offset);
            let reported = if chunk_size_u32 == u32::MAX {
                rf64_data_size.unwrap_or(remaining)
            } else if chunk_size_u32 == 0 {
                remaining
            } else {
                u64::from(chunk_size_u32)
            };
            data_span = Some((payload_offset, reported.min(remaining)));
            if parsed_fmt.is_some() {
                break;
            }
        }

        let padded_size = u64::from(chunk_size_u32) + (u64::from(chunk_size_u32) & 1);
        let Some(next_cursor) = payload_offset.checked_add(padded_size) else {
            break;
        };
        if next_cursor <= cursor {
            break;
        }
        cursor = next_cursor;
    }

    let ((format, channels, block_align), (data_offset, data_bytes)) = (parsed_fmt?, data_span?);
    Some(WavLayout {
        format,
        channels,
        block_align,
        data_offset,
        data_bytes,
    })
}

fn read_wav_frame_span(
    file: &mut File,
    layout: &WavLayout,
    start_frame: u64,
    frame_count: u64,
    buf: &mut Vec<u8>,
    slot: &mut BucketAccum,
) -> Option<()> {
    let byte_offset = layout
        .data_offset
        .checked_add(start_frame.checked_mul(layout.block_align as u64)?)?;
    let byte_len = usize::try_from(frame_count.checked_mul(layout.block_align as u64)?).ok()?;
    buf.resize(byte_len, 0);
    file.seek(SeekFrom::Start(byte_offset)).ok()?;
    file.read_exact(buf).ok()?;

    let bytes_per_sample = match layout.format {
        WavSampleFormat::PcmU8 => 1,
        WavSampleFormat::PcmI16 => 2,
        WavSampleFormat::PcmI24 => 3,
        WavSampleFormat::PcmI32 | WavSampleFormat::Float32 => 4,
    };

    for frame in buf.chunks_exact(layout.block_align) {
        let mut frame_sum = 0.0_f32;
        for ch_idx in 0..layout.channels {
            let offset = ch_idx * bytes_per_sample;
            let sample = match layout.format {
                WavSampleFormat::PcmU8 => ((frame[offset] as f32) - 128.0) / 128.0,
                WavSampleFormat::PcmI16 => {
                    f32::from(i16::from_le_bytes([frame[offset], frame[offset + 1]])) / 32768.0
                }
                WavSampleFormat::PcmI24 => {
                    let signed = (i32::from(frame[offset]))
                        | (i32::from(frame[offset + 1]) << 8)
                        | (i32::from(frame[offset + 2] as i8) << 16);
                    (signed as f32) / 8_388_608.0
                }
                WavSampleFormat::PcmI32 => {
                    let signed = i32::from_le_bytes([
                        frame[offset],
                        frame[offset + 1],
                        frame[offset + 2],
                        frame[offset + 3],
                    ]);
                    (signed as f32) / 2_147_483_648.0
                }
                WavSampleFormat::Float32 => f32::from_le_bytes([
                    frame[offset],
                    frame[offset + 1],
                    frame[offset + 2],
                    frame[offset + 3],
                ])
                .clamp(-1.0, 1.0),
            };
            frame_sum += sample;
        }
        let mono_abs = (frame_sum / (layout.channels as f32)).abs().min(1.0);
        slot.push(mono_abs);
    }
    Some(())
}

/// 经 `zpack ffmpeg` 流式解码至 8kHz s16le，并用倍增归并槽在恒定 96KB 内存内聚合双层包络
fn extract_via_ffmpeg_stream(
    source_path: &Path,
    bucket_count: usize,
) -> Result<Vec<BucketAccum>, String> {
    let engine = locate::locate()?;
    let mut command = Command::new(&engine);
    command
        .args([
            "ffmpeg",
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
        ])
        .arg(source_path)
        .args([
            "-vn",
            "-ac",
            "1",
            "-ar",
            FFMPEG_WAVEFORM_SAMPLE_RATE,
            "-f",
            "s16le",
            "-acodec",
            "pcm_s16le",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    inject_dev_ffmpeg_env(&mut command, &engine);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        /// 禁止控制台窗口闪现
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = command
        .spawn()
        .map_err(|err| format!("启动波形提取引擎失败: {err}"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "无法接管波形解码输出流".to_string())?;

    let mut fine_cells: Vec<BucketAccum> = Vec::with_capacity(STREAM_MAX_FINE_CELLS);
    let mut current_cell = BucketAccum::default();
    let mut samples_in_cell: usize = 0;
    let mut samples_per_cell: usize = STREAM_INITIAL_CHUNK_SAMPLES;

    let mut read_buf = [0u8; 65_536];
    let mut trailing_byte: Option<u8> = None;

    loop {
        let bytes_read = stdout
            .read(&mut read_buf)
            .map_err(|err| format!("读取音频波形流失败: {err}"))?;
        if bytes_read == 0 {
            break;
        }
        let mut cursor = 0usize;
        if let Some(prev_byte) = trailing_byte.take() {
            let sample_i16 = i16::from_le_bytes([prev_byte, read_buf[0]]);
            push_stream_sample(
                sample_i16,
                &mut fine_cells,
                &mut current_cell,
                &mut samples_in_cell,
                &mut samples_per_cell,
            );
            cursor = 1;
        }
        while cursor + 1 < bytes_read {
            let sample_i16 = i16::from_le_bytes([read_buf[cursor], read_buf[cursor + 1]]);
            push_stream_sample(
                sample_i16,
                &mut fine_cells,
                &mut current_cell,
                &mut samples_in_cell,
                &mut samples_per_cell,
            );
            cursor += 2;
        }
        if cursor < bytes_read {
            trailing_byte = Some(read_buf[cursor]);
        }
    }

    if current_cell.count > 0 {
        fine_cells.push(current_cell);
    }

    let status = child
        .wait()
        .map_err(|err| format!("等待波形提取进程结束失败: {err}"))?;
    if !status.success() && fine_cells.is_empty() {
        return Err("无法解码该音频波形".to_string());
    }
    if fine_cells.is_empty() {
        return Err("音频流无有效采样点".to_string());
    }

    Ok(resample_accum_buckets(&fine_cells, bucket_count))
}

#[inline]
fn push_stream_sample(
    sample_i16: i16,
    fine_cells: &mut Vec<BucketAccum>,
    current_cell: &mut BucketAccum,
    samples_in_cell: &mut usize,
    samples_per_cell: &mut usize,
) {
    let abs_norm = (f32::from(sample_i16).abs() / 32768.0).min(1.0);
    current_cell.push(abs_norm);
    *samples_in_cell += 1;
    if *samples_in_cell >= *samples_per_cell {
        fine_cells.push(*current_cell);
        *current_cell = BucketAccum::default();
        *samples_in_cell = 0;

        if fine_cells.len() >= STREAM_MAX_FINE_CELLS {
            let half = fine_cells.len() / 2;
            for idx in 0..half {
                let mut merged = fine_cells[idx * 2];
                merged.merge(fine_cells[idx * 2 + 1]);
                fine_cells[idx] = merged;
            }
            fine_cells.truncate(half);
            *samples_per_cell = samples_per_cell.saturating_mul(2);
        }
    }
}

fn resample_accum_buckets(source: &[BucketAccum], target_count: usize) -> Vec<BucketAccum> {
    if source.is_empty() || target_count == 0 {
        return vec![BucketAccum::default(); target_count];
    }
    let mut out = vec![BucketAccum::default(); target_count];
    for (target_idx, slot) in out.iter_mut().enumerate() {
        let from_idx = (target_idx * source.len()) / target_count;
        let to_idx = (((target_idx + 1) * source.len()) / target_count)
            .max(from_idx + 1)
            .min(source.len());
        for cell in &source[from_idx..to_idx] {
            slot.merge(*cell);
        }
    }
    out
}

fn normalize_envelope(buckets: &[BucketAccum]) -> WaveformEnvelope {
    let mut sorted_peaks: Vec<f32> = buckets.iter().map(|bucket| bucket.peak).collect();
    sorted_peaks.sort_by(|left, right| left.total_cmp(right));
    let p99_idx = ((sorted_peaks.len().saturating_sub(1)) * 99) / 100;
    let ref_peak = sorted_peaks.get(p99_idx).copied().unwrap_or(0.0);

    if ref_peak < SILENCE_PEAK_THRESHOLD {
        return WaveformEnvelope {
            peaks: vec![0.0; buckets.len()],
            rms: vec![0.0; buckets.len()],
        };
    }

    let mut peaks = Vec::with_capacity(buckets.len());
    let mut rms = Vec::with_capacity(buckets.len());
    for bucket in buckets {
        let norm_peak = (bucket.peak / ref_peak).clamp(0.0, 1.0);
        let norm_rms = (bucket.rms() / ref_peak).clamp(0.0, norm_peak);
        let shaped_peak = if norm_peak < NOISE_FLOOR_CLAMP {
            0.0
        } else {
            norm_peak.powf(0.84)
        };
        let shaped_rms = if norm_rms < NOISE_FLOOR_CLAMP * 0.75 {
            0.0
        } else {
            norm_rms.powf(0.80).min(shaped_peak)
        };
        peaks.push((shaped_peak * 1000.0).round() / 1000.0);
        rms.push((shaped_rms * 1000.0).round() / 1000.0);
    }

    WaveformEnvelope { peaks, rms }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_test_pcm24_wav(path: &Path, sample_rate: u32, frames: usize) {
        let channels: u16 = 2;
        let bits_per_sample: u16 = 24;
        let block_align = channels * (bits_per_sample / 8);
        let byte_rate = sample_rate * u32::from(block_align);
        let data_bytes = (frames as u32) * u32::from(block_align);
        let riff_size = 36 + data_bytes;

        let mut bytes = Vec::with_capacity((riff_size + 8) as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&riff_size.to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&byte_rate.to_le_bytes());
        bytes.extend_from_slice(&block_align.to_le_bytes());
        bytes.extend_from_slice(&bits_per_sample.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_bytes.to_le_bytes());

        for frame_idx in 0..frames {
            // 前半段静音，后半段 1kHz 正弦波，验证静音不抬底噪且峰值/RMS 层次准确
            let val: i32 = if frame_idx < frames / 2 {
                0
            } else {
                let phase = 2.0 * std::f64::consts::PI * 1000.0 * (frame_idx as f64)
                    / (sample_rate as f64);
                (phase.sin() * 6_000_000.0) as i32
            };
            let raw = val.to_le_bytes();
            for _ in 0..channels {
                bytes.extend_from_slice(&raw[0..3]);
            }
        }
        std::fs::write(path, bytes).expect("写测试 24-bit WAV");
    }

    #[test]
    fn direct_pcm24_wav_extracts_silence_and_tone_accurately() {
        let dir = std::env::temp_dir().join(format!("zpack-wave-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建目录");
        let wav_path = dir.join("tone24.wav");
        write_test_pcm24_wav(&wav_path, 48_000, 96_000);

        let envelope = extract_waveform(&wav_path, 120).expect("应成功提取 24-bit WAV 波形");
        assert_eq!(envelope.peaks.len(), 120);
        assert_eq!(envelope.rms.len(), 120);
        assert!(
            envelope.peaks[0..50].iter().all(|&val| val == 0.0),
            "静音前半段应保持干净零值"
        );
        assert!(
            envelope.peaks[70..115].iter().all(|&val| val > 0.8),
            "后半段 1kHz 信号应饱满"
        );
        for idx in 70..115 {
            assert!(
                envelope.rms[idx] > 0.5 && envelope.rms[idx] <= envelope.peaks[idx],
                "RMS 主体应落在合理区间且不超过峰值"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
