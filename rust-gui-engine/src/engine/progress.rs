//! stderr 的进度行 → 结构化进度。
//!
//! 引擎每 5 秒往 stderr 打一行进度（操作不到 5 秒不打），两种形态：
//!
//! ```text
//! [2026-12-10 12:00:00] 压缩中 █████░░░░ 25.0% | 500.0MB/2.0GB | 100.0MB/s | 1/4 文件 | 剩余 15秒
//! [2026-12-10 12:00:01] 解压中: 3/10 个文件，已处理 1.2MB
//! ```
//!
//! 第一种有总量：百分比加进度条，竖线后面是明细；第二种没有总量（固实的顺序流之类），只有明细。
//! 这里收到的已经是去掉时间戳的正文。

/// 一行进度
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Progress {
    /// 百分比（0–100）；没有总量的那一行没有百分比，页面沿用上一次的
    pub percent: Option<f64>,
    /// 明细：进度条那一行竖线后面的几段，用「·」连起来
    pub detail: String,
}

/// 进度条的两种字符
const BAR_CHARACTERS: [char; 2] = ['█', '░'];

/// 正文是不是进度行；是的话解析出来
pub fn parse(message: &str) -> Option<Progress> {
    parse_bar(message)
        .or_else(|| parse_percent_label(message))
        .or_else(|| parse_count(message))
        .or_else(|| parse_indeterminate_detail(message))
}

/// 兼容旧版或简洁百分比行：`转码进度: 40%` / `处理进度: 42.5% | ...`
fn parse_percent_label(message: &str) -> Option<Progress> {
    let (label, rest) = message.split_once("进度:")?;
    if label.is_empty() || !label.chars().all(char::is_alphanumeric) {
        return None;
    }
    let trimmed = rest.trim_start();
    let percent_end = trimmed.find('%')?;
    let number = trimmed[..percent_end].trim();
    let percent = number.parse::<f64>().ok()?;
    if !(0.0..=100.0).contains(&percent) {
        return None;
    }
    Some(Progress {
        percent: Some(percent),
        detail: detail(&trimmed[percent_end + '%'.len_utf8()..]),
    })
}

/// 无总量的心跳状态行：`压缩中 已写 12.5MB（输入共 80.0MB）`、`处理中 已输出 00:12:30`
fn parse_indeterminate_detail(message: &str) -> Option<Progress> {
    let (label, rest) = message.split_once("中 ")?;
    if label.is_empty() || !label.chars().all(char::is_alphanumeric) {
        return None;
    }
    let detail_text = rest.trim();
    if detail_text.starts_with("已写 ") || detail_text.starts_with("已输出 ") {
        return Some(Progress {
            percent: None,
            detail: detail_text.to_string(),
        });
    }
    None
}

/// `压缩中 ███░░ 25.0% | … | …`：以「中」结尾的动作名、空格、进度条、空格、百分比
fn parse_bar(message: &str) -> Option<Progress> {
    let percent_end = message.find('%')?;
    let head = &message[..percent_end];
    let number = head.trim_end().rsplit(' ').next()?;
    let percent = number.parse::<f64>().ok()?;
    let before_number = head[..head.len() - number.len()].trim_end();
    let bar = before_number.trim_end_matches(|character| BAR_CHARACTERS.contains(&character));
    if bar.len() == before_number.len() {
        return None;
    }
    if !bar.ends_with("中 ") {
        return None;
    }
    Some(Progress {
        percent: Some(percent),
        detail: detail(&message[percent_end + '%'.len_utf8()..]),
    })
}

/// `解压中: 3/10 个文件，已处理 1.2MB`：以「中」结尾的动作名、冒号、`已处理/总数`、明细。
/// 动作名只认汉字与字母数字、明细必须以「数/数」开头——「跳过已存在: /tmp/解压中: x」这种带路径的日志不算进度
fn parse_count(message: &str) -> Option<Progress> {
    let (label, rest) = message.split_once("中: ")?;
    if label.is_empty() || !label.chars().all(char::is_alphanumeric) {
        return None;
    }
    let counts = rest.trim_start().split(' ').next()?;
    let (done, total) = counts.split_once('/')?;
    if done.is_empty()
        || total.is_empty()
        || !done
            .bytes()
            .chain(total.bytes())
            .all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    Some(Progress {
        percent: None,
        detail: rest.trim().to_string(),
    })
}

