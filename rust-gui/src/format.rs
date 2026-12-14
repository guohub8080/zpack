//! 给人看的写法：体积、用时。全 GUI 一处，别处不要各写各的。

/// 体积的单位
const SIZE_UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

/// 一档体积是 1024
const SIZE_STEP: f64 = 1024.0;

/// 人读体积：整数位不带小数（`3GB` / `5MB`），否则一位小数（`2.3MB`）；数字与单位之间不留空格
pub(crate) fn human_size(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit_index = 0;
    while value >= SIZE_STEP && unit_index < SIZE_UNITS.len() - 1 {
        value /= SIZE_STEP;
        unit_index += 1;
    }
    if unit_index == 0 {
        return format!("{bytes}{}", SIZE_UNITS[0]);
    }
    // 先按一位小数取整；取整后进到下一档（1023.96KB → 1024.0KB → 1MB）
    let mut rounded = (value * 10.0).round() / 10.0;
    while rounded >= SIZE_STEP && unit_index < SIZE_UNITS.len() - 1 {
        rounded /= SIZE_STEP;
        unit_index += 1;
    }
    if rounded == rounded.trunc() {
        format!("{:.0}{}", rounded, SIZE_UNITS[unit_index])
    } else {
        format!("{rounded:.1}{}", SIZE_UNITS[unit_index])
    }
}

/// 一分钟的秒数
const SECONDS_PER_MINUTE: u64 = 60;

/// 一小时的秒数
const SECONDS_PER_HOUR: u64 = 3600;

/// 人读用时：`6秒`、`1分20秒`、`2小时5分`。不足一秒按一秒算
pub(crate) fn human_duration(seconds: f64) -> String {
    let total = seconds.ceil().max(1.0) as u64;
    if total < SECONDS_PER_MINUTE {
        return format!("{total}秒");
    }
    if total < SECONDS_PER_HOUR {
        return format!(
            "{}分{}秒",
            total / SECONDS_PER_MINUTE,
            total % SECONDS_PER_MINUTE
        );
    }
    format!(
        "{}小时{}分",
        total / SECONDS_PER_HOUR,
        (total % SECONDS_PER_HOUR) / SECONDS_PER_MINUTE
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 整数位不带小数、否则一位小数、数字与单位之间不留空格；取整后进位
    #[test]
    fn size_drops_the_decimal_when_whole() {
        assert_eq!(human_size(0), "0B");
        assert_eq!(human_size(1023), "1023B");
        assert_eq!(human_size(1024), "1KB");
        assert_eq!(human_size(3 * 1024 * 1024 * 1024), "3GB");
        assert_eq!(human_size(2_400_000), "2.3MB");
        assert_eq!(human_size(1536), "1.5KB");
        assert_eq!(human_size(5 * 1024 * 1024), "5MB");
    }

    /// 取整后进到下一档
    #[test]
    fn size_carries_into_the_next_unit() {
        // 1023.96KB：按一位小数取整是 1024.0KB，进成 1MB
        let almost = (1023.96 * SIZE_STEP) as u64;
        assert_eq!(human_size(almost), "1MB");
        assert_eq!(human_size(1024 * 1024 * 1024), "1GB");
    }

    /// 用时：秒、分秒、小时分
    #[test]
    fn duration_reads_naturally() {
        assert_eq!(human_duration(0.2), "1秒");
        assert_eq!(human_duration(6.0), "6秒");
        assert_eq!(human_duration(80.0), "1分20秒");
        assert_eq!(human_duration(60.0), "1分0秒");
        assert_eq!(human_duration(7500.0), "2小时5分");
    }
}
