//! 本地数据文件导入 / 导出。
//!
//! 导入支持三种格式（见 [`ImportFormat`]）：
//! - 标准 CSV：`time,open,high,low,close,volume` 表头；
//! - 通达信导出 TXT/XLS：GBK 编码、tab 分隔、两行头（标题 + 中文表头），
//!   日期 `YYYY/MM/DD` 或盘中 `YYYY/MM/DD-HH:MM`；数据行会在 6 个基础列后
//!   附加数量不定的用户指标列（如 VOL.MAVOL/MACD），仅取前 6 列；
//! - MT4/MT5 导出 CSV：无表头 `YYYY.MM.DD,HH:MM,开,高,低,收,量` 七列，
//!   周期与品种从文件名后缀推断（如 `XAUUSDm1440` → XAUUSDm + 日线）。
//!
//! 无时区的本地时间统一按 UTC+8 解释，保证导出再导入后的显示一致。

use std::path::Path;

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime};
use thiserror::Error;

use crate::hash::fnv1a64;
use crate::model::market::{Candle, IntervalId, TimePrecision, UTC8_OFFSET_SECONDS};

// 标准表头 CSV 不在导入菜单分发路径中；保留为后续「图表数据导出再导入」的解析层
//（见 IntervalId::ascii 的导出文件名约定）；保留该解析入口供后续导出再导入使用。
#[allow(dead_code)]
pub const EXPECTED_HEADER: [&str; 6] = ["time", "open", "high", "low", "close", "volume"];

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
    /// MT4 取文件名去掉尾部分钟数后缀（保留原大小写）。
    pub code: String,
    /// 品种名称：仅通达信标题行提供。
    pub name: Option<String>,
    /// 周期：MT4 从文件名后缀推断；无法识别时（含通达信——文件内无周期信息）
    /// 为 [`IntervalId::Custom`]（显示“未定义”）。
    pub interval: IntervalId,
}

#[derive(Debug, Error)]
pub enum CsvError {
    #[error("空文件或没有有效数据行")]
    Empty,
    #[error("表头必须为 time,open,high,low,close,volume，实际为：{0}")]
    #[allow(dead_code)]
    BadHeader(String),
    #[error("文件格式不符：{0}")]
    BadFormat(String),
    #[error("第 {line} 行：{message}")]
    Row { line: usize, message: String },
    #[error("读取文件失败：{0}")]
    Io(String),
}

/// 解析 CSV 文本为 OHLCV 序列。
#[allow(dead_code)]
pub fn parse_csv(text: &str) -> Result<Vec<Candle>, CsvError> {
    if text.trim().is_empty() {
        return Err(CsvError::Empty);
    }
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(false)
        .from_reader(text.as_bytes());

    let headers = reader
        .headers()
        .map_err(|e| CsvError::BadHeader(format!("<读取失败：{e}>")))?
        .iter()
        .map(|h| h.trim().to_lowercase())
        .collect::<Vec<_>>();
    if headers != EXPECTED_HEADER {
        return Err(CsvError::BadHeader(headers.join(",")));
    }

    let mut out: Vec<Candle> = Vec::new();
    let mut prev_time: Option<i64> = None;
    for (index, result) in reader.records().enumerate() {
        let record = match result {
            Ok(r) => r,
            Err(e) => {
                let line = e.position().map(|p| p.line() as usize).unwrap_or(index + 2);
                return Err(CsvError::Row {
                    line,
                    message: format!("解析失败（{e}）"),
                });
            }
        };
        if record.iter().all(|f| f.trim().is_empty()) {
            continue; // 忽略整行为空的行
        }
        if record.len() != EXPECTED_HEADER.len() {
            return Err(CsvError::Row {
                line: index + 2,
                message: format!("字段数量应为 6，实际为 {}", record.len()),
            });
        }
        let time = parse_time_field(record.get(0).unwrap_or("")).ok_or(CsvError::Row {
            line: index + 2,
            message: "时间无法解析，支持 YYYY-MM-DD HH:MM[:SS] 或 RFC3339".to_owned(),
        })?;
        let open = parse_num(record.get(1), index + 2, "open")?;
        let high = parse_num(record.get(2), index + 2, "high")?;
        let low = parse_num(record.get(3), index + 2, "low")?;
        let close = parse_num(record.get(4), index + 2, "close")?;
        let volume = parse_num(record.get(5), index + 2, "volume")?;

        let candle = Candle {
            time,
            open,
            high,
            low,
            close,
            volume: Some(volume),
        };
        if !candle.is_valid() {
            return Err(CsvError::Row {
                line: index + 2,
                message: "数值非法（价格须为有限正数，须满足 high ≥ max(open,close)、low ≤ min(open,close)、volume ≥ 0）"
                    .to_owned(),
            });
        }
        if let Some(prev) = prev_time {
            if time < prev {
                return Err(CsvError::Row {
                    line: index + 2,
                    message: "时间必须非递减".to_owned(),
                });
            }
        }
        prev_time = Some(time);
        out.push(candle);
    }

    if out.is_empty() {
        return Err(CsvError::Empty);
    }
    Ok(out)
}

