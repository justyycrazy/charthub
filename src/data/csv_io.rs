//! 本地数据文件导入。
//!
//! 支持两种来源、三种界面格式（见 [`ImportFormat`]）：
//! - 通达信导出 TXT/XLS：GBK 编码、tab 分隔、两行头（标题 + 中文表头），
//!   日期 `YYYY/MM/DD` 或盘中 `YYYY/MM/DD-HH:MM`；数据行会在 6 个基础列后
//!   附加数量不定的用户指标列（如 VOL.MAVOL/MACD），仅取前 6 列；
//! - MT4/MT5 导出 CSV：无表头 `YYYY.MM.DD,HH:MM,开,高,低,收,量` 七列，
//!   周期由前两行内容识别，品种代码按与内容一致的文件名周期后缀剥离。
//!
//! 无时区的本地时间统一按 UTC+8 解释，保证跨平台显示一致。
//! 单个导入文件限制为 64 MiB，所有格式的相邻时间戳必须严格递增。

use std::io::Read;
use std::path::Path;

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime};
use thiserror::Error;

use super::truncate_utf8_with_note;
use crate::model::market::{Candle, IntervalId, TimePrecision, UTC8_OFFSET_SECONDS, ts_date_utc8};

const MAX_IMPORT_FILE_BYTES: u64 = 64 * 1024 * 1024;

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
    /// 周期：由文件前两行内容保守识别；无法确认或不支持时为
    /// [`IntervalId::Custom`]（显示“未定义”）。
    pub interval: IntervalId,
}

