//! `state.rs` 的单元测试。

use super::*;
use crate::model::market::{ASSET_TYPES, AssetType, Candle, ChartType, SourceId};
use std::sync::Arc;

#[test]
fn interval_defaults_cover_all_periods() {
    let d = |y, m, day| chrono::NaiveDate::from_ymd_opt(y, m, day).unwrap();
    let today = d(2026, 11, 24);
    for (interval, expected) in [
        (IntervalId::M5, d(2026, 10, 24)),
        (IntervalId::M15, d(2026, 10, 24)),
        (IntervalId::M30, d(2026, 10, 24)),
        (IntervalId::M60, d(2026, 8, 24)),
        (IntervalId::M120, d(2026, 8, 24)),
        (IntervalId::M240, d(2026, 8, 24)),
        (IntervalId::D1, d(2025, 11, 24)),
        (IntervalId::W1, d(2021, 11, 24)),
        (IntervalId::MO1, d(2006, 11, 24)),
    ] {
        assert_eq!(
            default_date_range_for_interval(interval, today),
            (Some(expected), Some(today))
        );
    }
}

#[test]
fn reselecting_current_interval_intentionally_resets_dates() {
    let mut draft = DraftConfig::new();
    draft.select_interval(IntervalId::D1);
    draft.date_from = chrono::NaiveDate::from_ymd_opt(2026, 1, 1);
    draft.date_to = chrono::NaiveDate::from_ymd_opt(2026, 1, 2);

    let before = crate::model::market::today_utc8();
    draft.select_interval(IntervalId::D1);
    let after = crate::model::market::today_utc8();
    let actual = (draft.date_from, draft.date_to);
    assert!(
        actual == default_date_range_for_interval(IntervalId::D1, before)
            || actual == default_date_range_for_interval(IntervalId::D1, after)
    );
}

#[test]
fn month_subtraction_clamps_to_target_month_end() {
    let d = |y, m, day| chrono::NaiveDate::from_ymd_opt(y, m, day).unwrap();
    assert_eq!(date_months_before(d(2025, 12, 31), 1), d(2025, 11, 30));
    assert_eq!(date_months_before(d(2024, 3, 31), 1), d(2024, 2, 29));
    assert_eq!(date_months_before(d(2024, 2, 29), 12), d(2023, 2, 28));
}

fn sample_candles() -> Arc<Vec<Candle>> {
    Arc::new(vec![Candle {
        time: 1_717_372_800,
        open: 10.0,
        high: 11.0,
        low: 9.0,
        close: 10.5,
        volume: Some(100.0),
    }])
}

fn applied(chart_type: ChartType) -> AppliedChart {
    AppliedChart {
        source: SourceId::TapeHub,
        provider: "TapeHub".to_owned(),
        requested_provider: Some("auto".to_owned()),
        asset_type: Some(AssetType::Stock),
        display_code: "CN-SSE-600519".to_owned(),
        name: "CN-SSE-600519".to_owned(),
        segment: Some(crate::model::market::MarketSegment::CnStock),
        exchange: Some(crate::model::market::Exchange::Sse),
        chart_type,
        interval: IntervalId::D1,
        date_from: chrono::NaiveDate::from_ymd_opt(2025, 11, 24),
        date_to: chrono::NaiveDate::from_ymd_opt(2026, 11, 24),
        precision: 2,
        data_id: 1,
        data: sample_candles(),
        volume_complete: true,
        time_precision: TimePrecision::DateTime,
        csv_file: None,
        loaded_at: 0,
        data_notice: None,
    }
}

fn stock_tab() -> Tab {
    let mut draft = DraftConfig::new();
    draft.asset_type = Some(AssetType::Stock);
    draft.chart_type = ChartType::Candlestick;
    draft.code = "600519".to_owned();
    draft.interval = Some(IntervalId::D1);
    Tab::new(1, draft)
}