fn parse_num(field: Option<&str>, line: usize, name: &str) -> Result<f64, CsvError> {
    let raw = field.unwrap_or("").trim();
    raw.parse::<f64>().map_err(|_| CsvError::Row {
        line,
        message: format!("{name} 不是合法数字（“{raw}”）"),
    })
}

/// 时间字段解析；无时区的本地时间按 UTC+8 解释。
#[allow(dead_code)]
fn parse_time_field(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    for pattern in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(s, pattern) {
            return Some(ndt.and_utc().timestamp() - UTC8_OFFSET_SECONDS as i64);
        }
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        let ndt = d.and_hms_opt(0, 0, 0)?;
        return Some(ndt.and_utc().timestamp() - UTC8_OFFSET_SECONDS as i64);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.timestamp());
    }
    None
}

/// 读取并解析 CSV 文件，返回（数据，内容哈希）。
#[allow(dead_code)]
pub fn load_csv_file(path: &Path) -> Result<(Vec<Candle>, u64), CsvError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| CsvError::Io(format!("{}（{e}）", path.display())))?;
    let hash = fnv1a64(text.as_bytes());
    let candles = parse_csv(&text)?;
    Ok((candles, hash))
}

// ---------------------------------------------------------------------------
// 通达信 / MT4 导入
// ---------------------------------------------------------------------------

/// 文本解码：`prefer_gb18030` 为真直接按 GB18030（GBK 官方超集）解码（通达信路径）；
/// 否则先尝试严格 UTF-8，失败再回退 GB18030（MT4 路径，兼容经纪商本地化字符）。
fn decode_text(bytes: &[u8], prefer_gb18030: bool) -> String {
    if !prefer_gb18030 {
        if let Ok(s) = std::str::from_utf8(bytes) {
            return s.to_owned();
        }
    }
    let (decoded, _, _) = encoding_rs::GB18030.decode(bytes);
    decoded.into_owned()
}

