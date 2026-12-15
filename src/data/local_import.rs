//! 本地数据文件导入。
//!
//! 支持两种来源、三种界面格式（见 [`ImportFormat`]）：
//! - 通达信导出 TXT/XLS：GBK 编码、tab 分隔、两行头（标题 + 中文表头），
//!   日期 `YYYY/MM/DD` 或盘中 `YYYY/MM/DD-HH:MM`；数据行会在 6 个基础列后
//!   附加数量不定的用户指标列（如 VOL.MAVOL/MACD），仅取前 6 列；
//! - MT4/MT5 导出 CSV：无表头 `YYYY.MM.DD,HH:MM,开,高,低,收,量` 七列，
//!   周期由起始几根 K 线的相邻间隔识别，品种代码按与内容一致的文件名周期后缀剥离。
//!
//! 无时区的本地时间统一按 UTC+8 解释，保证跨平台显示一致。
//! 单个导入文件限制为 64 MiB，所有格式的相邻时间戳必须严格递增。

use std::io::Read;
use std::path::Path;

use thiserror::Error;
use time::Weekday;
use time::format_description::StaticFormatDescription;
use time::macros::format_description;
use time::{Date, PlainDateTime, Time};

use super::truncate_utf8_with_note;
use crate::model::market::{Candle, IntervalId, TimePrecision};
use crate::model::timestamp::{UTC8_OFFSET_SECONDS, date_from_ymd, month_number, ts_date_utc8};

const MAX_IMPORT_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// 通达信日期 `YYYY/MM/DD`；年、月、日不强制补零，1 位也接受。
const TDX_DATE: StaticFormatDescription =
    format_description!("[year padding:none]/[month padding:none]/[day padding:none]");
/// 通达信盘中时间：`YYYY/MM/DD-HH:MM` 或 `YYYY/MM/DD HH:MM`。
const TDX_TIME_DASH: StaticFormatDescription = format_description!(
    "[year padding:none]/[month padding:none]/[day padding:none]-[hour padding:none]:[minute padding:none]"
);
const TDX_TIME_SPACE: StaticFormatDescription = format_description!(
    "[year padding:none]/[month padding:none]/[day padding:none] [hour padding:none]:[minute padding:none]"
);
/// MT4 日期 `YYYY.MM.DD`。
const MT4_DATE: StaticFormatDescription =
    format_description!("[year padding:none].[month padding:none].[day padding:none]");
/// MT4 时间 `HH:MM:SS` 或 `HH:MM`。
const MT4_TIME_SECONDS: StaticFormatDescription =
    format_description!("[hour padding:none]:[minute padding:none]:[second padding:none]");
const MT4_TIME_MINUTE: StaticFormatDescription =
    format_description!("[hour padding:none]:[minute padding:none]");

/// 本地数据导入格式（弹出菜单项，决定文件对话框的标题与扩展名过滤）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportFormat {
    TdxTxt,
    TdxXls,
    Mt4Csv,
}

impl ImportFormat {
    /// 弹出菜单项顺序。
    pub const ALL: [ImportFormat; 3] = [Self::TdxTxt, Self::TdxXls, Self::Mt4Csv];

    pub fn label(self) -> &'static str {
        match self {
            Self::TdxTxt => "通达信 TXT 文件",
            Self::TdxXls => "通达信 XLS 文件",
            Self::Mt4Csv => "MT4 CSV 文件",
        }
    }

    /// 文件对话框标题。
    pub fn dialog_title(self) -> &'static str {
        match self {
            Self::TdxTxt => "选择通达信 TXT 文件",
            Self::TdxXls => "选择通达信 XLS 文件",
            Self::Mt4Csv => "选择 MT4 CSV 文件",
        }
    }

    /// 文件扩展名过滤。
    pub fn extension(self) -> &'static str {
        match self {
            Self::TdxTxt => "txt",
            Self::TdxXls => "xls",
            Self::Mt4Csv => "csv",
        }
    }

    /// 该格式导出文件的文本编码。
    fn encoding(self) -> TextEncoding {
        match self {
            Self::TdxTxt | Self::TdxXls => TextEncoding::Gb18030,
            Self::Mt4Csv => TextEncoding::Utf8OrGb18030,
        }
    }
}

