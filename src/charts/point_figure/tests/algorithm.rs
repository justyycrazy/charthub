//! 见 `tests.rs`。

use super::super::*;
use super::common::*;
use std::collections::BTreeMap;

#[test]
fn missing_volume_is_preserved_for_price_columns_but_rejected_for_volume_numbers() {
    let mut bars = scenario_a();
    for bar in &mut bars {
        bar.volume = None;
    }
    let result = compute_point_figure(&bars, BOX, 2).expect("价格点数图不依赖成交量");
    assert_eq!(result.columns.len(), 3);
    assert!(matches!(
        validate_volume_number_data(&bars),
        Err(PfError::MissingVolume)
    ));
}

#[test]
fn complete_volume_passes_volume_number_validation() {
    assert!(validate_volume_number_data(&scenario_a()).is_ok());
}

#[test]
fn seed_places_single_cell_at_first_high_box() {
    // 种子 = floor(首bar最高价/格值)×格值 一颗种子格；首bar low 未达阈值则不再放格。
    let one_bar = &scenario_a()[0..1];
    let result = compute_point_figure(one_bar, BOX, 2).expect("计算成功");
    assert_eq!(result.columns.len(), 1);
    let col = &result.columns[0];
    assert_eq!(col.start_level, 12);
    assert_eq!(col.end_level, 12);
    assert_eq!(col.cell_dirs.len(), 1);
    assert_eq!(col.cell_dirs[&12], PfDirection::Up);
}

#[test]
fn extension_skips_reversal_test() {
    // 关键规则：bar1 触发上扩（h≥13）后本 bar 不测转向——
    // 其 l=12.2（行 12 ≤ 15-3）在旧算法下会立即反转，范本算法不会。
    let two_bars = &scenario_a()[0..2];
    let result = compute_point_figure(two_bars, BOX, 2).expect("计算成功");
    assert_eq!(result.columns.len(), 1);
    let col = &result.columns[0];
    assert_eq!(col.start_level, 12);
    assert_eq!(col.end_level, 15);
    assert!(col.cell_dirs.values().all(|d| *d == PfDirection::Up));
}

#[test]
fn reversal_walk_lands_at_low_box_and_starts_new_column() {
    // bar3：从 LP=18 逐格下行到 floor(l/格值)=14？否——l=14.9 落在行 14 之上，
    // 行走止于行 15（l ≤ 15 触发放 15，l ≤ 14 不成立）。
    let four_bars = &scenario_a()[0..4];
    let result = compute_point_figure(four_bars, BOX, 2).expect("计算成功");
    assert_eq!(result.columns.len(), 2);
    let down = &result.columns[1];
    assert_eq!(down.direction, PfDirection::Down);
    assert_eq!(down.start_bar, 3);
    assert_eq!(down.start_level, 15);
    assert_eq!(down.end_level, 17);
    assert_eq!(down.cell_dirs[&15], PfDirection::Down);
    assert_eq!(down.cell_dirs[&17], PfDirection::Down);
    // 被关闭的首列方向 = 结束时趋势（UP）。
    assert_eq!(result.columns[0].direction, PfDirection::Up);
}

#[test]
fn full_scenario_alternates_columns() {
    // 完整场景 A：三列 上-下-上；末列方向 = 最终趋势。
    let result = compute_point_figure(&scenario_a(), BOX, 2).expect("计算成功");
    let dirs: Vec<_> = result.columns.iter().map(|c| c.direction).collect();
    assert_eq!(dirs, [PfDirection::Up, PfDirection::Down, PfDirection::Up]);
    let starts: Vec<_> = result.columns.iter().map(|c| c.start_bar).collect();
    assert_eq!(starts, [0, 3, 5]);
    assert_eq!(result.min_level, 12);
    assert_eq!(result.max_level, 18);
}

