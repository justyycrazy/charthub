//! 见 `tests.rs`。

use super::super::measure::measure_selection;
use super::super::*;

// ---- 测量（范本 tests/test_chart_logic.py T5/T6/T7 真值的 level 坐标版）----

/// 构造一列测试柱：levels 为放置格行号。
pub(super) fn cell_col(levels: &[i32]) -> PointFigureColumn {
    let mut col = PointFigureColumn {
        direction: PfDirection::Up,
        start_level: levels[0],
        end_level: levels[0],
        start_bar: 0,
        cell_dirs: HashMap::new(),
        volume_by_level: HashMap::new(),
        volume: 0.0,
    };
    for &l in levels {
        col.cell_dirs.insert(l, PfDirection::Up);
        col.start_level = col.start_level.min(l);
        col.end_level = col.end_level.max(l);
    }
    col
}

/// 手工网格：levels 59..=122（64 行，对应范本 v0=8540、行标签 = 8540 − 70×行），
/// 格值 70——level = 122 − app行，level×70 与范本行标签逐值相等。
pub(super) fn grid(columns: Vec<PointFigureColumn>) -> PointFigureResult {
    PointFigureResult {
        columns,
        box_value: 70.0,
        min_level: 59,
        max_level: 122,
        max_cell_volume: 0.0,
        max_column_volume: 0.0,
    }
}

/// 填充列（不影响扫描：扫描只看最右有效列）。
pub(super) fn filler(n: usize) -> Vec<PointFigureColumn> {
    vec![cell_col(&[100]); n]
}

#[test]
fn measure_down_t5_two_values() {
    // T5 3下-A：选 51 行（level71，价 4970）3 格（4~6 列）；上方高点 (50,6)→level72。
    let mut cols = filler(4);
    cols.push(cell_col(&[71]));
    cols.push(cell_col(&[71]));
    cols.push(cell_col(&[71, 72]));
    let result = grid(cols);
    let sel = PfSelection {
        col0: 4,
        col1: 6,
        level0: 71,
        level1: 71,
    };
    let m = measure_selection(&result, sel, 3, PfDirection::Down).expect("测量成功");
    assert_eq!(m.direction, PfDirection::Down);
    assert_eq!(m.span_cols, 3);
    assert_eq!(m.d, 9); // 列跨距 3 × R 3
    let got: Vec<(i32, f64, bool)> = m
        .targets
        .iter()
        .map(|t| (t.target_level, t.price, t.secondary))
        .collect();
    assert_eq!(got, vec![(62, 4340.0, false), (63, 4410.0, true)]);
    assert_eq!(m.targets[1].anchor_level, 72); // 第二锚点 = 上方高点
    assert!(!m.out_of_range);
}

#[test]
fn measure_down_t6_two_values() {
    // T6 3下-B：选 53 行（level69，价 4830）3 格（2~4 列）；高点 (51,4)→level71。
    let mut cols = filler(2);
    cols.push(cell_col(&[69]));
    cols.push(cell_col(&[69]));
    cols.push(cell_col(&[69, 71]));
    let result = grid(cols);
    let sel = PfSelection {
        col0: 2,
        col1: 4,
        level0: 69,
        level1: 69,
    };
    let m = measure_selection(&result, sel, 3, PfDirection::Down).expect("测量成功");
    let got: Vec<(i32, f64)> = m
        .targets
        .iter()
        .map(|t| (t.target_level, t.price))
        .collect();
    assert_eq!(got, vec![(60, 4200.0), (62, 4340.0)]);
    assert_eq!(m.targets[1].anchor_level, 71);
}

#[test]
fn measure_up_t7_fixed_mirror_two_values() {
    // T7（修复镜像版）：选 58 行（level64，价 4480）3 格（9~11 列）；
    // 下方低点 (63,11)→level59 → 两值 5110 / 4760。
    let mut cols = filler(9);
    cols.push(cell_col(&[64]));
    cols.push(cell_col(&[64]));
    cols.push(cell_col(&[64, 62, 61, 59]));
    let result = grid(cols);
    let sel = PfSelection {
        col0: 9,
        col1: 11,
        level0: 64,
        level1: 64,
    };
    let m = measure_selection(&result, sel, 3, PfDirection::Up).expect("测量成功");
    assert_eq!(m.direction, PfDirection::Up);
    assert_eq!(m.d, 9);
    let got: Vec<(i32, f64, bool)> = m
        .targets
        .iter()
        .map(|t| (t.target_level, t.price, t.secondary))
        .collect();
    assert_eq!(got, vec![(73, 5110.0, false), (68, 4760.0, true)]);
    assert_eq!(m.targets[1].anchor_level, 59); // 第二锚点 = 下方最低点
    assert!(!m.out_of_range);
}