/// 按格式导入一个本地数据文件的完整结果。
#[derive(Debug, Clone)]
pub struct ImportedData {
    pub candles: Vec<Candle>,
    pub time_precision: TimePrecision,
    /// 品种代码：通达信取标题行括号内（缺省退回文件名主干）；
    /// MT4 仅在与内容周期一致时去掉文件名周期后缀（保留原大小写）。
    pub code: String,
    /// 品种名称：仅通达信标题行提供。
    pub name: Option<String>,
    /// 周期：由起始几根 K 线的相邻间隔识别（任一对满足条件即可）；
    /// 无法确认或不支持时为 [`IntervalId::Custom`]（显示“未定义”）。
    pub interval: IntervalId,
}

#[derive(Debug, Error)]
pub enum LocalImportError {
    #[error("空文件或没有有效数据行")]
    Empty,
    #[error("文件格式不符：{0}")]
    BadFormat(String),
    #[error("第 {line} 行：{message}")]
    Row { line: usize, message: String },
    #[error("读取文件失败：{0}")]
    Io(String),
    #[error("{}", too_large_message(*limit))]
    TooLarge { limit: u64 },
}

/// [`LocalImportError::TooLarge`] 的提示文案：上限恰为整数 MiB 时按 MiB 表述（与其余提示一致），
/// 否则退回字节数。
fn too_large_message(limit: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    if limit.is_multiple_of(MIB) {
        format!("导入文件超过 {} MiB 保护上限", limit / MIB)
    } else {
        format!("文件超过 {limit} 字节导入保护上限")
    }
}

fn parse_num(field: Option<&str>, line: usize, name: &str) -> Result<f64, LocalImportError> {
    let raw = field.unwrap_or("").trim();
    raw.parse::<f64>().map_err(|_| LocalImportError::Row {
        line,
        message: format!(
            "{name} 不是合法数字（“{}”）",
            truncate_utf8_with_note(raw, 32)
        ),
    })
}

// ---------------------------------------------------------------------------
// 通达信 / MT4 导入
// ---------------------------------------------------------------------------

/// 文本解码策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextEncoding {
    /// 通达信路径：直接按 GB18030（GBK 官方超集）解码。
    Gb18030,
    /// MT4 路径：先尝试严格 UTF-8，失败再回退 GB18030（兼容经纪商本地化字符）。
    Utf8OrGb18030,
}

fn decode_text(bytes: &[u8], encoding: TextEncoding) -> String {
    if encoding == TextEncoding::Utf8OrGb18030
        && let Ok(s) = std::str::from_utf8(bytes)
    {
        return s.to_owned();
    }
    let (decoded, _, _) = encoding_rs::GB18030.decode(bytes);
    decoded.into_owned()
}

fn read_import_bytes(path: &Path, limit: u64) -> Result<Vec<u8>, LocalImportError> {
    let file = std::fs::File::open(path)
        .map_err(|e| LocalImportError::Io(format!("{}（{e}）", path.display())))?;
    if file
        .metadata()
        .map_err(|e| LocalImportError::Io(format!("{}（{e}）", path.display())))?
        .len()
        > limit
    {
        return Err(LocalImportError::TooLarge { limit });
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| LocalImportError::Io(format!("{}（{e}）", path.display())))?;
    if bytes.len() as u64 > limit {
        return Err(LocalImportError::TooLarge { limit });
    }
    Ok(bytes)
}

/// 按格式导入一个本地数据文件：读字节 → 解码 → 解析 → 推断品种与周期。
pub fn load_import_file(
    path: &Path,
    format: ImportFormat,
) -> Result<ImportedData, LocalImportError> {
    let bytes = read_import_bytes(path, MAX_IMPORT_FILE_BYTES)?;
    let filename = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "data".to_owned());
    match format {
        ImportFormat::TdxTxt | ImportFormat::TdxXls => {
            let text = decode_text(&bytes, format.encoding());
            let (candles, meta, time_precision) = parse_tdx(&text)?;
            // 标题行缺括号代码时退回文件名主干（如「999999」）。
            let (name, code) = meta
                .map(|(name, code)| (Some(name), code))
                .unwrap_or_else(|| (None, filename_stem(&filename).to_owned()));
            let interval = infer_tdx_interval(&candles, time_precision);
            Ok(ImportedData {
                candles,
                time_precision,
                code,
                name,
                interval,
            })
        }
        ImportFormat::Mt4Csv => {
            let text = decode_text(&bytes, format.encoding());
            let candles = parse_mt4(&text)?;
            let interval = infer_mt4_interval(&candles);
            let code = mt_code_from_stem(filename_stem(&filename), interval);
            Ok(ImportedData {
                candles,
                time_precision: TimePrecision::DateTime,
                code,
                name: None,
                interval,
            })
        }
    }
}