/// 按格式导入一个本地数据文件：读字节 → 解码 → 解析 → 推断品种与周期。
pub fn load_import_file(path: &Path, format: ImportFormat) -> Result<ImportedData, CsvError> {
    let bytes =
        std::fs::read(path).map_err(|e| CsvError::Io(format!("{}（{e}）", path.display())))?;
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
            Ok(ImportedData {
                candles,
                time_precision,
                code,
                name,
                interval: IntervalId::Custom,
            })
        }
        ImportFormat::Mt4Csv => {
            let text = decode_text(&bytes, false);
            let candles = parse_mt4(&text)?;
            let (code, interval) = mt_stem_meta(filename_stem(&filename));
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
        let fields: Vec<&str> = line.split('\t').map(str::trim).collect();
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
        if let Some(prev) = prev_time {
            if time < prev {
                return Err(CsvError::Row {
                    line: line_no,
                    message: "时间必须非递减".to_owned(),
                });
            }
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
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();
        if fields.len() != 7 {
            return Err(CsvError::Row {
                line: line_no,
                message: format!(
                    "MT4 数据行应为 7 列（日期,时间,开,高,低,收,量），实际为 {} 列",
                    fields.len()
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
        if let Some(prev) = prev_time {
            if time < prev {
                return Err(CsvError::Row {
                    line: line_no,
                    message: "时间必须非递减".to_owned(),
                });
            }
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

/// 从 MT 文件名主干提取（品种代码, 周期）：尾部数字串为分钟数
/// （如 `XAUUSDm5` → "XAUUSDm" + 5分钟；无法识别的分钟数如 45 → 周期为 [`IntervalId::Custom`]）。
fn mt_stem_meta(stem: &str) -> (String, IntervalId) {
    let digits_end = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    let suffix = &stem[digits_end.len()..];
    let interval = suffix
        .parse::<i64>()
        .ok()
        .and_then(IntervalId::from_minutes)
        .unwrap_or(IntervalId::Custom);
    let code = if digits_end.is_empty() {
        stem.to_owned()
    } else {
        digits_end.to_owned()
    };
    (code, interval)
}

/// K线合法性校验（与标准 CSV 解析共用同一规则与提示文案）。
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

    const GOOD_CSV: &str = "time,open,high,low,close,volume\n2024-06-03 09:30:00,10.0,10.5,9.8,10.2,1000\n2024-06-03 09:31:00,10.2,10.6,10.1,10.4,1200\n";

    #[test]
    fn parses_valid_csv() {
        let candles = parse_csv(GOOD_CSV).expect("应解析成功");
        assert_eq!(candles.len(), 2);
        assert_eq!(candles[0].open, 10.0);
        assert_eq!(candles[1].close, 10.4);
        assert!(candles.iter().all(Candle::is_valid));
    }

    #[test]
    fn parses_date_only_and_rfc3339() {
        let csv = "time,open,high,low,close,volume\n2024-06-03,1,2,0.5,1.5,10\n2024-06-04T10:00:00+08:00,1.5,2.5,1.2,2.0,20\n";
        let candles = parse_csv(csv).expect("应解析成功");
        assert_eq!(candles.len(), 2);
        assert!(candles[1].time > candles[0].time);
    }

    #[test]
    fn rejects_bad_header() {
        let err = parse_csv("date,open,high,low,close,volume\n2024-06-03,1,2,0.5,1.5,10\n")
            .expect_err("表头错误应失败");
        assert!(matches!(err, CsvError::BadHeader(_)));
    }

    #[test]
    fn rejects_empty_file() {
        assert!(matches!(parse_csv(""), Err(CsvError::Empty)));
        assert!(matches!(
            parse_csv("time,open,high,low,close,volume\n"),
            Err(CsvError::Empty)
        ));
    }

    #[test]
    fn rejects_non_numeric_row_with_line_number() {
        let err = parse_csv(&format!("{GOOD_CSV}2024-06-03 09:32:00,abc,1,1,1,1\n"))
            .expect_err("非法行应失败");
        match err {
            CsvError::Row { line, message } => {
                assert_eq!(line, 4);
                assert!(message.contains("open"));
            }
            other => panic!("意外的错误类型：{other:?}"),
        }
    }

    #[test]
    fn rejects_invalid_ohlc_relation_and_decreasing_time() {
        let bad_ohlc = "time,open,high,low,close,volume\n2024-06-03,10,5,11,10.2,10\n";
        assert!(parse_csv(bad_ohlc).is_err());
        let bad_time = "time,open,high,low,close,volume\n2024-06-03,1,2,0.5,1.5,10\n2024-06-02,1,2,0.5,1.5,10\n";
        assert!(parse_csv(bad_time).is_err());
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

    #[test]
    fn imports_tdx_daily_sample() {
        let data = load_import_file(&samples_path("999999/日/999999.txt"), ImportFormat::TdxTxt)
            .expect("通达信日线应导入成功");
        assert_eq!(data.code, "999999");
        assert_eq!(data.name.as_deref(), Some("上证指数"));
        assert_eq!(data.interval, IntervalId::Custom);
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
        assert_eq!(data.time_precision, TimePrecision::DateTime);
        assert_eq!(data.candles[0].time, utc8((2026, 8, 7), (10, 15, 0)));
        assert_eq!(data.candles[0].close, 3907.99);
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
        assert_eq!(data.interval, IntervalId::Custom);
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
        assert_eq!(week.candles[0].time, utc8((2018, 9, 7), (0, 0, 0)));
        let month = load_import_file(&samples_path("999999/月/999999.txt"), ImportFormat::TdxTxt)
            .expect("月线样本应导入成功");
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
    fn imports_mt4_csv_with_interval_from_filename() {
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
    fn mt_stem_meta_handles_unknown_suffix_and_plain_name() {
        let (code, interval) = mt_stem_meta("XAUUSDm45");
        assert_eq!(code, "XAUUSDm");
        assert_eq!(interval, IntervalId::Custom);
        let (code, interval) = mt_stem_meta("BTCUSDT");
        assert_eq!(code, "BTCUSDT");
        assert_eq!(interval, IntervalId::Custom);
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
