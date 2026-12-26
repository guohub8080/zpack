//! 纯 Rust 独立字幕与歌词文件双向互转引擎（零外部依赖）：
//! - 支持格式：`SRT ↔ ASS / SSA ↔ WebVTT (.vtt) ↔ LRC（音乐歌词）↔ TXT（纯净台词稿）`
//! - 自动识别 UTF-8 / UTF-8 BOM / UTF-16LE / UTF-16BE / GBK 编码并统一输出标准 UTF-8（一键修复旧字幕乱码）
//! - 支持 `--offset-ms` 整体时间轴正负平移校正

use crate::contract::gopath;
use crate::contract::json::Json;
use crate::office::staged::StagedOutput;

/// 单条字幕/歌词时间轴节点（毫秒）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleCue {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

/// 字幕转换报告
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleConvertReport {
    pub input: String,
    pub output: String,
    pub source_format: String,
    pub target_format: String,
    pub source_encoding: &'static str,
    pub cue_count: usize,
    pub offset_ms: i64,
    pub size_bytes: u64,
}

impl SubtitleConvertReport {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("source_format", Json::str(self.source_format.clone())),
            ("target_format", Json::str(self.target_format.clone())),
            ("source_encoding", Json::str(self.source_encoding)),
            ("cue_count", Json::Int(self.cue_count as i64)),
            ("offset_ms", Json::Int(self.offset_ms)),
            (
                "size_bytes",
                Json::Int(i64::try_from(self.size_bytes).unwrap_or(i64::MAX)),
            ),
        ])
    }
}

/// 执行独立字幕或歌词文件互转
pub fn convert_subtitle_file(
    input: &str,
    output: &str,
    offset_ms: i64,
) -> Result<SubtitleConvertReport, String> {
    if std::fs::metadata(input).is_err() {
        return Err(format!("路径不存在: {input}"));
    }
    let src_ext = normalize_sub_ext(input);
    let dst_ext = normalize_sub_ext(output);
    if !is_supported_sub_ext(&src_ext) {
        return Err(format!(
            "不支持的字幕/歌词输入格式：.{src_ext}（支持 .srt / .ass / .ssa / .vtt / .lrc / .txt）"
        ));
    }
    if !is_supported_sub_ext(&dst_ext) {
        return Err(format!(
            "不支持的字幕/歌词输出格式：.{dst_ext}（支持 .srt / .ass / .ssa / .vtt / .lrc / .txt）"
        ));
    }

    let raw_bytes = std::fs::read(input).map_err(|err| format!("读取字幕文件失败: {err}"))?;
    let (decoded_text, detected_enc) = super::studio::decode_text_smart(&raw_bytes);

    let mut cues = parse_cues(&decoded_text, &src_ext)?;
    if offset_ms != 0 {
        cues = apply_offset(cues, offset_ms);
    }
    if cues.is_empty() {
        return Err("输入文件中未解析到有效的字幕或歌词条目".to_string());
    }

    let rendered = format_cues(&cues, &dst_ext);
    let staged = StagedOutput::new(output);
    std::fs::write(staged.temp_path(), rendered.as_bytes())
        .map_err(|err| format!("写入字幕输出失败: {err}"))?;
    staged.commit()?;
    let size_bytes = std::fs::metadata(output).map_or(0, |m| m.len());

    Ok(SubtitleConvertReport {
        input: input.to_string(),
        output: output.to_string(),
        source_format: src_ext,
        target_format: dst_ext,
        source_encoding: detected_enc,
        cue_count: cues.len(),
        offset_ms,
        size_bytes,
    })
}

fn normalize_sub_ext(path: &str) -> String {
    let ext = gopath::ext(path).trim_start_matches('.').to_ascii_lowercase();
    match ext.as_str() {
        "webvtt" => "vtt".to_string(),
        "text" => "txt".to_string(),
        other => other.to_string(),
    }
}

fn is_supported_sub_ext(ext: &str) -> bool {
    matches!(ext, "srt" | "ass" | "ssa" | "vtt" | "lrc" | "txt")
}

fn apply_offset(cues: Vec<SubtitleCue>, offset_ms: i64) -> Vec<SubtitleCue> {
    cues.into_iter()
        .filter_map(|cue| {
            let new_end = cue.end_ms.saturating_add(offset_ms);
            if new_end <= 0 {
                return None;
            }
            let new_start = cue.start_ms.saturating_add(offset_ms).max(0);
            Some(SubtitleCue {
                start_ms: new_start,
                end_ms: new_end.max(new_start + 100),
                text: cue.text,
            })
        })
        .collect()
}