#[test]
fn asset_changes_preserve_code_interval_and_dates() {
    let mut draft = DraftConfig::new();
    draft.set_code("au");
    draft.select_asset(AssetType::Commodity);
    assert_eq!(draft.code, "AU");
    draft.segment = Some(MarketSegment::CnMain);
    draft.exchange = Some(Exchange::Shfe);
    draft.select_interval(IntervalId::D1);
    draft.date_from = chrono::NaiveDate::from_ymd_opt(2026, 1, 1);
    draft.date_to = chrono::NaiveDate::from_ymd_opt(2026, 1, 2);

    draft.select_asset(AssetType::Stock);
    assert_eq!(draft.code, "AU");
    assert_eq!(draft.segment, None);
    assert_eq!(draft.exchange, None);
    assert_eq!(draft.interval, Some(IntervalId::D1));
    assert_eq!(draft.date_from, chrono::NaiveDate::from_ymd_opt(2026, 1, 1));
    assert_eq!(draft.date_to, chrono::NaiveDate::from_ymd_opt(2026, 1, 2));

    draft.segment = Some(MarketSegment::CnStock);
    draft.exchange = Some(Exchange::Sse);
    draft.select_asset(AssetType::Stock);
    assert_eq!(draft.code, "AU");
    assert_eq!(draft.segment, Some(MarketSegment::CnStock));
    assert_eq!(draft.exchange, Some(Exchange::Sse));
}

#[test]
fn confirmation_validation_follows_field_order() {
    let mut draft = DraftConfig::new();
    assert_eq!(draft.confirmation_error(), Some("请输入品种代码"));

    draft.set_code("600519");
    assert_eq!(draft.confirmation_error(), Some("请选择时间周期"));
    draft.interval = Some(IntervalId::D1);
    assert_eq!(draft.confirmation_error(), Some("请选择开始日期"));
    draft.date_from = chrono::NaiveDate::from_ymd_opt(2026, 1, 1);
    assert_eq!(draft.confirmation_error(), Some("请选择结束日期"));
    draft.date_to = chrono::NaiveDate::from_ymd_opt(2026, 1, 2);
    assert_eq!(draft.confirmation_error(), Some("请选择资产类型"));

    draft.asset_type = Some(AssetType::Commodity);
    assert_eq!(draft.confirmation_error(), Some("请选择市场分段"));
    draft.segment = Some(MarketSegment::CnMain);
    assert_eq!(draft.confirmation_error(), Some("请选择交易所"));
    draft.exchange = Some(Exchange::Shfe);
    assert_eq!(draft.confirmation_error(), None);
}

#[test]
fn blank_code_is_incomplete_even_when_other_fields_are_set() {
    let mut draft = DraftConfig::new();
    draft.asset_type = Some(AssetType::Stock);
    draft.segment = Some(MarketSegment::CnStock);
    draft.exchange = Some(Exchange::Sse);
    draft.select_interval(IntervalId::D1);
    draft.code = "   ".to_owned();
    assert_eq!(draft.confirmation_error(), Some("请输入品种代码"));
}

#[test]
fn forex_and_crypto_only_require_global_exchange() {
    for asset in [AssetType::Forex, AssetType::Crypto] {
        let mut draft = DraftConfig::new();
        draft.set_code("TEST");
        draft.select_interval(IntervalId::D1);
        draft.asset_type = Some(asset);
        assert_eq!(draft.confirmation_error(), Some("请选择交易所"));
        draft.exchange = Some(Exchange::Global);
        assert_eq!(draft.confirmation_error(), None);
    }
}

#[test]
fn pf_view_key_reanchors_latest_for_box_and_reversal_changes() {
    let key = PfKey {
        data_id: 1,
        box_bits: 1.0f64.to_bits(),
        reversal: 1,
        precision: 2,
    };
    let mut state = PfState {
        scroll_to_latest: false,
        ..Default::default()
    };
    state.sync_view_key(key.clone());
    assert!(state.scroll_to_latest);
    state.scroll_to_latest = false;
    state.sync_view_key(key.clone());
    assert!(!state.scroll_to_latest);

    let mut larger_box = key.clone();
    larger_box.box_bits = 2.0f64.to_bits();
    let mut smaller_box = key.clone();
    smaller_box.box_bits = 0.5f64.to_bits();
    let mut reversal_three = key.clone();
    reversal_three.reversal = 3;
    let mut reversal_five = key.clone();
    reversal_five.reversal = 5;
    for changed in [larger_box, smaller_box, reversal_three, reversal_five, key] {
        state.scroll_to_latest = false;
        state.sync_view_key(changed);
        assert!(state.scroll_to_latest);
    }
}

#[test]
fn blank_tab_title_is_new_tab_page() {
    assert_eq!(stock_tab().title(), "新标签页");
}

#[test]
fn only_tab_is_closable_after_data_is_applied() {
    let mut tab = stock_tab();
    assert!(!tab.can_close(1));
    tab.applied = Some(applied(ChartType::Candlestick));
    assert!(tab.can_close(1));
    assert!(tab.can_close(2));
}