/// 去掉最后一个扩展名的文件名主干。
fn filename_stem(filename: &str) -> &str {
    filename
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(filename)
}

/// 本地文件解析产物：K线序列 + 可选（名称, 代码）元信息 + 原始时间精度。
pub type ParsedCandles = (Vec<Candle>, Option<(String, String)>, TimePrecision);

/// 解析通达信导出文本，返回（K线序列, (名称, 代码), 原始时间精度）。
///
/// 格式：第 1 行标题（如「上证指数 (999999)」），第 2 行中文表头，
/// 数据行 tab 分隔至少 6 列（时间/开/高/低/收/量之后可带数量不定的用户指标列，
/// 一律忽略）；前两行行尾多一个 `\r`，字段带对齐空格、行尾多一个 tab。
pub fn parse_tdx(text: &str) -> Result<ParsedCandles, LocalImportError> {
    if text.trim().is_empty() {
        return Err(LocalImportError::Empty);
    }
    // 行尾可能多一个 \r（\r\r\n），全部剥掉。
    let mut lines = text.split('\n').map(|line| line.trim_end_matches('\r'));

    let title = lines.next().unwrap_or("").trim().to_owned();
    let meta = tdx_title_meta(&title);

    let header = lines.next().unwrap_or("");
    if !header.contains("时间") || !header.contains("成交量") {
        return Err(LocalImportError::BadFormat(
            "缺少通达信中文表头行（时间/开盘/…/成交量），所选文件可能不是通达信导出".to_owned(),
        ));
    }

    let mut out: Vec<Candle> = Vec::new();
    let mut prev_time: Option<i64> = None;
    let mut time_precision = TimePrecision::Date;
    for (offset, raw) in lines.enumerate() {
        let line_no = offset + 3; // 数据行从第 3 行开始计数
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            continue; // 文件尾元信息行（如「#数据来源:…」）
        }
        // 用户指标列数量不定，列数校验只能放宽为 ≥ 6；按位置取前 6 个基础列，
        // 其后附加列（含中间的空指标列）与行尾多余 tab 一律忽略。
        let fields: Vec<&str> = line.splitn(7, '\t').map(str::trim).collect();
        if fields.len() < 6 {
            return Err(LocalImportError::Row {
                line: line_no,
                message: format!(
                    "通达信数据行至少应为 6 列（时间/开/高/低/收/量），实际为 {}",
                    fields.len()
                ),
            });
        }
        let (time, row_precision) = parse_tdx_time(fields[0]).ok_or(LocalImportError::Row {
            line: line_no,
            message: "时间无法解析，支持 YYYY/MM/DD 或 YYYY/MM/DD-HH:MM".to_owned(),
        })?;
        if row_precision == TimePrecision::DateTime {
            time_precision = TimePrecision::DateTime;
        }
        let open = parse_num(Some(fields[1]), line_no, "开盘")?;
        let high = parse_num(Some(fields[2]), line_no, "最高")?;
        let low = parse_num(Some(fields[3]), line_no, "最低")?;
        let close = parse_num(Some(fields[4]), line_no, "收盘")?;
        let volume = parse_num(Some(fields[5]), line_no, "成交量")?;

        let candle = Candle {
            time,
            open,
            high,
            low,
            close,
            volume: Some(volume),
        };
        validate_candle(candle, line_no)?;
        if let Some(prev) = prev_time
            && time <= prev
        {
            return Err(LocalImportError::Row {
                line: line_no,
                message: "时间必须严格递增".to_owned(),
            });
        }
        prev_time = Some(time);
        out.push(candle);
    }

    if out.is_empty() {
        return Err(LocalImportError::Empty);
    }
    Ok((out, meta, time_precision))
}

/// 从通达信标题行提取（名称, 代码），如「上证指数 (999999)」→ ("上证指数", "999999")；
/// 无括号代码时返回 None。
fn tdx_title_meta(title: &str) -> Option<(String, String)> {
    let open = title.rfind('(')?;
    let close = open + title[open..].find(')')?;
    let code = title[open + 1..close].trim();
    if code.is_empty() {
        return None;
    }
    Some((title[..open].trim().to_owned(), code.to_owned()))
}