fn parse_cues(content: &str, src_ext: &str) -> Result<Vec<SubtitleCue>, String> {
    let clean = content.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
    match src_ext {
        "srt" => Ok(parse_srt_or_vtt(&clean, false)),
        "vtt" => Ok(parse_srt_or_vtt(&clean, true)),
        "ass" | "ssa" => Ok(parse_ass(&clean)),
        "lrc" => Ok(parse_lrc(&clean)),
        "txt" => Ok(parse_plain_lines(&clean)),
        _ => Err(format!("未知字幕格式: {src_ext}")),
    }
}

fn parse_srt_or_vtt(text: &str, is_vtt: bool) -> Vec<SubtitleCue> {
    let mut cues = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut idx = 0usize;

    if is_vtt
        && let Some(first) = lines.first()
        && first.trim_start().starts_with("WEBVTT")
    {
        idx = 1;
        while idx < lines.len() && !lines[idx].trim().is_empty() {
            idx += 1;
        }
    }

    while idx < lines.len() {
        let trimmed = lines[idx].trim();
        if trimmed.is_empty() {
            idx += 1;
            continue;
        }
        if is_vtt && (trimmed.starts_with("NOTE") || trimmed.starts_with("STYLE")) {
            idx += 1;
            while idx < lines.len() && !lines[idx].trim().is_empty() {
                idx += 1;
            }
            continue;
        }
        // 时间轴行要么是当前行，要么是序号/标识符的下一行
        let (arrow_line, mut body_idx) = if trimmed.contains("-->") {
            (trimmed, idx + 1)
        } else if idx + 1 < lines.len() && lines[idx + 1].contains("-->") {
            (lines[idx + 1].trim(), idx + 2)
        } else {
            idx += 1;
            continue;
        };

        if let Some((start_ms, end_ms)) = parse_arrow_times(arrow_line) {
            let mut text_lines = Vec::new();
            while body_idx < lines.len() && !lines[body_idx].trim().is_empty() {
                let cleaned_line = strip_inline_sub_tags(lines[body_idx].trim());
                if !cleaned_line.is_empty() {
                    text_lines.push(cleaned_line);
                }
                body_idx += 1;
            }
            if !text_lines.is_empty() {
                cues.push(SubtitleCue {
                    start_ms,
                    end_ms: end_ms.max(start_ms + 100),
                    text: text_lines.join("\n"),
                });
            }
            idx = body_idx;
        } else {
            idx += 1;
        }
    }
    cues
}

fn parse_arrow_times(line: &str) -> Option<(i64, i64)> {
    let (left, right) = line.split_once("-->")?;
    let start_token = left.split_whitespace().next()?;
    let end_token = right.split_whitespace().next()?;
    Some((parse_timestamp_ms(start_token)?, parse_timestamp_ms(end_token)?))
}

fn parse_timestamp_ms(token: &str) -> Option<i64> {
    let normalized = token.trim().replace(',', ".");
    let (hms_part, frac_part) = match normalized.split_once('.') {
        Some((a, b)) => (a, b),
        None => (normalized.as_str(), "0"),
    };
    let parts: Vec<i64> = hms_part
        .split(':')
        .map(|seg| seg.parse::<i64>().ok())
        .collect::<Option<Vec<_>>>()?;
    let (hours, mins, secs) = match parts.as_slice() {
        [h, m, s] => (*h, *m, *s),
        [m, s] => (0, *m, *s),
        _ => return None,
    };
    let mut millis = 0i64;
    let digits: Vec<u8> = frac_part.bytes().filter(u8::is_ascii_digit).take(3).collect();
    for (pos, &d) in digits.iter().enumerate() {
        let weight = match pos {
            0 => 100,
            1 => 10,
            _ => 1,
        };
        millis += i64::from(d - b'0') * weight;
    }
    Some(((hours * 3600 + mins * 60 + secs) * 1000) + millis)
}

fn parse_ass(text: &str) -> Vec<SubtitleCue> {
    let mut cues = Vec::new();
    let mut in_events = false;
    let mut start_col = 1usize;
    let mut end_col = 2usize;
    let mut text_col = 9usize;
    let mut total_cols = 10usize;

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_events = trimmed.eq_ignore_ascii_case("[Events]");
            continue;
        }
        if !in_events {
            continue;
        }
        if let Some(fmt_rest) = trimmed
            .strip_prefix("Format:")
            .or_else(|| trimmed.strip_prefix("format:"))
        {
            let cols: Vec<&str> = fmt_rest.split(',').map(str::trim).collect();
            if cols.len() >= 3 {
                total_cols = cols.len();
                for (col_idx, col_name) in cols.iter().enumerate() {
                    if col_name.eq_ignore_ascii_case("Start") {
                        start_col = col_idx;
                    } else if col_name.eq_ignore_ascii_case("End") {
                        end_col = col_idx;
                    } else if col_name.eq_ignore_ascii_case("Text") {
                        text_col = col_idx;
                    }
                }
            }
            continue;
        }
        if let Some(diag_rest) = trimmed
            .strip_prefix("Dialogue:")
            .or_else(|| trimmed.strip_prefix("dialogue:"))
        {
            let parts: Vec<&str> = diag_rest.trim_start().splitn(total_cols, ',').collect();
            if let (Some(&s_str), Some(&e_str), Some(&t_str)) = (
                parts.get(start_col),
                parts.get(end_col),
                parts.get(text_col),
            ) && let (Some(s_ms), Some(e_ms)) =
                (parse_timestamp_ms(s_str), parse_timestamp_ms(e_str))
            {
                let cleaned = clean_ass_dialogue_text(t_str);
                if !cleaned.trim().is_empty() {
                    cues.push(SubtitleCue {
                        start_ms: s_ms,
                        end_ms: e_ms.max(s_ms + 100),
                        text: cleaned,
                    });
                }
            }
        }
    }
    cues
}