#[test]
fn favorite_state_uses_interval_and_date_range() {
    let chart = applied(ChartType::Candlestick);
    let favorites = crate::model::favorite::FavoriteStore::with_defaults();
    assert!(chart.is_favorite(&favorites));

    let mut other_interval = chart.clone();
    other_interval.interval = IntervalId::M15;
    assert!(!other_interval.is_favorite(&favorites));

    let mut other_dates = chart;
    other_dates.date_from = chrono::NaiveDate::from_ymd_opt(2026, 1, 1);
    assert!(!other_dates.is_favorite(&favorites));
}

#[test]
fn tab_title_and_period_use_applied_standard_metadata() {
    let mut tab = stock_tab();
    tab.applied = Some(applied(ChartType::Candlestick));
    assert_eq!(tab.title(), "CN-SSE-600519 / 日");
    assert_eq!(
        tab.applied.as_ref().unwrap().period_label(),
        "日 | 2025-11-24 ~ 2026-11-24"
    );
    assert_eq!(
        tab.applied.as_ref().unwrap().status_label(),
        "TapeHub | 股票 | CN·Stock | SSE | 数据 1 行 | 2024-06-03 ~ 2024-06-03"
    );
}

#[test]
fn daily_status_uses_date_only_even_when_source_has_time() {
    let mut local = applied(ChartType::Candlestick);
    local.source = SourceId::LocalCsv;
    local.csv_file = Some("demo.csv".to_owned());
    local.time_precision = TimePrecision::DateTime;
    assert_eq!(
        local.status_label(),
        "demo.csv | 数据 1 行 | 2024-06-03 ~ 2024-06-03"
    );
}

#[test]
fn custom_interval_status_uses_source_time_precision() {
    let mut chart = applied(ChartType::Candlestick);
    chart.interval = IntervalId::Custom;
    chart.time_precision = TimePrecision::DateTime;
    assert!(
        chart
            .status_label()
            .ends_with("2024-06-03 08:00 ~ 2024-06-03 08:00")
    );

    chart.time_precision = TimePrecision::Date;
    assert!(chart.status_label().ends_with("2024-06-03 ~ 2024-06-03"));
}

#[test]
fn status_time_range_uses_first_and_last_rows() {
    let mut chart = applied(ChartType::Candlestick);
    chart.interval = IntervalId::M5;
    let timestamp = |value| {
        chrono::DateTime::parse_from_rfc3339(value)
            .unwrap()
            .timestamp()
    };
    let mut data = sample_candles().as_ref().clone();
    data[0].time = timestamp("2024-06-03T09:30:00+08:00");
    let mut last = data[0];
    last.time = timestamp("2024-06-04T15:05:00+08:00");
    data.push(last);
    chart.data = Arc::new(data);

    assert!(
        chart
            .status_label()
            .ends_with("数据 2 行 | 2024-06-03 09:30 ~ 2024-06-04 15:05")
    );
}

#[test]
fn empty_data_status_omits_time_range() {
    let mut chart = applied(ChartType::Candlestick);
    chart.data = Arc::new(Vec::new());
    assert_eq!(
        chart.status_label(),
        "TapeHub | 股票 | CN·Stock | SSE | 数据 0 行"
    );
}

#[test]
fn draft_edits_do_not_change_applied_config() {
    let mut tab = stock_tab();
    tab.applied = Some(applied(ChartType::Candlestick));

    // 修改草稿：代码、周期、图表类型。
    tab.draft.set_code(" 9999 ");
    tab.draft.interval = Some(IntervalId::M5);
    tab.draft.chart_type = ChartType::PointFigure;

    assert_eq!(tab.draft.code, "9999");
    assert_eq!(tab.draft.interval, Some(IntervalId::M5));
    assert_eq!(tab.draft.chart_type, ChartType::PointFigure);

    // 已应用配置保持不变。
    let applied = tab.applied.as_ref().expect("已应用");
    assert_eq!(applied.display_code, "CN-SSE-600519");
    assert_eq!(applied.interval, IntervalId::D1);
    assert_eq!(applied.chart_type, ChartType::Candlestick);
}