#[test]
fn mixed_direction_column_when_reversal_row_is_new() {
    // 场景 B：种子列仅行 12，bar0 反转首格 11 不在其中 → 原列继续（混合方向）；
    // 下行行走止于行 9（l=8.4 > 9-1，不放行 8）；bar1 反转首格 10 已存在
    // → 另起新列；旧列方向 = 结束时趋势（DOWN）。
    let result = compute_point_figure(&scenario_b(), BOX_R1, 2).expect("计算成功");
    assert_eq!(result.columns.len(), 2);
    let first = &result.columns[0];
    assert_eq!(first.cell_dirs[&12], PfDirection::Up);
    assert_eq!(first.cell_dirs[&11], PfDirection::Down);
    assert_eq!(first.cell_dirs[&9], PfDirection::Down);
    assert_eq!(first.cell_dirs.len(), 4);
    assert_eq!(first.direction, PfDirection::Down);
    assert_eq!(first.start_bar, 0);
    assert_eq!(first.start_level, 9);
    assert_eq!(first.end_level, 12);
    let second = &result.columns[1];
    assert_eq!(second.start_bar, 1);
    assert_eq!(second.start_level, 10);
    assert_eq!(second.end_level, 12);
    assert!(second.cell_dirs.values().all(|d| *d == PfDirection::Up));
}

#[test]
fn tip_bucket_volume_allocation() {
    // 尖端桶：每 bar 量进当前最新格的桶；bar 创建新格时冲入旧尖端格，
    // 多格 bar 全部计入最后一个格——中间格无桶量（量数为 0）。
    let result = compute_point_figure(&scenario_a(), BOX, 2).expect("计算成功");
    let c0 = &result.columns[0];
    assert!((c0.volume_by_level[&12] - 100.0).abs() < 1e-9);
    assert!((c0.volume_by_level[&15] - 150.0).abs() < 1e-9);
    assert!((c0.volume_by_level[&18] - 180.0).abs() < 1e-9);
    assert!(!c0.volume_by_level.contains_key(&13));
    let c1 = &result.columns[1];
    assert!((c1.volume_by_level[&15] - 120.0).abs() < 1e-9);
    assert!((c1.volume_by_level[&14] - 90.0).abs() < 1e-9);
    assert!(!c1.volume_by_level.contains_key(&16));
    let c2 = &result.columns[2];
    assert!((c2.volume_by_level[&17] - 200.0).abs() < 1e-9);
    assert_eq!(result.max_cell_volume, 200.0);
}

#[test]
fn column_volume_uses_bar_span() {
    // 直方图列量 = 列 span 内 bar 量之和；转向 bar 归新列。
    let result = compute_point_figure(&scenario_a(), BOX, 2).expect("计算成功");
    let vols: Vec<f64> = result.columns.iter().map(|c| c.volume).collect();
    assert_eq!(vols, [430.0, 210.0, 200.0]);
    assert_eq!(result.max_column_volume, 430.0);
}

#[test]
fn column_records_creator_bar_index() {
    // 转向 bar 归新列：第 2 列（下标 1）由下标为 3 的那根 K 线开启。
    let result = compute_point_figure(&scenario_a(), BOX, 2).expect("计算成功");
    assert_eq!(result.columns[0].start_bar, 0);
    assert_eq!(result.columns[1].start_bar, 3);
}

#[test]
fn auto_box_value_uses_atr100_with_error_rounding() {
    // 场景 A（6 根）TR = 2.9/3.7/5.3/2.1/1.7/3.6，ATR = 19.3/6 ≈ 3.2167；
    // 2×ATR×2% ≈ 0.1287 → 1 位小数 → 格值 3.2（周期不足 100 时取全长）。
    let candles = scenario_a();
    assert!((atr_value(&candles, 100).unwrap() - 19.3 / 6.0).abs() < 1e-9);
    assert!((atr_value(&candles, 3).unwrap() - 7.4 / 3.0).abs() < 1e-9);
    // 箱格值为 0 → 自动格值：ATR 取整后应为 3.2。
    let result = compute_point_figure(&candles, AUTO, 2).expect("计算成功");
    assert!((result.box_value - 3.2).abs() < 1e-9);

    // 数据周期超过 100 时只取末 100 个 TR：首 bar 的尖峰波幅不计入。
    let mut long = vec![candle(0, 100.0, 200.0, 100.0, 150.0, 1.0)]; // TR = 100
    for i in 1..=100 {
        // 平稳段：每根 TR = 2。
        long.push(candle(i, 150.0, 151.0, 149.0, 150.0, 1.0));
    }
    assert_eq!(atr_value(&long, 100), Some(2.0));
    assert!((atr_value(&long, 101).unwrap() - (100.0 + 200.0) / 101.0).abs() < 1e-9);

    // 精度下限生效：单 bar TR=0.01 → 自动格值 0.01，不低于最小报价单位。
    let tiny = vec![candle(1, 1.0, 1.005, 0.995, 1.002, 1.0)];
    let result = compute_point_figure(&tiny, AUTO, 2).expect("计算成功");
    assert!((result.box_value - 0.01).abs() < 1e-12);

    // 低于 6 位小数的品种仍能使用与价格量级相称的格值。
    let tiny_crypto = vec![candle(1, 1.2e-7, 1.4e-7, 1.1e-7, 1.3e-7, 1.0)];
    let box_value = auto_box_value(&tiny_crypto, 6).expect("有效微小价格应可计算");
    assert!((box_value - 1e-7).abs() < 1e-20, "{box_value}");
}