/// 通达信时间字段：`YYYY/MM/DD` 或盘中 `YYYY/MM/DD-HH:MM`；按 UTC+8 解释。
fn parse_tdx_time(raw: &str) -> Option<(i64, TimePrecision)> {
    let s = raw.trim();
    let date_time = PlainDateTime::parse(s, &TDX_TIME_DASH)
        .or_else(|_| PlainDateTime::parse(s, &TDX_TIME_SPACE))
        .ok();
    if let Some(local) = date_time {
        return Some((utc8_timestamp(local), TimePrecision::DateTime));
    }
    let date = Date::parse(s, &TDX_DATE).ok()?;
    Some((utc8_timestamp(date.midnight()), TimePrecision::Date))
}

/// 无时区的 UTC+8 时刻换算成 Unix 时间戳：先按 UTC 取时间戳，再减去 8 小时。
fn utc8_timestamp(local: PlainDateTime) -> i64 {
    local.assume_utc().unix_timestamp() - i64::from(UTC8_OFFSET_SECONDS)
}

/// 解析 MT4/MT5 导出 CSV（无表头七列：`YYYY.MM.DD,HH:MM,开,高,低,收,量`）。
pub fn parse_mt4(text: &str) -> Result<Vec<Candle>, LocalImportError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Err(LocalImportError::Empty);
    }
    let mut out: Vec<Candle> = Vec::new();
    let mut prev_time: Option<i64> = None;
    for (offset, raw) in text.split('\n').enumerate() {
        let line_no = offset + 1;
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.splitn(8, ',').map(str::trim).collect();
        if fields.len() != 7 {
            let actual = if fields.len() == 8 {
                "超过 7 列".to_owned()
            } else {
                format!("{} 列", fields.len())
            };
            return Err(LocalImportError::Row {
                line: line_no,
                message: format!(
                    "MT4 数据行应为 7 列（日期,时间,开,高,低,收,量），实际列数：{actual}"
                ),
            });
        }
        let time = parse_mt4_time(fields[0], fields[1]).ok_or(LocalImportError::Row {
            line: line_no,
            message: "时间无法解析，应为 YYYY.MM.DD,HH:MM[:SS]".to_owned(),
        })?;
        let open = parse_num(fields.get(2).copied(), line_no, "open")?;
        let high = parse_num(fields.get(3).copied(), line_no, "high")?;
        let low = parse_num(fields.get(4).copied(), line_no, "low")?;
        let close = parse_num(fields.get(5).copied(), line_no, "close")?;
        let volume = parse_num(fields.get(6).copied(), line_no, "volume")?;

        let candle = Candle {
            time,
            open,
            high,
            low,
            close,
            volume: Some(volume),
        };
        validate_candle(candle, line_no)?;
        if let Some(prev) = prev_time
            && time <= prev
        {
            return Err(LocalImportError::Row {
                line: line_no,
                message: "时间必须严格递增".to_owned(),
            });
        }
        prev_time = Some(time);
        out.push(candle);
    }

    if out.is_empty() {
        return Err(LocalImportError::Empty);
    }
    Ok(out)
}

/// MT4 时间两列：日期 `YYYY.MM.DD` + `HH:MM[:SS]`；按 UTC+8 解释。
fn parse_mt4_time(date: &str, time: &str) -> Option<i64> {
    let date = Date::parse(date.trim(), &MT4_DATE).ok()?;
    let time = time.trim();
    let time = Time::parse(time, &MT4_TIME_SECONDS)
        .or_else(|_| Time::parse(time, &MT4_TIME_MINUTE))
        .ok()?;
    Some(utc8_timestamp(date.with_time(time)))
}

fn intraday_interval(start: i64, end: i64) -> Option<IntervalId> {
    let seconds = end.checked_sub(start)?;
    if seconds <= 0 || seconds >= 86_400 || seconds % 60 != 0 {
        return None;
    }
    IntervalId::from_minutes(seconds / 60)
}

fn months_between(later: Date, earlier: Date) -> i32 {
    (later.year() - earlier.year()) * 12 + i32::from(u8::from(later.month()))
        - i32::from(u8::from(earlier.month()))
}

/// 两个日期相差的天数（`later - earlier`）。
fn days_between(earlier: Date, later: Date) -> i32 {
    later.to_julian_day() - earlier.to_julian_day()
}