#[derive(Debug, Error)]
pub enum CsvError {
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

/// [`CsvError::TooLarge`] 的提示文案：上限恰为整数 MiB 时按 MiB 表述（与其余提示一致），
/// 否则退回字节数。
fn too_large_message(limit: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    if limit.is_multiple_of(MIB) {
        format!("导入文件超过 {} MiB 保护上限", limit / MIB)
    } else {
        format!("文件超过 {limit} 字节导入保护上限")
    }
}

fn parse_num(field: Option<&str>, line: usize, name: &str) -> Result<f64, CsvError> {
    let raw = field.unwrap_or("").trim();
    raw.parse::<f64>().map_err(|_| CsvError::Row {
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

/// 文本解码：`prefer_gb18030` 为真直接按 GB18030（GBK 官方超集）解码（通达信路径）；
/// 否则先尝试严格 UTF-8，失败再回退 GB18030（MT4 路径，兼容经纪商本地化字符）。
fn decode_text(bytes: &[u8], prefer_gb18030: bool) -> String {
    if !prefer_gb18030 && let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }
    let (decoded, _, _) = encoding_rs::GB18030.decode(bytes);
    decoded.into_owned()
}

fn read_import_bytes(path: &Path, limit: u64) -> Result<Vec<u8>, CsvError> {
    let file = std::fs::File::open(path)
        .map_err(|e| CsvError::Io(format!("{}（{e}）", path.display())))?;
    if file
        .metadata()
        .map_err(|e| CsvError::Io(format!("{}（{e}）", path.display())))?
        .len()
        > limit
    {
        return Err(CsvError::TooLarge { limit });
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| CsvError::Io(format!("{}（{e}）", path.display())))?;
    if bytes.len() as u64 > limit {
        return Err(CsvError::TooLarge { limit });
    }
    Ok(bytes)
}

/// 按格式导入一个本地数据文件：读字节 → 解码 → 解析 → 推断品种与周期。
pub fn load_import_file(path: &Path, format: ImportFormat) -> Result<ImportedData, CsvError> {
    let bytes = read_import_bytes(path, MAX_IMPORT_FILE_BYTES)?;
    let filename = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "data".to_owned());
    match format {
        ImportFormat::TdxTxt | ImportFormat::TdxXls => {
            let text = decode_text(&bytes, true);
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
            let text = decode_text(&bytes, false);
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
pub fn parse_tdx(text: &str) -> Result<ParsedCandles, CsvError> {
    if text.trim().is_empty() {
        return Err(CsvError::Empty);
    }
    // 行尾可能多一个 \r（\r\r\n），全部剥掉。
    let mut lines = text.split('\n').map(|line| line.trim_end_matches('\r'));

    let title = lines.next().unwrap_or("").trim().to_owned();
    let meta = tdx_title_meta(&title);

    let header = lines.next().unwrap_or("");
    if !header.contains("时间") || !header.contains("成交量") {
        return Err(CsvError::BadFormat(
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
            return Err(CsvError::Row {
                line: line_no,
                message: format!(
                    "通达信数据行至少应为 6 列（时间/开/高/低/收/量），实际为 {}",
                    fields.len()
                ),
            });
        }
        let (time, row_precision) = parse_tdx_time(fields[0]).ok_or(CsvError::Row {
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
            return Err(CsvError::Row {
                line: line_no,
                message: "时间必须严格递增".to_owned(),
            });
        }
        prev_time = Some(time);
        out.push(candle);
    }

    if out.is_empty() {
        return Err(CsvError::Empty);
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
    for pattern in ["%Y/%m/%d-%H:%M", "%Y/%m/%d %H:%M"] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(s, pattern) {
            let timestamp = ndt.and_utc().timestamp() - UTC8_OFFSET_SECONDS as i64;
            return Some((timestamp, TimePrecision::DateTime));
        }
    }
    if let Ok(date) = NaiveDate::parse_from_str(s, "%Y/%m/%d") {
        let ndt = date.and_hms_opt(0, 0, 0)?;
        let timestamp = ndt.and_utc().timestamp() - UTC8_OFFSET_SECONDS as i64;
        return Some((timestamp, TimePrecision::Date));
    }
    None
}

/// 解析 MT4/MT5 导出 CSV（无表头七列：`YYYY.MM.DD,HH:MM,开,高,低,收,量`）。
pub fn parse_mt4(text: &str) -> Result<Vec<Candle>, CsvError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Err(CsvError::Empty);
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
            return Err(CsvError::Row {
                line: line_no,
                message: format!(
                    "MT4 数据行应为 7 列（日期,时间,开,高,低,收,量），实际列数：{actual}"
                ),
            });
        }
        let time = parse_mt4_time(fields[0], fields[1]).ok_or(CsvError::Row {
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
            return Err(CsvError::Row {
                line: line_no,
                message: "时间必须严格递增".to_owned(),
            });
        }
        prev_time = Some(time);
        out.push(candle);
    }

    if out.is_empty() {
        return Err(CsvError::Empty);
    }
    Ok(out)
}

/// MT4 时间两列：日期 `YYYY.MM.DD` + `HH:MM[:SS]`；按 UTC+8 解释。
fn parse_mt4_time(date: &str, time: &str) -> Option<i64> {
    let date = NaiveDate::parse_from_str(date.trim(), "%Y.%m.%d").ok()?;
    let t = time.trim();
    let time = NaiveTime::parse_from_str(t, "%H:%M:%S")
        .or_else(|_| NaiveTime::parse_from_str(t, "%H:%M"))
        .ok()?;
    Some(date.and_time(time).and_utc().timestamp() - UTC8_OFFSET_SECONDS as i64)
}

fn intraday_interval(start: i64, end: i64) -> Option<IntervalId> {
    let seconds = end.checked_sub(start)?;
    if seconds <= 0 || seconds >= 86_400 || seconds % 60 != 0 {
        return None;
    }
    IntervalId::from_minutes(seconds / 60)
}

fn months_between(later: NaiveDate, earlier: NaiveDate) -> i32 {
    (later.year() - earlier.year()) * 12 + later.month() as i32 - earlier.month() as i32
}

fn last_workday(year: i32, month: u32) -> Option<NaiveDate> {
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let mut date = NaiveDate::from_ymd_opt(next_year, next_month, 1)?.pred_opt()?;
    while matches!(date.weekday(), chrono::Weekday::Sat | chrono::Weekday::Sun) {
        date = date.pred_opt()?;
    }
    Some(date)
}

fn infer_tdx_interval(candles: &[Candle], precision: TimePrecision) -> IntervalId {
    let Some((first, second)) = candles.first().zip(candles.get(1)) else {
        return IntervalId::Custom;
    };
    if precision == TimePrecision::DateTime {
        return intraday_interval(first.time, second.time).unwrap_or(IntervalId::Custom);
    }
    let Some((first_date, second_date)) = ts_date_utc8(first.time).zip(ts_date_utc8(second.time))
    else {
        return IntervalId::Custom;
    };
    let days = (second_date - first_date).num_days();
    if days == 1 {
        return IntervalId::D1;
    }
    if days == 7
        && first_date.weekday() == chrono::Weekday::Fri
        && second_date.weekday() == chrono::Weekday::Fri
    {
        return IntervalId::W1;
    }
    if months_between(second_date, first_date) == 1
        && last_workday(first_date.year(), first_date.month()) == Some(first_date)
        && last_workday(second_date.year(), second_date.month()) == Some(second_date)
    {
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
    let days = (second_date - first_date).num_days();
    if days == 1 {
        return IntervalId::D1;
    }
    if days == 7
        && first_date.weekday() == chrono::Weekday::Sun
        && second_date.weekday() == chrono::Weekday::Sun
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
fn validate_candle(candle: Candle, line: usize) -> Result<(), CsvError> {
    if !candle.is_valid() {
        return Err(CsvError::Row {
            line,
            message: "数值非法（价格须为有限正数，须满足 high ≥ max(open,close)、low ≤ min(open,close)、volume ≥ 0）"
                .to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reachable_parsers_report_non_numeric_rows_with_line_numbers() {
        let tdx = "TEST (TEST)\n时间\t开盘\t最高\t最低\t收盘\t成交量\n2026/01/01\t1\t2\t0.5\t1.5\t10\n2026/01/02\tabc\t2\t0.5\t1.5\t10\n";
        assert!(matches!(
            parse_tdx(tdx),
            Err(CsvError::Row { line: 4, message }) if message.contains("开盘")
        ));

        let mt4 = "2026.01.01,00:00,1,2,0.5,1.5,10\n2026.01.02,00:00,abc,2,0.5,1.5,10\n";
        assert!(matches!(
            parse_mt4(mt4),
            Err(CsvError::Row { line: 2, message }) if message.contains("open")
        ));
    }

    #[test]
    fn reachable_parsers_reject_invalid_numbers_ohlc_and_decreasing_time() {
        let tdx_header = "TEST (TEST)\n时间\t开盘\t最高\t最低\t收盘\t成交量\n";
        let tdx_cases = [
            "2026/01/01\t10\t5\t11\t10.2\t10\n",
            "2026/01/01\t1\t2\t0.5\t1.5\t-1\n",
            "2026/01/01\tNaN\t2\t0.5\t1.5\t10\n",
            "2026/01/02\t1\t2\t0.5\t1.5\t10\n2026/01/01\t1\t2\t0.5\t1.5\t10\n",
        ];
        for rows in tdx_cases {
            assert!(
                matches!(
                    parse_tdx(&format!("{tdx_header}{rows}")),
                    Err(CsvError::Row { .. })
                ),
                "通达信非法数据应被拒绝：{rows}"
            );
        }

        let mt4_cases = [
            "2026.01.01,00:00,10,5,11,10.2,10\n",
            "2026.01.01,00:00,1,2,0.5,1.5,-1\n",
            "2026.01.01,00:00,NaN,2,0.5,1.5,10\n",
            "2026.01.02,00:00,1,2,0.5,1.5,10\n2026.01.01,00:00,1,2,0.5,1.5,10\n",
        ];
        for rows in mt4_cases {
            assert!(
                matches!(parse_mt4(rows), Err(CsvError::Row { .. })),
                "MT4 非法数据应被拒绝：{rows}"
            );
        }
    }

    #[test]
    fn rejects_blank_tdx_volume_with_line_number() {
        // 通达信导出必写成交量；空白不放行为未知成交量，而是带行号报错并中止导入。
        // 行尾 tab 会被裁掉：空白成交量后面要跟着附加列，才是 6 列以上的行。
        let header = "TEST (TEST)\n时间\t开盘\t最高\t最低\t收盘\t成交量\n";
        for blank in ["", "  "] {
            let rows = format!(
                "2026/01/01\t1\t2\t0.5\t1.5\t10\n2026/01/02\t1\t2\t0.5\t1.5\t{blank}\tMACD\n"
            );
            let error = parse_tdx(&format!("{header}{rows}")).expect_err("空白成交量应被拒绝");
            match error {
                CsvError::Row { line, message } => {
                    assert_eq!(line, 4, "blank={blank:?}");
                    assert!(message.contains("成交量"), "blank={blank:?}：{message}");
                }
                other => panic!("意外的错误类型：{other:?}"),
            }
        }

        // 空白成交量恰好是行尾最后一列：裁掉 tab 后只剩 5 列，同样带行号报错，只是归为列数不足。
        let error = parse_tdx(&format!("{header}2026/01/01\t1\t2\t0.5\t1.5\t\n"))
            .expect_err("只有 5 列的数据行应被拒绝");
        assert!(matches!(error, CsvError::Row { line: 3, .. }));
    }

    #[test]
    fn rejects_blank_mt4_volume_with_line_number() {
        // MT4 的 volume 同样必填；空白单元格保留为第 7 列，按行号报错而不是当作未知成交量。
        for blank in ["", " "] {
            let rows =
                format!("2026.01.01,00:00,1,2,0.5,1.5,10\n2026.01.02,00:00,1,2,0.5,1.5,{blank}\n");
            let error = parse_mt4(&rows).expect_err("空白 volume 应被拒绝");
            match error {
                CsvError::Row { line, message } => {
                    assert_eq!(line, 2, "blank={blank:?}");
                    assert!(message.contains("volume"), "blank={blank:?}：{message}");
                }
                other => panic!("意外的错误类型：{other:?}"),
            }
        }
    }

    #[test]
    fn import_file_size_limit_accepts_boundary_and_rejects_overflow() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("tmp");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!("csv_import_limit_{}.csv", std::process::id()));
        std::fs::write(&path, b"123456789").unwrap();
        let too_large = read_import_bytes(&path, 8);
        std::fs::write(&path, b"12345678").unwrap();
        let exact = read_import_bytes(&path, 8);
        let _ = std::fs::remove_file(&path);

        assert!(matches!(too_large, Err(CsvError::TooLarge { limit: 8 })));
        assert_eq!(exact.unwrap(), b"12345678");
    }

    #[test]
    fn too_large_display_uses_mib_for_whole_mib_limits() {
        let text = CsvError::TooLarge {
            limit: MAX_IMPORT_FILE_BYTES,
        }
        .to_string();
        assert!(text.contains("64 MiB"), "整数 MiB 应按 MiB 表述：{text}");

        let text = CsvError::TooLarge { limit: 8 }.to_string();
        assert!(text.contains("8 字节"), "非整数 MiB 退回字节：{text}");
        assert!(!text.contains("MiB"), "字节表述不应出现 MiB：{text}");
    }

    #[test]
    fn rejects_duplicate_timestamps_for_reachable_import_formats() {
        let tdx = "TEST (TEST)\n时间\t开盘\t最高\t最低\t收盘\t成交量\n2026/01/01\t1\t2\t0.5\t1.5\t10\n2026/01/01\t1\t2\t0.5\t1.5\t10\n";
        assert!(parse_tdx(tdx).is_err());

        let mt4 = "2026.01.01,00:00,1,2,0.5,1.5,10\n2026.01.01,00:00,1,2,0.5,1.5,10\n";
        assert!(parse_mt4(mt4).is_err());
    }

    // ---- 通达信 / MT4 导入（直接读取 samples/ 真实导出文件）----

    fn samples_path(rel: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("samples")
            .join(rel)
    }

    /// 以 UTC+8 约定构造期望时间戳（与解析器约定一致）。
    fn utc8(date: (i32, u32, u32), hms: (u32, u32, u32)) -> i64 {
        NaiveDate::from_ymd_opt(date.0, date.1, date.2)
            .unwrap()
            .and_hms_opt(hms.0, hms.1, hms.2)
            .unwrap()
            .and_utc()
            .timestamp()
            - UTC8_OFFSET_SECONDS as i64
    }

    fn candle_at(time: i64) -> Candle {
        Candle {
            time,
            open: 10.0,
            high: 11.0,
            low: 9.0,
            close: 10.5,
            volume: Some(1.0),
        }
    }

    #[test]
    fn imports_tdx_daily_sample() {
        let data = load_import_file(&samples_path("999999/日/999999.txt"), ImportFormat::TdxTxt)
            .expect("通达信日线应导入成功");
        assert_eq!(data.code, "999999");
        assert_eq!(data.name.as_deref(), Some("上证指数"));
        assert_eq!(data.interval, IntervalId::D1);
        assert_eq!(data.time_precision, TimePrecision::Date);
        assert!(
            data.candles.len() > 400,
            "日线样本应有 400+ 根，实际 {}",
            data.candles.len()
        );
        let first = data.candles[0];
        assert_eq!(first.time, utc8((2025, 3, 3), (0, 0, 0)));
        assert_eq!(first.open, 3328.40);
        assert_eq!(first.high, 3349.02);
        assert_eq!(first.low, 3304.59);
        assert_eq!(first.close, 3316.93);
        assert_eq!(first.volume, Some(502417856.0));
    }

    #[test]
    fn imports_tdx_intraday_sample_with_time() {
        let data = load_import_file(
            &samples_path("999999/45分/999999.txt"),
            ImportFormat::TdxTxt,
        )
        .expect("45分钟样本应导入成功");
        assert_eq!(data.interval, IntervalId::Custom);
        assert_eq!(data.time_precision, TimePrecision::DateTime);
        assert_eq!(data.candles[0].time, utc8((2026, 8, 7), (10, 15, 0)));
        assert_eq!(data.candles[0].close, 3907.99);
    }

    #[test]
    fn imports_tdx_sixty_minutes_from_content() {
        let data = load_import_file(
            &samples_path("999999/60分/999999.txt"),
            ImportFormat::TdxTxt,
        )
        .expect("60分钟样本应导入成功");
        assert_eq!(data.interval, IntervalId::M60);
        assert_eq!(data.time_precision, TimePrecision::DateTime);
    }

    #[test]
    fn imports_tdx_xls_as_text() {
        let txt = load_import_file(&samples_path("999999/日/999999.txt"), ImportFormat::TdxTxt)
            .expect("txt 应导入成功");
        let xls = load_import_file(&samples_path("999999/日/999999.xls"), ImportFormat::TdxXls)
            .expect("xls 伪 Excel 应按文本导入成功");
        assert_eq!(txt.candles, xls.candles);
    }

    #[test]
    fn imports_tdx_sample_with_indicator_columns() {
        // 通达信导出会附带用户指标列（VOL.MAVOL/MACD…，数量不定，且可能为空），
        // 解析只取前 6 个基础列，列数校验放宽为 ≥ 6。
        let data = load_import_file(&samples_path("159915/日/159915.txt"), ImportFormat::TdxTxt)
            .expect("带指标列的日线样本应导入成功");
        assert_eq!(data.code, "159915");
        assert_eq!(data.name.as_deref(), Some("创业板ETF易方达"));
        assert_eq!(data.interval, IntervalId::D1);
        let first = data.candles[0];
        assert_eq!(first.time, utc8((2025, 3, 4), (0, 0, 0)));
        assert_eq!(first.open, 2.131);
        assert_eq!(first.high, 2.151);
        assert_eq!(first.low, 2.120);
        assert_eq!(first.close, 2.149);
        assert_eq!(first.volume, Some(1075561600.0));
        let last = data.candles.last().unwrap();
        assert_eq!(last.time, utc8((2026, 11, 23), (0, 0, 0)));
        assert_eq!(last.close, 2.252);

        // xls 为同一份数据的 GBK 编码版本，解析结果应与 txt 完全一致。
        let xls = load_import_file(&samples_path("159915/日/159915.xls"), ImportFormat::TdxXls)
            .expect("带指标列的 xls 样本应导入成功");
        assert_eq!(xls.code, data.code);
        assert_eq!(xls.name, data.name);
        assert_eq!(xls.candles, data.candles);
    }

    #[test]
    fn rejects_tdx_row_with_too_few_columns() {
        let text = "上证指数 (999999)\r\r\n时间\t开盘\t最高\t最低\t收盘\t成交量\r\r\n 2025/03/03\t 10\t 11\t 9\t 10.5\r\n";
        let err = parse_tdx(text).expect_err("少于 6 列的数据行应失败");
        match err {
            CsvError::Row { line, message } => {
                assert_eq!(line, 3);
                assert!(message.contains("至少"), "提示应包含「至少」：{message}");
            }
            other => panic!("意外的错误类型：{other:?}"),
        }
    }

    #[test]
    fn imports_tdx_weekly_and_monthly() {
        let week = load_import_file(&samples_path("999999/周/999999.txt"), ImportFormat::TdxTxt)
            .expect("周线样本应导入成功");
        assert_eq!(week.interval, IntervalId::W1);
        assert_eq!(week.candles[0].time, utc8((2018, 9, 7), (0, 0, 0)));
        let month = load_import_file(&samples_path("999999/月/999999.txt"), ImportFormat::TdxTxt)
            .expect("月线样本应导入成功");
        assert_eq!(month.interval, IntervalId::MO1);
        assert_eq!(month.candles[0].time, utc8((1991, 12, 31), (0, 0, 0)));
        assert_eq!(month.candles[0].close, 292.75);
    }

    #[test]
    fn parses_tdx_fixture_with_double_cr_and_trailing_tab() {
        let text = "  上证指数 (600000)\r\r\n时间\t开盘\t最高\t最低\t收盘\t成交量\t\r\r\n 2025/03/03\t 10\t 11\t 9\t 10.5\t 100\t\r\n 2025/03/04\t 10.5\t 12\t 10\t 11\t 120\t\r\n";
        let (candles, meta, time_precision) =
            parse_tdx(text).expect("含 \\r\\r\\n 的样本应解析成功");
        assert_eq!(meta, Some(("上证指数".to_owned(), "600000".to_owned())));
        assert_eq!(time_precision, TimePrecision::Date);
        assert_eq!(candles.len(), 2);
        assert_eq!(candles[1].close, 11.0);
    }

    #[test]
    fn imports_mt4_csv_with_interval_from_content() {
        let daily = load_import_file(
            &samples_path("XAUUSDm/XAUUSDm1440.csv"),
            ImportFormat::Mt4Csv,
        )
        .expect("MT4 日线应导入成功");
        assert_eq!(daily.code, "XAUUSDm");
        assert_eq!(daily.interval, IntervalId::D1);
        assert_eq!(daily.time_precision, TimePrecision::DateTime);
        assert_eq!(daily.name, None);
        assert_eq!(daily.candles[0].time, utc8((2022, 2, 13), (0, 0, 0)));
        assert_eq!(daily.candles[0].open, 1855.608);
        assert_eq!(daily.candles[0].volume, Some(4308.0));

        let m5 = load_import_file(&samples_path("XAUUSDm/XAUUSDm5.csv"), ImportFormat::Mt4Csv)
            .expect("MT4 5分钟应导入成功");
        assert_eq!(m5.interval, IntervalId::M5);
        let weekly = load_import_file(
            &samples_path("XAUUSDm/XAUUSDm10080.csv"),
            ImportFormat::Mt4Csv,
        )
        .expect("MT4 周线应导入成功");
        assert_eq!(weekly.interval, IntervalId::W1);
        let monthly = load_import_file(
            &samples_path("XAUUSDm/XAUUSDm43200.csv"),
            ImportFormat::Mt4Csv,
        )
        .expect("MT4 月线应导入成功");
        assert_eq!(monthly.interval, IntervalId::MO1);
    }

    #[test]
    fn imports_all_eur_usd_samples_using_content_intervals() {
        let cases = [
            (5, IntervalId::M5, "EURUSDm"),
            (15, IntervalId::M15, "EURUSDm"),
            (30, IntervalId::M30, "EURUSDm"),
            (60, IntervalId::M60, "EURUSDm"),
            (240, IntervalId::M240, "EURUSDm"),
            (1440, IntervalId::D1, "EURUSDm"),
            (10080, IntervalId::Custom, "EURUSDm10080"),
            (43200, IntervalId::Custom, "EURUSDm43200"),
        ];
        for (suffix, interval, code) in cases {
            let data = load_import_file(
                &samples_path(&format!("EURUSDm/EURUSDm{suffix}.csv")),
                ImportFormat::Mt4Csv,
            )
            .expect("EURUSDm 样本应可导入");
            assert!(!data.candles.is_empty());
            assert_eq!(data.interval, interval, "suffix={suffix}");
            assert_eq!(data.code, code, "suffix={suffix}");
        }
    }

    #[test]
    fn eur_usd_small_auto_box_matches_precise_threshold_baseline() {
        let data = load_import_file(&samples_path("EURUSDm/EURUSDm5.csv"), ImportFormat::Mt4Csv)
            .expect("EURUSDm5 应可导入");
        let result = crate::charts::point_figure::compute_point_figure(
            &data.candles,
            crate::charts::point_figure::PointFigureParams {
                box_value: 0.0,
                reversal: 1,
            },
            5,
        )
        .expect("外汇自动小格值应可计算");
        assert_eq!(result.box_value, 0.000212);
        assert_eq!(result.columns.len(), 515);
        let cells: usize = result
            .columns
            .iter()
            .map(|column| column.cell_dirs.len())
            .sum();
        assert_eq!(cells, 1768);
        let highest = data
            .candles
            .iter()
            .map(|candle| candle.high)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(
            crate::charts::point_figure::level_price(result.max_level, result.box_value) <= highest
        );
    }

    #[test]
    fn eur_usd_m15_exact_grid_touches_match_decimal_baseline() {
        let data = load_import_file(&samples_path("EURUSDm/EURUSDm15.csv"), ImportFormat::Mt4Csv)
            .expect("EURUSDm15 应可导入");
        let result = crate::charts::point_figure::compute_point_figure(
            &data.candles,
            crate::charts::point_figure::PointFigureParams {
                box_value: 0.0,
                reversal: 1,
            },
            5,
        )
        .expect("外汇自动小格值应可计算");
        assert_eq!(result.box_value, 0.00055);
        assert_eq!(result.columns.len(), 297);
        let cells: usize = result
            .columns
            .iter()
            .map(|column| column.cell_dirs.len())
            .sum();
        assert_eq!(cells, 1019);
    }

    #[test]
    fn mt_code_suffix_requires_content_match() {
        assert_eq!(mt_code_from_stem("XAUUSDm5", IntervalId::M5), "XAUUSDm");
        assert_eq!(mt_code_from_stem("XAUUSDm5", IntervalId::D1), "XAUUSDm5");
        assert_eq!(
            mt_code_from_stem("XAUUSDm45", IntervalId::Custom),
            "XAUUSDm45"
        );
        assert_eq!(mt_code_from_stem("BTCUSDT", IntervalId::Custom), "BTCUSDT");

        // 固有歧义：品种代码自带的尾数恰等于内容周期时同样被剥离，仅凭文件名无法区分。
        assert_eq!(mt_code_from_stem("US30", IntervalId::M30), "US");
        assert_eq!(mt_code_from_stem("US30", IntervalId::D1), "US30");
    }

    #[test]
    fn mt4_intraday_interval_works_across_midnight() {
        let candles =
            parse_mt4("2026.01.01,23:55,10,11,9,10.5,1\n2026.01.02,00:00,10.5,11.5,10,11,2\n")
                .expect("跨午夜分钟数据应可解析");
        assert_eq!(infer_mt4_interval(&candles), IntervalId::M5);
    }

    #[test]
    fn single_row_and_unmatched_rules_return_custom() {
        let one = [candle_at(utc8((2024, 6, 7), (0, 0, 0)))];
        assert_eq!(
            infer_tdx_interval(&one, TimePrecision::Date),
            IntervalId::Custom
        );
        assert_eq!(infer_mt4_interval(&one), IntervalId::Custom);

        let weekend = [
            candle_at(utc8((2024, 6, 7), (0, 0, 0))),
            candle_at(utc8((2024, 6, 10), (0, 0, 0))),
        ];
        assert_eq!(
            infer_tdx_interval(&weekend, TimePrecision::Date),
            IntervalId::Custom
        );

        let not_month_end = [
            candle_at(utc8((2024, 4, 30), (0, 0, 0))),
            candle_at(utc8((2024, 5, 30), (0, 0, 0))),
        ];
        assert_eq!(
            infer_tdx_interval(&not_month_end, TimePrecision::Date),
            IntervalId::Custom
        );
    }

    #[test]
    fn renamed_files_use_content_intervals() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("tmp")
            .join(format!("interval_rename_{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let cases = [
            ("999999/日/999999.txt", ImportFormat::TdxTxt, IntervalId::D1),
            ("999999/周/999999.txt", ImportFormat::TdxTxt, IntervalId::W1),
            (
                "999999/月/999999.txt",
                ImportFormat::TdxTxt,
                IntervalId::MO1,
            ),
            (
                "999999/45分/999999.txt",
                ImportFormat::TdxTxt,
                IntervalId::Custom,
            ),
            (
                "999999/60分/999999.txt",
                ImportFormat::TdxTxt,
                IntervalId::M60,
            ),
            ("XAUUSDm/XAUUSDm5.csv", ImportFormat::Mt4Csv, IntervalId::M5),
            (
                "XAUUSDm/XAUUSDm1440.csv",
                ImportFormat::Mt4Csv,
                IntervalId::D1,
            ),
            (
                "XAUUSDm/XAUUSDm10080.csv",
                ImportFormat::Mt4Csv,
                IntervalId::W1,
            ),
            (
                "XAUUSDm/XAUUSDm43200.csv",
                ImportFormat::Mt4Csv,
                IntervalId::MO1,
            ),
        ];
        for (index, (relative, format, expected)) in cases.into_iter().enumerate() {
            let destination = directory.join(format!("archive-{index}.data"));
            std::fs::copy(samples_path(relative), &destination).unwrap();
            let imported = load_import_file(&destination, format).expect("改名文件应可导入");
            assert_eq!(imported.interval, expected, "文件：{relative}");
        }
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn from_minutes_maps_known_and_rejects_unknown() {
        assert_eq!(IntervalId::from_minutes(15), Some(IntervalId::M15));
        assert_eq!(IntervalId::from_minutes(240), Some(IntervalId::M240));
        assert_eq!(IntervalId::from_minutes(1440), Some(IntervalId::D1));
        assert_eq!(IntervalId::from_minutes(43200), Some(IntervalId::MO1));
        assert_eq!(IntervalId::from_minutes(45), None);
    }

    #[test]
    fn rejects_mt4_file_as_tdx() {
        let err = load_import_file(&samples_path("XAUUSDm/XAUUSDm5.csv"), ImportFormat::TdxTxt)
            .expect_err("喂错格式应失败");
        assert!(matches!(err, CsvError::BadFormat(_)));
    }

    #[test]
    fn mt4_utf8_bom_does_not_change_parsed_data() {
        let plain = "2026.01.01,00:00,1,2,0.5,1.5,10\n2026.01.02,00:00,1.5,2.5,1,2,20\n";
        let expected = parse_mt4(plain).expect("无 BOM 样本应解析");
        let actual = parse_mt4(&format!("\u{feff}{plain}")).expect("带 BOM 样本应解析");
        assert_eq!(actual, expected);
    }

    #[test]
    fn local_field_errors_and_delimiter_floods_are_bounded() {
        let raw = "x".repeat(1024 * 1024);
        let error = parse_mt4(&format!("2026.01.01,00:00,{raw},2,0.5,1.5,10\n"))
            .expect_err("超长非数字字段应失败");
        let text = error.to_string();
        assert!(text.len() < 256, "错误长度：{}", text.len());
        assert!(text.contains("已截断"));

        let flooded = format!("x{}x", ",".repeat(1 << 20));
        assert!(matches!(
            parse_mt4(&flooded),
            Err(CsvError::Row { line: 1, message }) if message.contains("超过 7 列")
        ));
    }

    #[test]
    fn tdx_extra_indicator_columns_remain_supported_with_bounded_split() {
        let text = format!(
            "TEST (TEST)\n时间\t开盘\t最高\t最低\t收盘\t成交量\n2026/01/01\t1\t2\t0.5\t1.5\t10{}",
            "\t".repeat(1 << 20)
        );
        let (candles, _, _) = parse_tdx(&text).expect("附加指标列应被忽略");
        assert_eq!(candles.len(), 1);
    }

    #[test]
    fn rejects_empty_tdx_and_mt4() {
        assert!(matches!(parse_tdx(""), Err(CsvError::Empty)));
        assert!(matches!(parse_mt4("   \r\n"), Err(CsvError::Empty)));
    }

    #[test]
    fn rejects_mt4_bad_row_with_line_number() {
        let err = parse_mt4("2026.11.11,12:20,1,1,1\n").expect_err("列数不足应失败");
        match err {
            CsvError::Row { line, message } => {
                assert_eq!(line, 1);
                assert!(message.contains("7 列"));
            }
            other => panic!("意外的错误类型：{other:?}"),
        }
    }
}