#[test]
fn reset_draft_restores_initial_panel_and_preserves_applied_chart() {
    let mut tab = stock_tab();
    tab.draft.pending_csv = Some(PendingCsv {
        filename: "demo.csv".to_owned(),
        candles: sample_candles(),
        time_precision: TimePrecision::Date,
        code: "DEMO".to_owned(),
        name: None,
        interval: IntervalId::Custom,
    });
    tab.draft.provider = ProviderKind::Local;
    tab.instrument_request = Some(9);
    tab.applied = Some(applied(ChartType::Candlestick));

    tab.reset_draft();

    assert_eq!(tab.draft.chart_type, ChartType::Candlestick);
    assert_eq!(
        tab.draft.chart_type,
        tab.applied.as_ref().unwrap().chart_type
    );
    assert_eq!(tab.draft.provider, ProviderKind::TapeHub);
    assert_eq!(tab.draft.feed, DEFAULT_TAPEHUB_FEED);
    assert!(tab.draft.code.is_empty());
    assert_eq!(tab.draft.asset_type, None);
    assert_eq!(tab.draft.segment, None);
    assert_eq!(tab.draft.exchange, None);
    assert_eq!(tab.draft.interval, None);
    assert_eq!(tab.draft.date_from, None);
    assert_eq!(tab.draft.date_to, None);
    assert!(tab.draft.pending_csv.is_none());
    assert_eq!(tab.instrument_request, None);
    assert_eq!(tab.applied.as_ref().unwrap().display_code, "CN-SSE-600519");
}

#[test]
fn box_input_parsing() {
    let mut pf = PfState {
        box_input: " 0.42 ".to_owned(),
        ..Default::default()
    };
    pf.update_box_from_input();
    assert!((pf.box_value - 0.42).abs() < 1e-12);
    assert!(pf.box_error.is_none());

    pf.box_input = "abc".to_owned();
    pf.update_box_from_input();
    assert!(pf.box_error.is_some());

    // 解析为 0 的各种写法均表示自动：清掉上一步的错误并复位格值，
    // 输入 0.5 的中途（"0" → "0." → "0.5"）不会短暂报错。
    for text in [" 0 ", "0.", "0.00", "00", "-0"] {
        pf.box_input = text.to_owned();
        pf.update_box_from_input();
        assert_eq!(pf.box_value, 0.0, "{text:?} 表示自动");
        assert!(pf.box_error.is_none(), "{text:?} 不应报错");
    }

    pf.box_input = "-1".to_owned();
    pf.update_box_from_input();
    assert!(pf.box_error.is_some());
}

#[test]
fn infer_precision_from_candles() {
    let candles = vec![
        Candle {
            time: 0,
            open: 1.0842,
            high: 1.085,
            low: 1.0838,
            close: 1.0845,
            volume: Some(0.0),
        },
        Candle {
            time: 1,
            open: 1.0845,
            high: 1.0851,
            low: 1.0844,
            close: 1.0848,
            volume: Some(0.0),
        },
    ];
    assert_eq!(infer_precision(&candles), 4);
    let integer = vec![Candle {
        time: 0,
        open: 73200.0,
        high: 73300.0,
        low: 73100.0,
        close: 73250.0,
        volume: Some(1.0),
    }];
    assert_eq!(infer_precision(&integer), 0);

    let seven = vec![Candle {
        time: 0,
        open: 1.2345678,
        high: 1.2345679,
        low: 1.2345677,
        close: 1.2345678,
        volume: Some(1.0),
    }];
    assert_eq!(infer_precision(&seven), 6, "精度封顶 6 位");
    let six = vec![Candle {
        time: 0,
        open: 1.234567,
        high: 1.234568,
        low: 1.234566,
        close: 1.234567,
        volume: Some(1.0),
    }];
    assert_eq!(infer_precision(&six), 6, "6 位小数不受封顶影响");

    for value in [1.0e-7, 1.2e-6, 8.0e-6] {
        let tiny = vec![Candle {
            time: 0,
            open: value,
            high: value,
            low: value,
            close: value,
            volume: Some(1.0),
        }];
        let precision = infer_precision(&tiny);
        assert_eq!(precision, 6, "微小非零价格 {value}");
        let formatted = crate::model::market::fmt_price(value, precision);
        assert_ne!(formatted.parse::<f64>().unwrap(), 0.0, "{formatted}");
    }

    let large = vec![Candle {
        time: 0,
        open: 1_000_000_000.01,
        high: 1_000_000_000.01,
        low: 1_000_000_000.01,
        close: 1_000_000_000.01,
        volume: Some(1.0),
    }];
    assert_eq!(infer_precision(&large), 2, "大价格仍保留实际两位小数");
}

#[test]
fn asset_types_listed() {
    assert_eq!(ASSET_TYPES.len(), 4);
}