#[test]
fn calculate_box_rounds_to_error_bound_decimals() {
    // 范本语义：digits = max(0, -floor(log10(2·atr·max_error)))。
    assert_eq!(calculate_box(70.0, 0.02), Some(70.0)); // 2·70·2% = 2.8 → 0 位
    assert_eq!(calculate_box(250.0, 0.02), Some(250.0)); // 10.0 → 0 位
    assert_eq!(calculate_box(0.03, 0.02), Some(0.03)); // 0.0012 → 3 位
    assert_eq!(calculate_box(19.3 / 6.0, 0.02), Some(3.2)); // 0.1287 → 1 位
    assert_eq!(calculate_box(0.016, 0.02), Some(0.016)); // 0.00064 → 4 位
    // 非法输入返回 None（对应范本的 ValueError）。
    assert_eq!(calculate_box(0.0, 0.02), None);
    assert_eq!(calculate_box(-1.0, 0.02), None);
    assert_eq!(calculate_box(f64::NAN, 0.02), None);
    assert_eq!(calculate_box(1.0, 0.0), None);
    assert_eq!(calculate_box(1.0, 0.5), None);
    assert_eq!(calculate_box(f64::from_bits(1), 0.02), None);
}

#[test]
fn explicit_box_value_is_respected() {
    let candles = scenario_a();
    let params = PointFigureParams {
        box_value: 2.0,
        reversal: 3,
    };
    let result = compute_point_figure(&candles, params, 2).expect("计算成功");
    assert!((result.box_value - 2.0).abs() < 1e-12);
}

#[test]
fn invalid_inputs_give_clear_errors() {
    assert!(matches!(
        compute_point_figure(&[], BOX, 2),
        Err(PfError::EmptyData)
    ));
    let candles = scenario_a();
    assert!(matches!(
        compute_point_figure(
            &candles,
            PointFigureParams {
                box_value: -1.0,
                reversal: 3
            },
            2
        ),
        Err(PfError::InvalidBox(_))
    ));
    let flat = vec![candle(1, 10.0, 10.0, 10.0, 10.0, 1.0)];
    // 自动箱格值在行情无波动（ATR = 0）时报错。
    assert!(matches!(
        compute_point_figure(&flat, AUTO, 2),
        Err(PfError::AtrUnavailable { period: 100 })
    ));

    let subnormal = vec![candle(
        1,
        f64::from_bits(1),
        f64::from_bits(2),
        f64::from_bits(1),
        f64::from_bits(1),
        1.0,
    )];
    assert!(matches!(
        compute_point_figure(&subnormal, AUTO, 2),
        Err(PfError::AtrUnavailable { period: 100 })
    ));
}

#[test]
fn price_row_limits_and_level_overflow_are_rejected() {
    let first = candle(1, 1.0, 1.0, 1.0, 1.0, 1.0);
    let at_limit = vec![first, candle(2, 1.0, 240.0, 1.0, 1.0, 1.0)];
    let result = compute_point_figure(&at_limit, BOX, 2).expect("240 行应允许");
    assert_eq!(result.price_rows(), MAX_PRICE_ROWS);

    let over_limit = vec![first, candle(2, 1.0, 241.0, 1.0, 1.0, 1.0)];
    assert!(matches!(
        compute_point_figure(&over_limit, BOX, 2),
        Err(PfError::TooManyRows {
            limit: MAX_PRICE_ROWS
        })
    ));

    let flat = vec![candle(1, 100.0, 100.0, 100.0, 100.0, 1.0)];
    let flat_result = compute_point_figure(
        &flat,
        PointFigureParams {
            box_value: 0.000001,
            reversal: 1,
        },
        2,
    )
    .expect("平直数据只占种子行，不应因小格值产生额外价格行");
    assert_eq!(flat_result.price_rows(), 1);
    assert_eq!(flat_result.columns[0].cell_dirs.len(), 1);
    assert!(matches!(
        compute_point_figure(
            &flat,
            PointFigureParams {
                box_value: 0.000000000001,
                reversal: 1,
            },
            2,
        ),
        Err(PfError::PriceLevelOverflow)
    ));
}

