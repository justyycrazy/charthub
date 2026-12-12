//! Unix 时间戳与日期的换算和显示：一律按固定的 UTC+8，不读取系统时区。
//! 显示格式只有 [`TsFormat`] 列出的几种，不解析任意的格式串。

use time::format_description::StaticFormatDescription;
use time::macros::{format_description, offset};
use time::{Date, Month, OffsetDateTime, UtcOffset};

/// UTC+8 的秒偏移。
pub const UTC8_OFFSET_SECONDS: i32 = 8 * 3600;

/// UTC+8 固定时区。
pub const UTC8: UtcOffset = offset!(+8);

/// 收藏等配置里的日期，形如 `YYYY-MM-DD`；月、日不强制补零。
const ISO_DATE: StaticFormatDescription =
    format_description!("[year padding:none]-[month padding:none]-[day padding:none]");

/// Unix 时间戳的显示格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TsFormat {
    /// `YYYY-MM-DD`
    Date,
    /// `YYYY-MM`
    YearMonth,
    /// `YYYY-MM-DD HH:MM`
    Minute,
    /// `YYYY-MM-DD HH:MM:SS`
    Second,
    /// `YYYYMMDDHHMMSS`，备份文件名用。
    Compact,
    /// `MM-DD HH:MM`，分钟周期的横轴标签用。
    MonthDayMinute,
}

/// Unix 时间戳按 UTC+8 格式化；超出可表示的日期范围时返回「—」。
pub fn fmt_ts(ts: i64, format: TsFormat) -> String {
    let Some(instant) = utc8_instant(ts) else {
        return "—".to_owned();
    };
    let (year, month, day) = instant.to_calendar_date();
    let (hour, minute, second) = instant.to_hms();
    let (year, month) = (Year(year), u8::from(month));
    match format {
        TsFormat::Date => fmt_date(instant.date()),
        TsFormat::YearMonth => format!("{year}-{month:02}"),
        TsFormat::Minute => {
            format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02}")
        }
        TsFormat::Second => {
            format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
        }
        TsFormat::Compact => {
            format!("{year}{month:02}{day:02}{hour:02}{minute:02}{second:02}")
        }
        TsFormat::MonthDayMinute => format!("{month:02}-{day:02} {hour:02}:{minute:02}"),
    }
}

/// 年份的显示：至少四位、不足补零；负年份的位数不含符号（`-0001`）。
struct Year(i32);

impl std::fmt::Display for Year {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0 < 0 {
            write!(f, "-{:04}", self.0.unsigned_abs())
        } else {
            write!(f, "{:04}", self.0)
        }
    }
}

/// 时间戳在 UTC+8 的时刻：先平移 8 小时再按 UTC 取各字段。
/// 平移后超出可表示范围的输入（例如 9999 年的最后 8 小时）返回 `None`。
fn utc8_instant(ts: i64) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp(ts.checked_add(i64::from(UTC8_OFFSET_SECONDS))?).ok()
}

/// 时间戳对应的 UTC+8 日期（与 [`fmt_ts`] 显示一致）。
pub fn ts_date_utc8(ts: i64) -> Option<Date> {
    utc8_instant(ts).map(OffsetDateTime::date)
}

/// 当前 UTC+8 日期（与数据 / 状态栏日期口径一致）。
pub fn today_utc8() -> Date {
    OffsetDateTime::now_utc().to_offset(UTC8).date()
}

/// 当前 Unix 时间戳（秒）。
pub fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 由年、月（1～12）、日构造日期；不是有效日期时返回 `None`。
pub fn date_from_ymd(year: i32, month: u32, day: u32) -> Option<Date> {
    let month = u8::try_from(month)
        .ok()
        .and_then(|m| Month::try_from(m).ok())?;
    let day = u8::try_from(day).ok()?;
    Date::from_calendar_date(year, month, day).ok()
}

/// 月份的数字形式（1～12）。
pub fn month_number(month: Month) -> u32 {
    u32::from(u8::from(month))
}

/// 日期按 `YYYY-MM-DD` 格式化。
pub fn fmt_date(date: Date) -> String {
    let (year, month, day) = date.to_calendar_date();
    let month = u8::from(month);
    format!("{}-{month:02}-{day:02}", Year(year))
}