#[test]
fn measure_rejects_single_cell_and_empty_selection() {
    let mut cols = filler(2);
    cols.push(cell_col(&[71]));
    let result = grid(cols);
    // 单格（1×1）静默拒绝。
    let one = PfSelection {
        col0: 2,
        col1: 2,
        level0: 71,
        level1: 71,
    };
    assert!(measure_selection(&result, one, 3, PfDirection::Down).is_none());
    // 多格但全为未放置格（列 0~1 的 level80 无格子）→ None。
    let empty = PfSelection {
        col0: 0,
        col1: 1,
        level0: 80,
        level1: 81,
    };
    assert!(measure_selection(&result, empty, 3, PfDirection::Down).is_none());
}

#[test]
fn measure_dedups_secondary_anchor_equal_to_primary() {
    // 最右列在扫描范围内最高点即选区行本身 → 只出 1 值（范本 sec == rows[-1] 去重）。
    let mut cols = filler(4);
    cols.push(cell_col(&[71]));
    cols.push(cell_col(&[71]));
    cols.push(cell_col(&[71])); // 无 72 高点
    let result = grid(cols);
    let sel = PfSelection {
        col0: 4,
        col1: 6,
        level0: 71,
        level1: 71,
    };
    let m = measure_selection(&result, sel, 3, PfDirection::Down).expect("测量成功");
    assert_eq!(m.targets.len(), 1);
    assert_eq!(m.targets[0].target_level, 62);
}

#[test]
fn measure_flags_out_of_range_targets() {
    // 越界 = 目标行不存在（低于零价 / 高于最高行）；内容范围内的低目标
    // 不再视为越界（网格铺满视口后延伸行真实存在，视口可达性由绘制层判定）。
    let mut cols = filler(2);
    cols.push(cell_col(&[69]));
    cols.push(cell_col(&[69]));
    cols.push(cell_col(&[69, 71]));
    let result = grid(cols);
    let sel = PfSelection {
        col0: 2,
        col1: 4,
        level0: 69,
        level1: 69,
    };
    // d = 3列 × 30 = 90 → 目标 69−90 = −21 < 0 → 越界。
    let m = measure_selection(&result, sel, 30, PfDirection::Down).expect("测量成功");
    assert_eq!(m.targets[0].target_level, -21);
    assert!(m.out_of_range);
    // 常规转向下目标 60 / 62 ≥ 0 → 不越界。
    let m2 = measure_selection(&result, sel, 3, PfDirection::Down).expect("测量成功");
    assert!(!m2.out_of_range);
}

#[test]
fn measure_flags_row_overflow_without_panic() {
    // 行号贴近 i32::MAX：上涨投射 (i32::MAX − 4) + 9 的行号加法溢出。
    // 溢出即目标行不存在，应记为越界而不是 panic。
    let top = i32::MAX - 3;
    let sel_level = top - 1;
    let mut cols = vec![cell_col(&[sel_level]), cell_col(&[sel_level])];
    cols.push(cell_col(&[sel_level, top]));
    let mut result = grid(cols);
    result.min_level = sel_level;
    result.max_level = top;
    let sel = PfSelection {
        col0: 0,
        col1: 2,
        level0: sel_level,
        level1: sel_level,
    };

    let m = measure_selection(&result, sel, 3, PfDirection::Up).expect("测量成功");
    assert!(m.out_of_range);
    assert_eq!(m.targets.len(), 1);
    assert!(
        m.targets[0].target_level > result.max_level,
        "溢出目标按不存在的行记录：{}",
        m.targets[0].target_level
    );

    // 未溢出的近顶投射保持真实行号：目标 = (i32::MAX − 4) + 3，高于最高行同样越界。
    let m = measure_selection(&result, sel, 1, PfDirection::Up).expect("测量成功");
    assert_eq!(m.targets[0].target_level, i32::MAX - 1);
    assert!(m.out_of_range);
}

#[test]
fn measure_flags_reversal_beyond_i32_as_out_of_range() {
    // 转向值极大时 d 饱和到 u32::MAX，无法用 i32 行号表示：按目标行不存在
    // 记为越界，不得回绕成相反方向的行号。
    let mut cols = filler(2);
    cols.push(cell_col(&[69]));
    cols.push(cell_col(&[69]));
    cols.push(cell_col(&[69, 71]));
    let result = grid(cols);
    let sel = PfSelection {
        col0: 2,
        col1: 4,
        level0: 69,
        level1: 69,
    };

    let m = measure_selection(&result, sel, u32::MAX, PfDirection::Down).expect("测量成功");
    assert_eq!(m.d, u32::MAX);
    assert!(m.out_of_range);
    assert_eq!(m.targets.len(), 2);
    assert!(
        m.targets.iter().all(|t| t.target_level < 0),
        "下跌溢出目标按零价之下的行记录：{:?}",
        m.targets
    );
}