#[test]
fn volume_number_rounds_half_even_and_caps_99() {
    // 半数偶舍入（Python round 语义）：89/198*99 = 44.5 → 44（44 为偶数）。
    let mut col = PointFigureColumn {
        direction: PfDirection::Up,
        start_level: 5,
        end_level: 5,
        start_bar: 0,
        cell_dirs: HashMap::from([(5, PfDirection::Up)]),
        volume_by_level: HashMap::from([(5, 89.0)]),
        volume: 0.0,
    };
    assert_eq!(volume_number(&col, 5, 198.0), 44);
    // 49.5 → 50（49 为奇数，进位到偶数）。
    col.volume_by_level = HashMap::from([(5, 100.0)]);
    assert_eq!(volume_number(&col, 5, 200.0), 50);
    // 场景 A 中的非半数取整与 99 封顶。
    let result = compute_point_figure(&scenario_a(), BOX, 2).expect("计算成功");
    let c0 = &result.columns[0];
    assert_eq!(volume_number(c0, 12, result.max_cell_volume), 50);
    assert_eq!(volume_number(c0, 15, result.max_cell_volume), 74);
    assert_eq!(
        volume_number(&result.columns[2], 17, result.max_cell_volume),
        99
    );
}

#[test]
fn zero_volume_cells_map_to_zero_not_one() {
    // 范本无"最小 1"钳制：未冲刷到桶量的中间格量数为 0。
    let result = compute_point_figure(&scenario_a(), BOX, 2).expect("计算成功");
    let c0 = &result.columns[0];
    assert_eq!(volume_number(c0, 13, result.max_cell_volume), 0);
    assert_eq!(volume_number(c0, 14, result.max_cell_volume), 0);
    assert_eq!(
        volume_number(&result.columns[2], 15, result.max_cell_volume),
        0
    );
}

#[test]
fn golden_baseline_sh000001_r1() {
    // 范本 tests/test_chart_logic.py T1/T2/T3 基线（真数据 24 根，B=49，R=1）。
    let bars = parse_bars(GOLDEN_CSV);
    assert_eq!(bars.len(), 24);
    let result = compute_point_figure(
        &bars,
        PointFigureParams {
            box_value: 49.0,
            reversal: 1,
        },
        2,
    )
    .expect("计算成功");

    // T1：列起始 bar / 列关闭方向 / 每格方向。
    let starts: Vec<_> = result.columns.iter().map(|c| c.start_bar).collect();
    assert_eq!(starts, [0, 4, 10, 21]);
    let dirs: Vec<_> = result.columns.iter().map(|c| c.direction).collect();
    assert_eq!(
        dirs,
        [
            PfDirection::Down,
            PfDirection::Up,
            PfDirection::Up,
            PfDirection::Down
        ]
    );
    let cells: BTreeMap<(i32, usize), PfDirection> = result
        .columns
        .iter()
        .enumerate()
        .flat_map(|(ci, col)| {
            col.cell_dirs
                .iter()
                .map(move |(level, d)| ((*level, ci), *d))
        })
        .collect();
    assert_eq!(
        cells,
        BTreeMap::from([
            ((80, 0), PfDirection::Up),
            ((79, 0), PfDirection::Down),
            ((82, 1), PfDirection::Up),
            ((81, 1), PfDirection::Up),
            ((80, 1), PfDirection::Up),
            ((82, 2), PfDirection::Up),
            ((81, 2), PfDirection::Down),
            ((81, 3), PfDirection::Down),
            ((80, 3), PfDirection::Down),
            ((79, 3), PfDirection::Down),
        ])
    );

    // T2：量数基线（自动单位 = 最大格量/99；半数偶舍入）。
    let vn: BTreeMap<(i32, usize), u32> = result
        .columns
        .iter()
        .enumerate()
        .flat_map(|(ci, col)| {
            col.cell_dirs.keys().map(move |level| {
                (
                    (*level, ci),
                    volume_number(col, *level, result.max_cell_volume),
                )
            })
        })
        .collect();
    assert_eq!(
        vn,
        BTreeMap::from([
            ((80, 0), 0),
            ((79, 0), 61),
            ((82, 1), 18),
            ((81, 1), 48),
            ((80, 1), 30),
            ((82, 2), 80),
            ((81, 2), 99),
            ((81, 3), 31),
            ((80, 3), 0),
            ((79, 3), 17),
        ])
    );

    // T3：直方图列量 = 列 span 内 bar 量之和。
    let spans = [(0, 3), (4, 9), (10, 20), (21, 23)];
    for (col, (s, e)) in result.columns.iter().zip(spans) {
        assert!((col.volume - span_volume(&bars, s, e)).abs() < 1.0);
    }
    assert!((result.columns[0].volume - 230935778700.0).abs() < 1.0);
    assert_eq!(result.min_level, 79);
    assert_eq!(result.max_level, 82);
}