/// 解析 `YYYY-MM-DD` 日期（月、日不强制补零）；不是有效日期时返回 `None`。
pub fn parse_date(text: &str) -> Option<Date> {
    Date::parse(text, &ISO_DATE).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::{date, time};

    /// 2025-01-01 00:00:00 UTC，即 UTC+8 的 08:00。
    const TS: i64 = 1_735_689_600;

    #[test]
    fn ts_formats_render_in_utc8() {
        assert_eq!(fmt_ts(TS, TsFormat::Date), "2025-01-01");
        assert_eq!(fmt_ts(TS, TsFormat::YearMonth), "2025-01");
        assert_eq!(fmt_ts(TS, TsFormat::Minute), "2025-01-01 08:00");
        assert_eq!(fmt_ts(TS, TsFormat::Second), "2025-01-01 08:00:00");
        assert_eq!(fmt_ts(TS, TsFormat::Compact), "20250101080000");
        assert_eq!(fmt_ts(TS, TsFormat::MonthDayMinute), "01-01 08:00");
    }

    #[test]
    fn ts_formats_pad_each_field() {
        // 2003-02-05 03:04:05 UTC → 11:04:05（UTC+8）。
        let ts = 1_044_414_245;
        assert_eq!(fmt_ts(ts, TsFormat::Second), "2003-02-05 11:04:05");
        assert_eq!(fmt_ts(ts, TsFormat::Compact), "20030205110405");
        assert_eq!(fmt_ts(ts, TsFormat::MonthDayMinute), "02-05 11:04");
    }

    #[test]
    fn out_of_range_timestamps_render_as_placeholder() {
        // 平移 8 小时后恰好落在可表示范围两端的时间戳：最早一秒与最后一秒。
        let first =
            Date::MIN.midnight().assume_utc().unix_timestamp() - i64::from(UTC8_OFFSET_SECONDS);
        let last = Date::MAX
            .with_time(time!(23:59:59))
            .assume_utc()
            .unix_timestamp()
            - i64::from(UTC8_OFFSET_SECONDS);
        assert_eq!(fmt_ts(first, TsFormat::Date), "-9999-01-01");
        assert_eq!(fmt_ts(last, TsFormat::Second), "9999-12-31 23:59:59");
        for ts in [i64::MIN, first - 1, last + 1, i64::MAX] {
            assert_eq!(fmt_ts(ts, TsFormat::Date), "—", "{ts}");
            assert_eq!(fmt_ts(ts, TsFormat::Compact), "—", "{ts}");
        }
    }

    #[test]
    fn negative_years_keep_four_digits() {
        // 公元 0 年元旦零点（UTC+8）的前一秒落在公元前 1 年：年份补足四位。
        let epoch = -62_167_219_200 - i64::from(UTC8_OFFSET_SECONDS);
        assert_eq!(fmt_ts(epoch, TsFormat::Second), "0000-01-01 00:00:00");
        assert_eq!(fmt_ts(epoch - 1, TsFormat::Second), "-0001-12-31 23:59:59");
    }

    #[test]
    fn ts_date_follows_utc8_day_boundary() {
        // 2025-01-01 15:59:59 UTC 是 UTC+8 的 23:59:59，再加一秒进入次日。
        assert_eq!(
            ts_date_utc8(TS + 15 * 3600 + 3599),
            Some(date!(2025 - 01 - 01))
        );
        assert_eq!(
            ts_date_utc8(TS + 15 * 3600 + 3600),
            Some(date!(2025 - 01 - 02))
        );
        for ts in [i64::MIN, i64::MAX] {
            assert_eq!(ts_date_utc8(ts), None, "{ts}");
        }
    }

    #[test]
    fn today_is_the_current_utc8_date() {
        assert_eq!(today_utc8(), ts_date_utc8(now_ts()).unwrap());
    }

    #[test]
    fn date_construction_rejects_invalid_dates() {
        assert_eq!(date_from_ymd(2024, 2, 29), Some(date!(2024 - 02 - 29)));
        assert_eq!(date_from_ymd(2023, 2, 29), None);
        assert_eq!(date_from_ymd(2026, 0, 1), None);
        assert_eq!(date_from_ymd(2026, 13, 1), None);
        assert_eq!(date_from_ymd(2026, 4, 31), None);
        assert_eq!(date_from_ymd(2026, 4, 256), None);
        assert_eq!(date_from_ymd(2026, u32::MAX, 1), None);
        assert_eq!(date_from_ymd(10_000, 1, 1), None);
    }

    #[test]
    fn date_roundtrip_tolerates_unpadded_fields() {
        assert_eq!(parse_date("2026-01-01"), Some(date!(2026 - 01 - 01)));
        assert_eq!(parse_date("2026-1-1"), Some(date!(2026 - 01 - 01)));
        assert_eq!(parse_date("0001-01-01"), Some(date!(0001 - 01 - 01)));
        // 年份同样不强制补零。
        assert_eq!(parse_date("26-01-01"), Some(date!(0026 - 01 - 01)));
        for text in [
            " 2026-01-01",
            "2026-01-01 ",
            "2026/01/01",
            "2026-02-30",
            "2026-13-01",
            "2026-00-10",
            "2026-01-01x",
            "20260101",
            "",
        ] {
            assert_eq!(parse_date(text), None, "{text:?}");
        }
        assert_eq!(
            fmt_date(date!(2026 - 01 - 05)),
            "2026-01-05",
            "格式化始终补零"
        );
        assert_eq!(fmt_date(date!(0009 - 11 - 05)), "0009-11-05");
    }
}