/// 百分比后面的部分：`| 500.0MB/2.0GB | 100.0MB/s` → `500.0MB/2.0GB · 100.0MB/s`（空白收拢、首尾干净）
fn detail(tail: &str) -> String {
    let flattened: String = tail
        .split_whitespace()
        .map(|piece| piece.replace('|', "·"))
        .collect::<Vec<String>>()
        .join(" ");
    flattened.trim().trim_start_matches("· ").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 带进度条的那一行：百分比与各段明细
    #[test]
    fn bar_line_gives_percent_and_detail() {
        let progress = parse("压缩中 █████████████░░░░░░░░░░░░░░ 45.0% | 900.0MB/2.0GB | 180.0MB/s | 3/48 文件 | 剩余 6秒")
      .expect("是进度行");
        assert_eq!(progress.percent, Some(45.0));
        assert_eq!(
            progress.detail,
            "900.0MB/2.0GB · 180.0MB/s · 3/48 文件 · 剩余 6秒"
        );

        // 刻录做镜像的那一行没有「文件」一段
        let progress = parse(
            "生成镜像中 █░░░░░░░░░░░░░░░░░░░░░░░░░░ 4.2% | 40.0MB/921.6MB | 80.0MB/s | 剩余 11秒",
        )
        .expect("是进度行");
        assert_eq!(progress.percent, Some(4.2));
        assert_eq!(progress.detail, "40.0MB/921.6MB · 80.0MB/s · 剩余 11秒");

        // 速度还算不出来时没有剩余时间那一段；没有竖线后面的内容时明细为空
        let progress = parse("解压中 ██░░░░░░░░░░░░░░░░░░░░░░░░ 8.3% | 1.0KB/12.0KB | 1/12 文件")
            .expect("是进度行");
        assert_eq!(progress.detail, "1.0KB/12.0KB · 1/12 文件");
        let progress = parse("压缩中 ███░░░░░░░░░░░░░░░░░░░░░ 12.5%").expect("是进度行");
        assert_eq!(progress.detail, "");
        assert_eq!(progress.percent, Some(12.5));
    }

    /// 无总量的那一行：只有明细，没有百分比
    #[test]
    fn count_line_has_detail_only() {
        let progress = parse("解压中: 3/10 个文件，已处理 1.2MB").expect("是进度行");
        assert_eq!(progress.percent, None);
        assert_eq!(progress.detail, "3/10 个文件，已处理 1.2MB");

        let sevenz_progress = parse("压缩中 已写 12.5MB（输入共 80.0MB）").expect("是 7z 进度行");
        assert_eq!(sevenz_progress.percent, None);
        assert_eq!(sevenz_progress.detail, "已写 12.5MB（输入共 80.0MB）");

        let stream_progress = parse("处理中 已输出 00:12:30").expect("是未知时长媒体心跳");
        assert_eq!(stream_progress.percent, None);
        assert_eq!(stream_progress.detail, "已输出 00:12:30");

        let legacy_media = parse("转码进度: 40%").expect("兼容旧版转码进度行");
        assert_eq!(legacy_media.percent, Some(40.0));
        assert_eq!(legacy_media.detail, "");
    }

    /// 别的日志不是进度：文件名里带「中」和百分号、路径里带「解压中:」、普通提示
    #[test]
    fn other_log_lines_are_not_progress() {
        for message in [
            "zpack compress 开始执行",
            "条目名按 GBK 解码: \"ÖÐÎÄ\" -> \"压缩中\"",
            "跳过已存在: /tmp/解压中: x.txt",
            "生成镜像中: /a/b",
            "压缩完成 100%",
            "分卷 /tmp/out.zip.001: 65536 字节",
            "100% 中奖",
        ] {
            assert_eq!(parse(message), None, "{message}");
        }
    }
}