fn clean_ass_dialogue_text(raw: &str) -> String {
    let mut stripped = String::with_capacity(raw.len());
    let mut brace_depth = 0usize;
    for ch in raw.chars() {
        if ch == '{' {
            brace_depth += 1;
        } else if ch == '}' && brace_depth > 0 {
            brace_depth -= 1;
        } else if brace_depth == 0 {
            stripped.push(ch);
        }
    }
    stripped
        .replace("\\N", "\n")
        .replace("\\n", "\n")
        .replace("\\h", " ")
        .trim()
        .to_string()
}

fn parse_lrc(text: &str) -> Vec<SubtitleCue> {
    let mut raw_points: Vec<(i64, String)> = Vec::new();
    for line in text.lines() {
        let mut rest = line.trim();
        let mut timestamps = Vec::new();
        while let Some(after_open) = rest.strip_prefix('[') {
            let Some(close_idx) = after_open.find(']') else {
                break;
            };
            let inside = &after_open[..close_idx];
            // 兼容 [mm:ss.xx] 与 [mm:ss:xx]
            let normalized_inside = if inside.matches(':').count() == 2 {
                if let Some((head, tail)) = inside.rsplit_once(':') {
                    format!("{head}.{tail}")
                } else {
                    inside.to_string()
                }
            } else {
                inside.to_string()
            };
            if inside
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_digit())
                && let Some(ms) = parse_timestamp_ms(&normalized_inside)
            {
                timestamps.push(ms);
                rest = &after_open[close_idx + 1..];
            } else {
                break;
            }
        }
        let lyric = rest.trim();
        if !timestamps.is_empty() && !lyric.is_empty() {
            for ts in timestamps {
                raw_points.push((ts, lyric.to_string()));
            }
        }
    }
    raw_points.sort_by_key(|(ts, _)| *ts);

    let mut cues = Vec::with_capacity(raw_points.len());
    for (idx, (start_ms, lyric)) in raw_points.iter().enumerate() {
        let next_start = raw_points.get(idx + 1).map(|(ts, _)| *ts);
        let end_ms = match next_start {
            Some(ns) if ns > *start_ms => ns.min(*start_ms + 6000),
            _ => *start_ms + 3500,
        };
        cues.push(SubtitleCue {
            start_ms: *start_ms,
            end_ms,
            text: lyric.clone(),
        });
    }
    cues
}

fn parse_plain_lines(text: &str) -> Vec<SubtitleCue> {
    let mut cues = Vec::new();
    let mut cur_ms = 0i64;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        cues.push(SubtitleCue {
            start_ms: cur_ms,
            end_ms: cur_ms + 3000,
            text: trimmed.to_string(),
        });
        cur_ms += 3200;
    }
    cues
}