#[test]
fn golden_baseline_sh000001_r3_flips_only_at_last_bar() {
    // T4：R=3 抬高阈值、落点不变——本样本仅在末 bar 大跌时翻转。
    let bars = parse_bars(GOLDEN_CSV);
    let result = compute_point_figure(
        &bars,
        PointFigureParams {
            box_value: 49.0,
            reversal: 3,
        },
        2,
    )
    .expect("计算成功");
    let starts: Vec<_> = result.columns.iter().map(|c| c.start_bar).collect();
    assert_eq!(starts, [0, 23]);
}

#[test]
fn non_decimal_box_does_not_skip_rows() {
    // 回归：非 2 位小数格值（自动 ATR 格值这类）下，阈值若从逐步累加的
    // LP 价格再圆整会产生累积漂移，行号换算跳行（列内出现空洞、末行多落一格）。
    // LP 改为整数行号后，落格必须逐行连续。
    // 格值 = 50.7570833…（任意非 2 位小数格值，如上证指数的真实 ATR 量级）。
    let box_value = 1218.17 / 24.0;
    let candles = vec![
        // 种子行 65（h=3349.02）；l 未触及 64 行格值线。
        candle(0, 3328.40, 3349.02, 3304.59, 3316.93, 100.0),
        // 上扩 66 行（≥3349.97）；扩展入口触发，本 bar 不测转向。
        candle(1, 3330.00, 3360.00, 3300.00, 3350.00, 100.0),
        // 上扩 67 行（≥3400.72）；l=3300 若误测转向会立即翻转。
        candle(2, 3355.00, 3420.00, 3300.00, 3410.00, 100.0),
        // l 恰触未圆整的 66 行格值线 → 反转，新列首格 O66。
        candle(
            3,
            3380.00,
            3350.00,
            level_price(66, box_value),
            3350.00,
            100.0,
        ),
        // l 恰触未圆整的 65 行格值线 → O65（漂移实现会跳过此行）。
        candle(
            4,
            3320.00,
            3300.00,
            level_price(65, box_value),
            3300.00,
            100.0,
        ),
        // 大跌至 l=3040.69 → O64..O60 逐行连续；60 行格值线 3045.42 挡住 59 行。
        candle(5, 3200.00, 3200.00, 3040.69, 3050.00, 100.0),
    ];
    let result = compute_point_figure(
        &candles,
        PointFigureParams {
            box_value,
            reversal: 1,
        },
        2,
    )
    .expect("计算成功");

    assert_eq!(result.columns.len(), 2);
    let first = &result.columns[0];
    let first_rows: Vec<i32> = {
        let mut v: Vec<i32> = first.cell_dirs.keys().copied().collect();
        v.sort_unstable();
        v
    };
    assert_eq!(first_rows, [65, 66, 67]);
    assert!(first.cell_dirs.values().all(|d| *d == PfDirection::Up));
    let second = &result.columns[1];
    let rows: Vec<i32> = {
        let mut v: Vec<i32> = second.cell_dirs.keys().copied().collect();
        v.sort_unstable();
        v
    };
    assert_eq!(rows, [60, 61, 62, 63, 64, 65, 66]);
    assert!(second.cell_dirs.values().all(|d| *d == PfDirection::Down));
    assert_eq!(result.min_level, 60);
    assert_eq!(result.max_level, 67);
}