fn last_workday(year: i32, month: u32) -> Option<Date> {
    let (next_year, next_month) = if month == 12 {
        (year.checked_add(1)?, 1)
    } else {
        (year, month.checked_add(1)?)
    };
    let mut date = date_from_ymd(next_year, next_month, 1)?.previous_day()?;
    while matches!(date.weekday(), Weekday::Saturday | Weekday::Sunday) {
        date = date.previous_day()?;
    }
    Some(date)
}

/// 通达信周线：相邻两根相差恰好一周，且都以周五收盘打标。
fn is_tdx_week(first: Date, second: Date) -> bool {
    days_between(first, second) == 7
        && first.weekday() == Weekday::Friday
        && second.weekday() == Weekday::Friday
}

/// 通达信月线：相邻两个月，且都是各自月份的最后一个工作日。
fn is_tdx_month(first: Date, second: Date) -> bool {
    months_between(second, first) == 1
        && last_workday(first.year(), month_number(first.month())) == Some(first)
        && last_workday(second.year(), month_number(second.month())) == Some(second)
}

/// 周期识别考察的起始 K 线数。
///
/// 通达信导出的是最近 N 根，起点随时间移动。只看前两根时，日线从周五开始
/// （隔一个周末）或周线起点紧邻休市（如国庆）都会落到「未定义」，所以
/// 起始几根里只要有一对相邻 K 线满足条件就认定。
const INTERVAL_PROBE_BARS: usize = 6;

fn infer_tdx_interval(candles: &[Candle], precision: TimePrecision) -> IntervalId {
    let Some((first, second)) = candles.first().zip(candles.get(1)) else {
        return IntervalId::Custom;
    };
    if precision == TimePrecision::DateTime {
        return intraday_interval(first.time, second.time).unwrap_or(IntervalId::Custom);
    }
    let dates: Vec<Date> = candles
        .iter()
        .take(INTERVAL_PROBE_BARS)
        .filter_map(|candle| ts_date_utc8(candle.time))
        .collect();
    // 规则按日、周、月依次尝试：起始几根里只要有一对相邻 K 线满足条件就认定。
    let has_pair =
        |rule: fn(Date, Date) -> bool| dates.windows(2).any(|pair| rule(pair[0], pair[1]));
    if has_pair(|first, second| days_between(first, second) == 1) {
        return IntervalId::D1;
    }
    if has_pair(is_tdx_week) {
        return IntervalId::W1;
    }
    if has_pair(is_tdx_month) {
        return IntervalId::MO1;
    }
    IntervalId::Custom
}

fn infer_mt4_interval(candles: &[Candle]) -> IntervalId {
    let Some((first, second)) = candles.first().zip(candles.get(1)) else {
        return IntervalId::Custom;
    };
    if let Some(interval) = intraday_interval(first.time, second.time) {
        return interval;
    }
    let Some((first_date, second_date)) = ts_date_utc8(first.time).zip(ts_date_utc8(second.time))
    else {
        return IntervalId::Custom;
    };
    let days = days_between(first_date, second_date);
    if days == 1 {
        return IntervalId::D1;
    }
    if days == 7
        && first_date.weekday() == Weekday::Sunday
        && second_date.weekday() == Weekday::Sunday
    {
        return IntervalId::W1;
    }
    if months_between(second_date, first_date) == 1
        && first_date.day() == 1
        && second_date.day() == 1
    {
        return IntervalId::MO1;
    }
    IntervalId::Custom
}

/// 仅在尾部数字与内容周期一致时剥离周期后缀，其余情况保留完整文件名主干。
///
/// 固有歧义：`US30` 这类以数字结尾的品种代码，在内容恰为 30 分钟线时尾部 `30`
/// 与周期一致，会被当作后缀剥离而得到 `US`；内容为其他周期（如日线）时保留
/// `US30`。仅凭文件名无法区分这两种情况。
fn mt_code_from_stem(stem: &str, interval: IntervalId) -> String {
    let digits_end = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    let suffix_matches = stem[digits_end.len()..]
        .parse::<i64>()
        .ok()
        .and_then(IntervalId::from_minutes)
        .is_some_and(|suffix| suffix == interval);
    if !digits_end.is_empty() && suffix_matches {
        digits_end.to_owned()
    } else {
        stem.to_owned()
    }
}

/// K线合法性校验。
fn validate_candle(candle: Candle, line: usize) -> Result<(), LocalImportError> {
    if !candle.is_valid() {
        return Err(LocalImportError::Row {
            line,
            message: "数值非法（价格须为有限正数，须满足 high ≥ max(open,close)、low ≤ min(open,close)、volume ≥ 0）"
                .to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
