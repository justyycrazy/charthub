//! `local_import.rs` 的单元测试。

use super::*;

#[test]
fn reachable_parsers_report_non_numeric_rows_with_line_numbers() {
    let tdx = "TEST (TEST)\n时间\t开盘\t最高\t最低\t收盘\t成交量\n2026/01/01\t1\t2\t0.5\t1.5\t10\n2026/01/02\tabc\t2\t0.5\t1.5\t10\n";
    assert!(matches!(
        parse_tdx(tdx),
        Err(LocalImportError::Row { line: 4, message }) if message.contains("开盘")
    ));

    let mt4 = "2026.01.01,00:00,1,2,0.5,1.5,10\n2026.01.02,00:00,abc,2,0.5,1.5,10\n";
    assert!(matches!(
        parse_mt4(mt4),
        Err(LocalImportError::Row { line: 2, message }) if message.contains("open")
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
                Err(LocalImportError::Row { .. })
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
            matches!(parse_mt4(rows), Err(LocalImportError::Row { .. })),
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
        let rows =
            format!("2026/01/01\t1\t2\t0.5\t1.5\t10\n2026/01/02\t1\t2\t0.5\t1.5\t{blank}\tMACD\n");
        let error = parse_tdx(&format!("{header}{rows}")).expect_err("空白成交量应被拒绝");
        match error {
            LocalImportError::Row { line, message } => {
                assert_eq!(line, 4, "blank={blank:?}");
                assert!(message.contains("成交量"), "blank={blank:?}：{message}");
            }
            other => panic!("意外的错误类型：{other:?}"),
        }
    }

    // 空白成交量恰好是行尾最后一列：裁掉 tab 后只剩 5 列，同样带行号报错，只是归为列数不足。
    let error = parse_tdx(&format!("{header}2026/01/01\t1\t2\t0.5\t1.5\t\n"))
        .expect_err("只有 5 列的数据行应被拒绝");
    assert!(matches!(error, LocalImportError::Row { line: 3, .. }));
}

#[test]
fn rejects_blank_mt4_volume_with_line_number() {
    // MT4 的 volume 同样必填；空白单元格保留为第 7 列，按行号报错而不是当作未知成交量。
    for blank in ["", " "] {
        let rows =
            format!("2026.01.01,00:00,1,2,0.5,1.5,10\n2026.01.02,00:00,1,2,0.5,1.5,{blank}\n");
        let error = parse_mt4(&rows).expect_err("空白 volume 应被拒绝");
        match error {
            LocalImportError::Row { line, message } => {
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
    let path = directory.join(format!("local_import_limit_{}.csv", std::process::id()));
    std::fs::write(&path, b"123456789").unwrap();
    let too_large = read_import_bytes(&path, 8);
    std::fs::write(&path, b"12345678").unwrap();
    let exact = read_import_bytes(&path, 8);
    let _ = std::fs::remove_file(&path);

    assert!(matches!(
        too_large,
        Err(LocalImportError::TooLarge { limit: 8 })
    ));
    assert_eq!(exact.unwrap(), b"12345678");
}

#[test]
fn too_large_display_uses_mib_for_whole_mib_limits() {
    let text = LocalImportError::TooLarge {
        limit: MAX_IMPORT_FILE_BYTES,
    }
    .to_string();
    assert!(text.contains("64 MiB"), "整数 MiB 应按 MiB 表述：{text}");

    let text = LocalImportError::TooLarge { limit: 8 }.to_string();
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

// ---- 样本与冻结的测试数据 ----
//
// `samples/` 会整体重新导出：文件头与行数不变，起止随时间滑动。所以断言
// 精确数值的用例只读 `tests/fixtures/`——它是 `samples/` 中对应文件的字节级
// 摘录（见 `tests/fixtures/README.md`），重新导出样本不影响它们。仍读
// `samples/` 的用例只看内容特征（能否导入、周期识别），样本更新后应照常通过。

/// `XAUUSDm1440.csv` fixture 的数据行数。
const MT4_FIXTURE_ROWS: usize = 10;
/// `samples/` 下当前的数据文件数下限：两个通达信品种各 10 个周期，三个 MT 品种各 9 个。
const LIVE_SAMPLE_FILES: usize = 47;
/// 通达信 fixture 的数据行数：两行文件头之后各取 10 根。
const TDX_FIXTURE_ROWS: usize = 10;

fn samples_path(rel: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("samples")
        .join(rel)
}

fn fixtures_path(rel: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(rel)
}

/// 以 UTC+8 约定构造期望时间戳（与解析器约定一致）。
fn utc8(date: (i32, u32, u32), hms: (u32, u32, u32)) -> i64 {
    let time = Time::from_hms(hms.0 as u8, hms.1 as u8, hms.2 as u8).unwrap();
    date_from_ymd(date.0, date.1, date.2)
        .unwrap()
        .with_time(time)
        .assume_utc()
        .unix_timestamp()
        - i64::from(UTC8_OFFSET_SECONDS)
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
    let data = load_import_file(&fixtures_path("tdx/999999_daily.txt"), ImportFormat::TdxTxt)
        .expect("通达信日线应导入成功");
    assert_eq!(data.code, "999999");
    assert_eq!(data.name.as_deref(), Some("上证指数"));
    assert_eq!(data.interval, IntervalId::D1);
    assert_eq!(data.time_precision, TimePrecision::Date);
    assert_eq!(data.candles.len(), TDX_FIXTURE_ROWS);
    let first = data.candles[0];
    assert_eq!(first.time, utc8((2025, 3, 24), (0, 0, 0)));
    assert_eq!(first.open, 3364.83);
    assert_eq!(first.high, 3373.69);
    assert_eq!(first.low, 3340.24);
    assert_eq!(first.close, 3370.03);
    assert_eq!(first.volume, Some(513310272.0));
}

#[test]
fn every_live_sample_imports() {
    fn importable_files(directory: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        let entries = std::fs::read_dir(directory).expect("样本目录应可读");
        for entry in entries {
            let path = entry.expect("目录项应可读").path();
            if path.is_dir() {
                importable_files(&path, found);
            } else if matches!(
                path.extension().and_then(|extension| extension.to_str()),
                Some("txt" | "xls" | "csv")
            ) {
                found.push(path);
            }
        }
    }

    let mut files = Vec::new();
    importable_files(&samples_path(""), &mut files);
    files.sort();
    assert!(
        files.len() >= LIVE_SAMPLE_FILES,
        "samples/ 只找到 {} 个数据文件，预期至少 {LIVE_SAMPLE_FILES} 个",
        files.len()
    );
    for path in &files {
        let format = match path.extension().and_then(|extension| extension.to_str()) {
            Some("txt") => ImportFormat::TdxTxt,
            Some("xls") => ImportFormat::TdxXls,
            _ => ImportFormat::Mt4Csv,
        };
        let imported = load_import_file(path, format)
            .unwrap_or_else(|error| panic!("{} 应可导入：{error}", path.display()));
        assert!(
            !imported.candles.is_empty(),
            "{} 不应没有数据行",
            path.display()
        );
    }
}

#[test]
fn imports_tdx_intraday_sample_with_time() {
    let data = load_import_file(&fixtures_path("tdx/999999_45m.txt"), ImportFormat::TdxTxt)
        .expect("45分钟样本应导入成功");
    assert_eq!(data.interval, IntervalId::Custom);
    assert_eq!(data.time_precision, TimePrecision::DateTime);
    assert_eq!(data.candles[0].time, utc8((2026, 8, 28), (10, 15, 0)));
    assert_eq!(data.candles[0].close, 3964.46);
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
    let data = load_import_file(&fixtures_path("tdx/159915_daily.txt"), ImportFormat::TdxTxt)
        .expect("带指标列的日线样本应导入成功");
    assert_eq!(data.code, "159915");
    assert_eq!(data.name.as_deref(), Some("创业板ETF易方达"));
    assert_eq!(data.interval, IntervalId::D1);
    assert_eq!(data.candles.len(), TDX_FIXTURE_ROWS);
    let first = data.candles[0];
    assert_eq!(first.time, utc8((2025, 3, 24), (0, 0, 0)));
    assert_eq!(first.open, 2.110);
    assert_eq!(first.high, 2.118);
    assert_eq!(first.low, 2.084);
    assert_eq!(first.close, 2.112);
    assert_eq!(first.volume, Some(942742272.0));
    let last = data.candles.last().unwrap();
    assert_eq!(last.time, utc8((2025, 4, 7), (0, 0, 0)));
    assert_eq!(last.close, 1.775);

    // xls 为同一份数据的另一种后缀，解析结果应与 txt 完全一致。
    let xls = load_import_file(&fixtures_path("tdx/159915_daily.xls"), ImportFormat::TdxXls)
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
        LocalImportError::Row { line, message } => {
            assert_eq!(line, 3);
            assert!(message.contains("至少"), "提示应包含「至少」：{message}");
        }
        other => panic!("意外的错误类型：{other:?}"),
    }
}

#[test]
fn imports_tdx_weekly_and_monthly() {
    let week = load_import_file(
        &fixtures_path("tdx/999999_weekly.txt"),
        ImportFormat::TdxTxt,
    )
    .expect("周线样本应导入成功");
    // 首两根隔着国庆休市（09-28 → 10-12，相差 14 天）：周线不能只认第一对相邻 K 线。
    assert_eq!(week.candles[0].time, utc8((2018, 9, 28), (0, 0, 0)));
    assert_eq!(week.candles[1].time, utc8((2018, 10, 12), (0, 0, 0)));
    assert_eq!(week.interval, IntervalId::W1);
    let month = load_import_file(
        &fixtures_path("tdx/999999_monthly.txt"),
        ImportFormat::TdxTxt,
    )
    .expect("月线样本应导入成功");
    assert_eq!(month.interval, IntervalId::MO1);
    assert_eq!(month.candles[0].time, utc8((1992, 1, 31), (0, 0, 0)));
    assert_eq!(month.candles[0].close, 313.24);
}

#[test]
fn parses_tdx_fixture_with_double_cr_and_trailing_tab() {
    let text = "  上证指数 (600000)\r\r\n时间\t开盘\t最高\t最低\t收盘\t成交量\t\r\r\n 2025/03/03\t 10\t 11\t 9\t 10.5\t 100\t\r\n 2025/03/04\t 10.5\t 12\t 10\t 11\t 120\t\r\n";
    let (candles, meta, time_precision) = parse_tdx(text).expect("含 \\r\\r\\n 的样本应解析成功");
    assert_eq!(meta, Some(("上证指数".to_owned(), "600000".to_owned())));
    assert_eq!(time_precision, TimePrecision::Date);
    assert_eq!(candles.len(), 2);
    assert_eq!(candles[1].close, 11.0);
}

#[test]
fn imports_mt4_csv_with_interval_from_content() {
    let daily = load_import_file(&fixtures_path("mt4/XAUUSDm1440.csv"), ImportFormat::Mt4Csv)
        .expect("MT4 日线应导入成功");
    assert_eq!(daily.code, "XAUUSDm");
    assert_eq!(daily.interval, IntervalId::D1);
    assert_eq!(daily.time_precision, TimePrecision::DateTime);
    assert_eq!(daily.name, None);
    assert_eq!(daily.candles.len(), MT4_FIXTURE_ROWS);
    assert_eq!(daily.candles[0].time, utc8((2022, 2, 13), (0, 0, 0)));
    assert_eq!(daily.candles[0].open, 1855.608);
    assert_eq!(daily.candles[0].volume, Some(4308.0));

    // 周期只看内容：其余周期继续读 samples/。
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

// 两个 EURUSD 基线以当前这批样本为基准，用来守住「算法行为不再悄悄变化」。
// 三个数都核对过：格值用高精度十进制算术独立算出（末 100 根 K 线的 ATR 分别是
// 0.00034330 与 0.00062580，按 2% 相对误差取 5 位小数）；列数与格数由按算法文档
// 独立重写的精确整数状态机逐根比对，两份文件各 2048 根零差异。这里对照的不是
// Python 参考实现。重新基线化时，把 samples/ 的 EURUSDm5.csv、EURUSDm15.csv
// 复制到这里。
#[test]
fn eur_usd_small_auto_box_matches_precise_threshold_baseline() {
    let data = load_import_file(&fixtures_path("mt4/EURUSDm5.csv"), ImportFormat::Mt4Csv)
        .expect("EURUSDm5 应可导入");
    assert_eq!(data.candles.len(), 2048);
    let result = crate::charts::point_figure::compute_point_figure(
        &data.candles,
        crate::charts::point_figure::PointFigureParams {
            box_value: 0.0,
            reversal: 1,
        },
        5,
    )
    .expect("外汇自动小格值应可计算");
    assert_eq!(result.box_value, 0.00034);
    assert_eq!(result.columns.len(), 277);
    let cells: usize = result
        .columns
        .iter()
        .map(|column| column.cell_dirs.len())
        .sum();
    assert_eq!(cells, 960);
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
    let data = load_import_file(&fixtures_path("mt4/EURUSDm15.csv"), ImportFormat::Mt4Csv)
        .expect("EURUSDm15 应可导入");
    assert_eq!(data.candles.len(), 2048);
    let result = crate::charts::point_figure::compute_point_figure(
        &data.candles,
        crate::charts::point_figure::PointFigureParams {
            box_value: 0.0,
            reversal: 1,
        },
        5,
    )
    .expect("外汇自动小格值应可计算");
    assert_eq!(result.box_value, 0.00063);
    assert_eq!(result.columns.len(), 243);
    let cells: usize = result
        .columns
        .iter()
        .map(|column| column.cell_dirs.len())
        .sum();
    assert_eq!(cells, 782);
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

/// 按 UTC+8 零点的日线序列跑通达信周期识别。
fn tdx_interval_of(dates: &[(i32, u32, u32)]) -> IntervalId {
    let candles: Vec<Candle> = dates
        .iter()
        .map(|&date| candle_at(utc8(date, (0, 0, 0))))
        .collect();
    infer_tdx_interval(&candles, TimePrecision::Date)
}

#[test]
fn tdx_daily_starting_before_a_weekend_is_daily() {
    // 2025/03/21 是周五：第一对相邻 K 线隔了一个周末，只看前两根会落到「未定义」。
    assert_eq!(
        tdx_interval_of(&[(2025, 3, 21), (2025, 3, 24), (2025, 3, 25)]),
        IntervalId::D1
    );
}

#[test]
fn tdx_weekly_starting_next_to_a_market_closure_is_weekly() {
    // 2018 年国庆休市一周：首两根相差 14 天，第二对才相差 7 天。
    assert_eq!(
        tdx_interval_of(&[(2018, 9, 28), (2018, 10, 12), (2018, 10, 19)]),
        IntervalId::W1
    );
}

#[test]
fn tdx_fridays_fourteen_days_apart_are_not_weekly() {
    // 同为周五但相差 14 天的那一对不算，后面必须有一对恰好相差 7 天。
    assert_eq!(
        tdx_interval_of(&[(2018, 9, 28), (2018, 10, 12)]),
        IntervalId::Custom
    );
}

#[test]
fn tdx_irregular_dates_stay_custom() {
    assert_eq!(
        tdx_interval_of(&[(2024, 1, 5), (2024, 1, 15), (2024, 1, 25)]),
        IntervalId::Custom
    );
}

#[test]
fn tdx_interval_probe_only_covers_the_first_bars() {
    // 前六根间隔都不规则，满足「相差 1 天」的一对出现在考察窗口之外。
    assert_eq!(
        tdx_interval_of(&[
            (2024, 1, 1),
            (2024, 1, 3),
            (2024, 1, 5),
            (2024, 1, 8),
            (2024, 1, 10),
            (2024, 1, 12),
            (2024, 1, 15),
            (2024, 1, 16),
        ]),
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
    assert!(matches!(err, LocalImportError::BadFormat(_)));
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
        Err(LocalImportError::Row { line: 1, message }) if message.contains("超过 7 列")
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
    assert!(matches!(parse_tdx(""), Err(LocalImportError::Empty)));
    assert!(matches!(parse_mt4("   \r\n"), Err(LocalImportError::Empty)));
}

#[test]
fn rejects_mt4_bad_row_with_line_number() {
    let err = parse_mt4("2026.11.11,12:20,1,1,1\n").expect_err("列数不足应失败");
    match err {
        LocalImportError::Row { line, message } => {
            assert_eq!(line, 1);
            assert!(message.contains("7 列"));
        }
        other => panic!("意外的错误类型：{other:?}"),
    }
}