#[test]
fn small_forex_boxes_use_exact_price_thresholds() {
    let box_value = 0.0005;
    for (high, expected_max) in [(1.0868, 2173), (1.0912, 2182)] {
        let candles = vec![
            candle(0, 1.08, 1.08, 1.08, 1.08, 1.0),
            candle(1, 1.084, high, 1.083, high - 0.0001, 1.0),
        ];
        let result = compute_point_figure(
            &candles,
            PointFigureParams {
                box_value,
                reversal: 1,
            },
            5,
        )
        .expect("外汇小格值应可计算");
        assert_eq!(result.max_level, expected_max, "high={high}");
        assert!(level_price(result.max_level, box_value) <= high);
        assert!(level_price(result.max_level + 1, box_value) > high);
    }
}

#[test]
fn exact_decimal_grid_touch_is_not_lost_to_float_rounding() {
    let box_value = 0.00055;
    assert!(1.11760 < level_price(2032, box_value));
    let candles = vec![
        candle(0, 1.117, 1.117, 1.117, 1.117, 1.0),
        candle(1, 1.1171, 1.1171, 1.117, 1.1171, 1.0),
        candle(2, 1.1171, 1.11760, 1.1171, 1.1175, 1.0),
    ];
    let result = compute_point_figure(
        &candles,
        PointFigureParams {
            box_value,
            reversal: 1,
        },
        5,
    )
    .expect("精确触及格值线应可计算");
    assert_eq!(result.columns.last().unwrap().end_level, 2032);
}

#[test]
fn one_ulp_touch_covers_both_directions_without_crossing_grid_lines() {
    let box_value = 0.00055;
    let line = level_price(2032, box_value);
    let one_bit_above = line.next_up();
    let one_bit_below = line.next_down();
    let two_bits_above = one_bit_above.next_up();
    let two_bits_below = one_bit_below.next_down();
    assert!(touches_or_below(one_bit_above, 2032, box_value));
    assert!(touches_or_above(one_bit_below, 2032, box_value));
    assert!(!touches_or_below(two_bits_above, 2032, box_value));
    assert!(!touches_or_above(two_bits_below, 2032, box_value));
}

#[test]
fn highest_cell_stays_within_high_for_small_and_auto_boxes() {
    for box_value in [0.0005, 0.001] {
        let candles = vec![
            candle(0, 1.08, 1.08, 1.08, 1.08, 1.0),
            candle(1, 1.084, 1.0912, 1.083, 1.09, 1.0),
        ];
        let result = compute_point_figure(
            &candles,
            PointFigureParams {
                box_value,
                reversal: 1,
            },
            5,
        )
        .expect("小格值应可计算");
        assert!(level_price(result.max_level, result.box_value) <= 1.0912);
    }

    let mut candles: Vec<Candle> = (0..100)
        .map(|time| candle(time, 1.08, 1.0805, 1.08, 1.08, 1.0))
        .collect();
    candles.push(candle(100, 1.086, 1.0912, 1.085, 1.09, 1.0));
    let result = compute_point_figure(
        &candles,
        PointFigureParams {
            box_value: 0.0,
            reversal: 1,
        },
        5,
    )
    .expect("自动格值应可计算");
    assert!(level_price(result.max_level, result.box_value) <= 1.0912);
}

/// 列内格逐行连续（无空洞）——任意格值下的结构不变量。
#[test]
fn columns_are_row_contiguous_for_arbitrary_boxes() {
    let box_values = [50.757083333333336, 0.005, 7.777, 123.456, 0.1];
    for box_value in box_values {
        let candles = parse_bars(GOLDEN_CSV);
        match compute_point_figure(
            &candles,
            PointFigureParams {
                box_value,
                reversal: 1,
            },
            2,
        ) {
            Ok(result) => {
                for (ci, col) in result.columns.iter().enumerate() {
                    let span = col.end_level - col.start_level + 1;
                    assert_eq!(
                        col.cell_dirs.len() as i32,
                        span,
                        "box={box_value} col{ci} 列内跳行"
                    );
                }
            }
            Err(PfError::TooManyRows { .. }) => {}
            Err(error) => panic!("box={box_value} 出现意外错误：{error}"),
        }
    }
}