fn strip_inline_sub_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_angle = false;
    let mut in_brace = false;
    for ch in raw.chars() {
        if ch == '<' {
            in_angle = true;
        } else if ch == '>' && in_angle {
            in_angle = false;
        } else if ch == '{' {
            in_brace = true;
        } else if ch == '}' && in_brace {
            in_brace = false;
        } else if !in_angle && !in_brace {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

// ── 各目标格式序列化 ──

fn format_cues(cues: &[SubtitleCue], dst_ext: &str) -> String {
    match dst_ext {
        "srt" => {
            let mut out = String::new();
            for (idx, cue) in cues.iter().enumerate() {
                if idx > 0 {
                    out.push('\n');
                }
                out.push_str(&format!(
                    "{}\n{} --> {}\n{}\n",
                    idx + 1,
                    fmt_hms_ms(cue.start_ms, ','),
                    fmt_hms_ms(cue.end_ms, ','),
                    cue.text
                ));
            }
            out
        }
        "vtt" => {
            let mut out = String::from("WEBVTT\n\n");
            for (idx, cue) in cues.iter().enumerate() {
                if idx > 0 {
                    out.push('\n');
                }
                out.push_str(&format!(
                    "{} --> {}\n{}\n",
                    fmt_hms_ms(cue.start_ms, '.'),
                    fmt_hms_ms(cue.end_ms, '.'),
                    cue.text
                ));
            }
            out
        }
        "ass" | "ssa" => {
            let mut out = String::from(
                "[Script Info]\n\
                 ScriptType: v4.00+\n\
                 PlayResX: 1920\n\
                 PlayResY: 1080\n\
                 ScaledBorderAndShadow: yes\n\n\
                 [V4+ Styles]\n\
                 Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
                 Style: Default,Arial,54,&H00FFFFFF,&H000000FF,&H00000000,&H64000000,0,0,0,0,100,100,0,0,1,2.5,1,2,40,40,48,1\n\n\
                 [Events]\n\
                 Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
            );
            for cue in cues {
                let ass_text = cue.text.replace('\n', "\\N");
                out.push_str(&format!(
                    "Dialogue: 0,{},{},Default,,0,0,0,,{}\n",
                    fmt_ass_time(cue.start_ms),
                    fmt_ass_time(cue.end_ms),
                    ass_text
                ));
            }
            out
        }
        "lrc" => {
            let mut out = String::new();
            for cue in cues {
                let total_cs = (cue.start_ms.max(0) + 5) / 10;
                let mins = total_cs / 6000;
                let secs = (total_cs % 6000) / 100;
                let cs = total_cs % 100;
                let single_line = cue
                    .text
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                out.push_str(&format!("[{mins:02}:{secs:02}.{cs:02}]{single_line}\n"));
            }
            out
        }
        _ => {
            let mut lines: Vec<String> = Vec::new();
            for cue in cues {
                for line in cue.text.lines() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() && lines.last().map(String::as_str) != Some(trimmed) {
                        lines.push(trimmed.to_string());
                    }
                }
            }
            lines.join("\n") + "\n"
        }
    }
}

fn fmt_hms_ms(ms: i64, sep: char) -> String {
    let clamped = ms.max(0);
    let hours = clamped / 3_600_000;
    let mins = (clamped % 3_600_000) / 60_000;
    let secs = (clamped % 60_000) / 1_000;
    let millis = clamped % 1_000;
    format!("{hours:02}:{mins:02}:{secs:02}{sep}{millis:03}")
}

fn fmt_ass_time(ms: i64) -> String {
    let total_cs = (ms.max(0) + 5) / 10;
    let hours = total_cs / 360_000;
    let mins = (total_cs % 360_000) / 6_000;
    let secs = (total_cs % 6_000) / 100;
    let cs = total_cs % 100;
    format!("{hours}:{mins:02}:{secs:02}.{cs:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_gbk_srt_across_ass_vtt_lrc_txt_with_offset() {
        let dir = std::env::temp_dir().join(format!("zpack-sub-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

        // 构造含 GBK 编码汉字 "你好" (C4E3 BAC3) 的 SRT
        let mut gbk_srt = b"1\n00:00:01,000 --> 00:00:03,000\n".to_vec();
        gbk_srt.extend_from_slice(&[0xC4, 0xE3, 0xBA, 0xC3]);
        gbk_srt.extend_from_slice(b"\n\n2\n00:00:04,500 --> 00:00:06,000\nWorld\n");

        let srt_path = dir.join("in.srt");
        let ass_path = dir.join("out.ass");
        let vtt_path = dir.join("out.vtt");
        let lrc_path = dir.join("out.lrc");
        let txt_path = dir.join("out.txt");
        std::fs::write(&srt_path, &gbk_srt).expect("write gbk srt");

        let r1 = convert_subtitle_file(
            &srt_path.to_string_lossy(),
            &ass_path.to_string_lossy(),
            500,
        )
        .expect("srt -> ass");
        assert_eq!(r1.cue_count, 2);
        assert_eq!(r1.source_encoding, "gbk");
        let ass_text = std::fs::read_to_string(&ass_path).expect("read ass");
        assert!(ass_text.contains("你好"), "{ass_text}");
        assert!(ass_text.contains("0:00:01.50"), "{ass_text}");

        convert_subtitle_file(&ass_path.to_string_lossy(), &vtt_path.to_string_lossy(), 0)
            .expect("ass -> vtt");
        convert_subtitle_file(&vtt_path.to_string_lossy(), &lrc_path.to_string_lossy(), 0)
            .expect("vtt -> lrc");
        let r_txt =
            convert_subtitle_file(&lrc_path.to_string_lossy(), &txt_path.to_string_lossy(), 0)
                .expect("lrc -> txt");
        assert_eq!(r_txt.cue_count, 2);
        let plain = std::fs::read_to_string(&txt_path).expect("read txt");
        assert!(plain.contains("你好") && plain.contains("World"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
