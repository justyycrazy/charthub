//! 点数图 / 量数图：共用点数列算法、固定格子绘制与量数换算。
//!
//! 点数列算法以 `wyckoff-chart-core/wyckoff_chart.py::build_columns` 为范本移植
//! （原应用逆向算法，经 24 根真数据基线 T1/T2/T3 验证）：LP 逐格状态机 +
//! 尖端桶量分配，点数图（XO）与量数图（量数）共享同一骨架。

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use egui::{Align2, Color32, CornerRadius, FontId, PointerButton, Rect, Sense, Vec2, pos2};
use thiserror::Error;

use crate::model::market::{Candle, ChartType, fmt_price, fmt_ts};
use crate::theme::palette as pal;

// ===========================================================================
// 共用点数列算法
// ===========================================================================

/// 点数列方向：上涨 X / 下跌 O。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PfDirection {
    Up,
    Down,
}

impl PfDirection {
    pub fn color(self) -> Color32 {
        match self {
            Self::Up => pal::UP,
            Self::Down => pal::DOWN,
        }
    }
}

/// 一列点数（点数图与量数图共用）。
#[derive(Debug, Clone)]
pub struct PointFigureColumn {
    /// 列关闭时的趋势方向（量数直方图颜色）；末列为最终趋势。
    pub direction: PfDirection,
    /// 占用的最低价格格（含）。
    pub start_level: i32,
    /// 占用的最高价格格（含）。
    pub end_level: i32,
    /// 建立该列的 K 线时间（转向 bar 归新列）。
    #[allow(dead_code)] // 预留：后续列时间标注
    pub time: String,
    /// 建立该列的 K 线下标（转向 bar 归新列；直方图列量 span 起点）。
    pub start_bar: usize,
    /// 每格创建方向（XO 符号 / 量数红蓝）。
    pub cell_dirs: HashMap<i32, PfDirection>,
    /// 每格尖端桶分配到的原始成交量（量数图用；未冲刷的格无条目）。
    pub volume_by_level: HashMap<i32, f64>,
    /// 直方图列量 = 列 span（[start_bar, 下一列 start_bar-1]）内 bar 量之和。
    pub volume: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointFigureParams {
    /// 箱格值；0 表示自动计算。
    pub box_value: f64,
    /// 反转格数（1 / 3 / 5）。
    pub reversal: u32,
}

pub const REVERSAL_CHOICES: [u32; 3] = [1, 3, 5];
/// 转向值默认 1（工具栏转向值控件 1 / 3 / 5）。
pub const DEFAULT_REVERSAL: u32 = 1;
/// 自动箱格值基准：ATR 周期。
pub const ATR_PERIOD: usize = 100;
/// 自动箱格值取整允许的最大相对误差（2%）。
pub const BOX_MAX_ERROR: f64 = 0.02;
/// 价格行数上限，超过时拒绝计算并提示增大箱格值。
pub const MAX_PRICE_ROWS: usize = 240;

#[derive(Debug, Error)]
pub enum PfError {
    #[error("没有可用的行情数据，无法计算点数列")]
    EmptyData,
    #[error("价格数据包含非法数值")]
    NonFinitePrice,
    #[error("数据源缺少成交量，无法绘制量数图")]
    MissingVolume,
    #[error("箱格值必须是大于 0 的有限数值（0 或留空表示自动计算）")]
    InvalidBox(f64),
    #[error("价格行数超过 {limit} 行保护上限，请增大箱格值")]
    TooManyRows { limit: usize },
    #[error("价格与箱格值换算超出可表示范围，请增大箱格值")]
    PriceLevelOverflow,
    #[error("反转格数超出可表示范围：{0}")]
    InvalidReversal(u32),
    #[error("无法计算 ATR({period})（数据不足或行情无波动），无法自动格值")]
    AtrUnavailable { period: usize },
}

pub fn validate_volume_number_data(candles: &[Candle]) -> Result<(), PfError> {
    if candles.is_empty() {
        return Err(PfError::EmptyData);
    }
    if candles.iter().any(|c| c.volume.is_none()) {
        return Err(PfError::MissingVolume);
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct PointFigureResult {
    pub columns: Vec<PointFigureColumn>,
    /// 实际生效的箱格值。
    pub box_value: f64,
    /// 箱格值是否为自动计算（供测试与调试使用）。
    #[allow(dead_code)]
    pub box_was_auto: bool,
    /// 反转格数（保留在结果中，供后续展示与调试）。
    #[allow(dead_code)]
    pub reversal: u32,
    pub min_level: i32,
    pub max_level: i32,
    pub max_cell_volume: f64,
    pub max_column_volume: f64,
}

impl PointFigureResult {
    pub fn price_rows(&self) -> usize {
        (self.max_level - self.min_level + 1).max(0) as usize
    }
}

/// 价格 → 整数价格格（行 r 覆盖价格带 [r*格值, (r+1)*格值)；与范本 row_of 一致）。
fn checked_price_level(price: f64, box_value: f64) -> Result<i32, PfError> {
    let level = (price / box_value + 1e-9).floor();
    if !level.is_finite() || level < i32::MIN as f64 || level > i32::MAX as f64 {
        return Err(PfError::PriceLevelOverflow);
    }
    Ok(level as i32)
}

/// 半数偶舍入（与 Python `round` 一致，用于量数换算）。
fn round_half_even(x: f64) -> f64 {
    let f = x.floor();
    let frac = x - f;
    // frac > 0.5，或恰好 0.5 且 floor 为奇数 → 进位；否则舍去。
    if frac > 0.5 || (frac == 0.5 && (f as i64) % 2 != 0) {
        f + 1.0
    } else {
        f
    }
}

/// 价格格 → 价格。
pub fn level_price(level: i32, box_value: f64) -> f64 {
    level as f64 * box_value
}

fn touches_or_above(price: f64, row: i32, box_value: f64) -> bool {
    price >= level_price(row, box_value).next_down()
}

fn touches_or_below(price: f64, row: i32, box_value: f64) -> bool {
    price <= level_price(row, box_value).next_up()
}

/// ATR：末 `min(period, len)` 个真实波幅（TR）的简单平均。TR 首 bar 取
/// high−low，其后取 max(high−low, |high−前收|, |low−前收|)。数据为空、
/// 含非法数值（含倒挂高低价）或周期为 0 返回 None。
pub fn atr_value(candles: &[Candle], period: usize) -> Option<f64> {
    if candles.is_empty() || period == 0 {
        return None;
    }
    let mut trs = VecDeque::with_capacity(period.min(candles.len()));
    for (i, c) in candles.iter().enumerate() {
        if !(c.high.is_finite() && c.low.is_finite() && c.close.is_finite()) {
            return None;
        }
        let tr = if i == 0 {
            c.high - c.low
        } else {
            let pc = candles[i - 1].close;
            (c.high - c.low)
                .max((c.high - pc).abs())
                .max((c.low - pc).abs())
        };
        if !tr.is_finite() || tr < 0.0 {
            return None;
        }
        trs.push_back(tr);
        if trs.len() > period {
            trs.pop_front();
        }
    }
    let count = trs.len();
    Some(trs.iter().sum::<f64>() / count as f64)
}

/// 范本 `calculate_box` 的移植：按允许的最大相对取整误差反推小数位数。
///
/// 四舍五入的最大绝对误差是取整步长的一半，据此反推需要保留的小数位：
/// `decimal_places = max(0, -floor(log10(2 * atr * max_error)))`，再按该
/// 位数四舍五入（Rust 浮点格式化与 Python `round` 同为半数偶舍入）。
/// atr 非有限 / 非正，或 max_error 不在 (0, 0.5) 内返回 None。
pub fn calculate_box(atr: f64, max_error: f64) -> Option<f64> {
    const MAX_DECIMAL_PLACES: f64 = 324.0;

    if !atr.is_finite() || atr <= 0.0 || !(max_error > 0.0 && max_error < 0.5) {
        return None;
    }
    let scaled = 2.0 * atr * max_error;
    if scaled == 0.0 || scaled.is_nan() {
        return None;
    }
    let digits = if scaled.is_infinite() {
        0.0
    } else {
        0f64.max(-(scaled.log10().floor()))
    };
    if !digits.is_finite() || digits > MAX_DECIMAL_PLACES {
        return None;
    }
    let digits = digits as usize;
    format!("{atr:.digits$}").parse().ok()
}

/// 自动箱格值：ATR(100) 经 [`calculate_box`] 按最大相对误差 2% 取整，
/// 按品种最小报价单位设置下限，且下限不超过数据中的实际价格量级。
pub fn auto_box_value(candles: &[Candle], precision: u32) -> Result<f64, PfError> {
    let atr =
        atr_value(candles, ATR_PERIOD).ok_or(PfError::AtrUnavailable { period: ATR_PERIOD })?;
    let box_value =
        calculate_box(atr, BOX_MAX_ERROR).ok_or(PfError::AtrUnavailable { period: ATR_PERIOD })?;
    let min_box = 10f64.powi(-(precision as i32));
    let price_scale = candles
        .iter()
        .flat_map(|c| [c.open, c.high, c.low, c.close])
        .filter_map(|price| {
            let magnitude = price.abs();
            (magnitude.is_finite() && magnitude > 0.0).then_some(magnitude)
        })
        .min_by(f64::total_cmp)
        .map(|price| 10f64.powi(price.log10().floor() as i32))
        .unwrap_or(min_box);
    Ok(box_value.max(min_box.min(price_scale)))
}

/// 计算点数列（范本 `wyckoff_chart.build_columns` 的移植，LP 以整数行号表示）。
///
/// 规则（范本注释逐条对应，经 24 根真数据基线验证）：
/// - 行网格 = 格值绝对整数倍；种子 LP 行 = floor(首bar最高价/格值)；
///   trend 恒从 UP 起步，并在种子行放一颗种子格。
/// - trend=UP：若 `high ≥ 行(LP+1) 格值线`：while 逐格上扩（LP 每格 +1 行）；
///   否则若 `low ≤ 行(LP-转向) 格值线`：转 DOWN，从当前 LP 起逐格下行
///   （首格在 LP-1 行；转向值只抬高触发阈值，不改变落点）。trend=DOWN 对称。
/// - 扩展触发时该 bar 不做转向测试（翻转在扩展的 else 路径）。
/// - 列规则：转向格的行已存在于当前列 → 另起新列（转向 bar 归新列）；
///   否则原列继续（可混合方向）；同行重复放格去重、保留先到方向。
/// - 量分配（尖端桶）：每 bar 量进当前列最新格的桶；bar 创建新格时先把桶
///   冲入旧尖端格，再以本 bar 量为新格桶初值；多格 bar 全部计入最后一个格。
/// - 行号溢出或总行数超过 `MAX_PRICE_ROWS` 时立即失败，避免逐格计算失控。
pub fn compute_point_figure(
    candles: &[Candle],
    params: PointFigureParams,
    precision: u32,
) -> Result<PointFigureResult, PfError> {
    if candles.is_empty() {
        return Err(PfError::EmptyData);
    }
    if candles.iter().any(|c| {
        !(c.open.is_finite()
            && c.high.is_finite()
            && c.low.is_finite()
            && c.close.is_finite()
            && c.volume.is_none_or(|v| v.is_finite()))
    }) {
        return Err(PfError::NonFinitePrice);
    }
    if !(params.box_value.is_finite() && params.box_value >= 0.0) {
        return Err(PfError::InvalidBox(params.box_value));
    }
    let (box_value, was_auto) = if params.box_value == 0.0 {
        (auto_box_value(candles, precision)?, true)
    } else {
        (params.box_value, false)
    };
    if !(box_value > 0.0 && box_value.is_finite()) {
        return Err(PfError::InvalidBox(box_value));
    }
    let rev = i32::try_from(params.reversal.max(1))
        .map_err(|_| PfError::InvalidReversal(params.reversal))?;
    let time_fmt = "%Y-%m-%d %H:%M";

    // 种子：LP 行 = floor(首bar最高价/格值)；种子行放一颗种子格。
    let first = &candles[0];
    let mut lp_row = checked_price_level(first.high, box_value)?;
    let mut trend = PfDirection::Up;
    let seed_row = lp_row;
    let mut columns = vec![PointFigureColumn {
        direction: PfDirection::Up,
        start_level: seed_row,
        end_level: seed_row,
        time: fmt_ts(first.time, time_fmt),
        start_bar: 0,
        cell_dirs: HashMap::from([(seed_row, PfDirection::Up)]),
        volume_by_level: HashMap::new(),
        volume: 0.0,
    }];
    let mut tip_row = seed_row;
    let mut bucket = 0.0f64;

    let mut min_seen = seed_row;
    let mut max_seen = seed_row;
    let mut push_made = |made: &mut Vec<(i32, PfDirection, bool)>,
                         row: i32,
                         direction: PfDirection,
                         first_flip: bool|
     -> Result<(), PfError> {
        let next_min = min_seen.min(row);
        let next_max = max_seen.max(row);
        if next_max as i64 - next_min as i64 + 1 > MAX_PRICE_ROWS as i64 {
            return Err(PfError::TooManyRows {
                limit: MAX_PRICE_ROWS,
            });
        }
        min_seen = next_min;
        max_seen = next_max;
        made.push((row, direction, first_flip));
        Ok(())
    };

    for (i, bar) in candles.iter().enumerate() {
        let trend_in = trend;
        // (行, 方向, 是否转向首格)，按创建序。
        let mut made: Vec<(i32, PfDirection, bool)> = Vec::new();
        if trend == PfDirection::Up {
            let next_up = lp_row.checked_add(1).ok_or(PfError::PriceLevelOverflow)?;
            if touches_or_above(bar.high, next_up, box_value) {
                // 扩展入口（触发则本 bar 不测转向）。
                loop {
                    let next = lp_row.checked_add(1).ok_or(PfError::PriceLevelOverflow)?;
                    if !touches_or_above(bar.high, next, box_value) {
                        break;
                    }
                    lp_row = next;
                    push_made(&mut made, lp_row, PfDirection::Up, false)?;
                }
            } else if touches_or_below(
                bar.low,
                lp_row.checked_sub(rev).ok_or(PfError::PriceLevelOverflow)?,
                box_value,
            ) {
                // 转向：LP 不跳变，从当前 LP 逐格下行。
                trend = PfDirection::Down;
                let mut first_cell = true;
                loop {
                    let next = lp_row.checked_sub(1).ok_or(PfError::PriceLevelOverflow)?;
                    if !touches_or_below(bar.low, next, box_value) {
                        break;
                    }
                    lp_row = next;
                    push_made(&mut made, lp_row, PfDirection::Down, first_cell)?;
                    first_cell = false;
                }
            }
        } else {
            let next_down = lp_row.checked_sub(1).ok_or(PfError::PriceLevelOverflow)?;
            if touches_or_below(bar.low, next_down, box_value) {
                loop {
                    let next = lp_row.checked_sub(1).ok_or(PfError::PriceLevelOverflow)?;
                    if !touches_or_below(bar.low, next, box_value) {
                        break;
                    }
                    lp_row = next;
                    push_made(&mut made, lp_row, PfDirection::Down, false)?;
                }
            } else if touches_or_above(
                bar.high,
                lp_row.checked_add(rev).ok_or(PfError::PriceLevelOverflow)?,
                box_value,
            ) {
                trend = PfDirection::Up;
                let mut first_cell = true;
                loop {
                    let next = lp_row.checked_add(1).ok_or(PfError::PriceLevelOverflow)?;
                    if !touches_or_above(bar.high, next, box_value) {
                        break;
                    }
                    lp_row = next;
                    push_made(&mut made, lp_row, PfDirection::Up, first_cell)?;
                    first_cell = false;
                }
            }
        }

        if !made.is_empty() {
            // 冲刷旧尖端桶 →（转向格行已存在则另起新列）→ 放格 → 本 bar 量入新桶。
            let cur = columns.last_mut().expect("种子列始终存在");
            *cur.volume_by_level.entry(tip_row).or_insert(0.0) += bucket;
            bucket = 0.0;
            let (first_row, _, first_flip) = made[0];
            if first_flip
                && columns
                    .last()
                    .expect("种子列始终存在")
                    .cell_dirs
                    .contains_key(&first_row)
            {
                // 列关闭，方向 = 结束时趋势；转向 bar 归新列。
                let cur = columns.last_mut().expect("种子列始终存在");
                cur.direction = trend_in;
                columns.push(PointFigureColumn {
                    direction: trend_in,
                    start_level: first_row,
                    end_level: first_row,
                    time: fmt_ts(bar.time, time_fmt),
                    start_bar: i,
                    cell_dirs: HashMap::new(),
                    volume_by_level: HashMap::new(),
                    volume: 0.0,
                });
            }
            for (row, dir, _) in made {
                let cur = columns.last_mut().expect("种子列始终存在");
                if cur.cell_dirs.contains_key(&row) {
                    continue; // 去重，保留先到方向
                }
                cur.cell_dirs.insert(row, dir);
                cur.start_level = cur.start_level.min(row);
                cur.end_level = cur.end_level.max(row);
                tip_row = row;
            }
        }
        bucket += bar.volume.unwrap_or(0.0);
    }

    // 收尾：末列方向 = 最终趋势，冲刷余量入当前尖端桶。
    {
        let cur = columns.last_mut().expect("种子列始终存在");
        cur.direction = trend;
        *cur.volume_by_level.entry(tip_row).or_insert(0.0) += bucket;
    }

    // 直方图列量：列 span = [start, 下一列 start-1]（末列到最后一根 bar）；转向 bar 归新列。
    let last_bar = candles.len() - 1;
    for ci in 0..columns.len() {
        let s = columns[ci].start_bar;
        let e = columns
            .get(ci + 1)
            .map_or(last_bar, |c| c.start_bar.saturating_sub(1))
            .min(last_bar);
        columns[ci].volume = candles[s..=e].iter().map(|b| b.volume.unwrap_or(0.0)).sum();
    }

    let mut min_level = i32::MAX;
    let mut max_level = i32::MIN;
    let mut max_cell = 0.0f64;
    let mut max_col_vol = 0.0f64;
    for col in &columns {
        for &level in col.cell_dirs.keys() {
            min_level = min_level.min(level);
            max_level = max_level.max(level);
        }
        for v in col.volume_by_level.values() {
            max_cell = max_cell.max(*v);
        }
        max_col_vol = max_col_vol.max(col.volume);
    }

    Ok(PointFigureResult {
        columns,
        box_value,
        box_was_auto: was_auto,
        reversal: params.reversal,
        min_level,
        max_level,
        max_cell_volume: max_cell,
        max_column_volume: max_col_vol,
    })
}

/// 量数换算：`round(尖端桶原始量 / 单位)`，99 封顶，无原始量的格为 0。
///
/// 自动单位 = 最大格量 / 99（范本 `build_volume_figures`），故按
/// `(量 / 最大格量) × 99` 等价计算；舍入采用 Python `round` 的半数偶舍入。
pub fn volume_number(col: &PointFigureColumn, level: i32, max_cell_volume: f64) -> u32 {
    let v = col.volume_by_level.get(&level).copied().unwrap_or(0.0);
    if v <= 0.0 || max_cell_volume <= 0.0 {
        0
    } else {
        round_half_even(v / max_cell_volume * 99.0).min(99.0) as u32
    }
}

// ===========================================================================
// 框选测量（范本 wyckoff_chart.measure 的移植；level 坐标：越大价格越高）
// ===========================================================================

/// 框选格矩形（列 × 价格 level，均含端点）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PfSelection {
    pub col0: usize,
    pub col1: usize,
    pub level0: i32,
    pub level1: i32,
}

impl PfSelection {
    /// 两格（列, level）规整为含端点矩形。
    pub fn from_points(a: (usize, i32), b: (usize, i32)) -> Self {
        Self {
            col0: a.0.min(b.0),
            col1: a.0.max(b.0),
            level0: a.1.min(b.1),
            level1: a.1.max(b.1),
        }
    }

    /// 选区覆盖的原始格子数（列跨距 × 行跨距）。
    pub fn cell_count(&self) -> u64 {
        let cols = (self.col1 - self.col0 + 1) as u64;
        let rows = (self.level1 - self.level0 + 1).max(0) as u64;
        cols * rows
    }
}

/// 选区首尾格（拖拽起点 / 终点）的标记一致性：(测量上涨可用, 测量下跌可用)。
///
/// 首尾同为放置的 X（上涨）→ 测量下跌可用；同为放置的 O（下跌）→ 测量上涨可用；
/// 标记不一致，或任一格未放置（空格）→ 双双禁用。
pub fn selection_ends_match(
    result: &PointFigureResult,
    ends: ((usize, i32), (usize, i32)),
) -> (bool, bool) {
    let mark = |(c, level): (usize, i32)| -> Option<PfDirection> {
        result
            .columns
            .get(c)
            .and_then(|col| col.cell_dirs.get(&level))
            .copied()
    };
    match (mark(ends.0), mark(ends.1)) {
        (Some(PfDirection::Up), Some(PfDirection::Up)) => (false, true),
        (Some(PfDirection::Down), Some(PfDirection::Down)) => (true, false),
        _ => (false, false),
    }
}

/// 一个测量目标位：锚点行 ± d 的投射。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PfTarget {
    pub anchor_level: i32,
    pub target_level: i32,
    pub price: f64,
    /// 是否第二锚点（最右列高/低点）投射。
    pub secondary: bool,
}

/// 框选测量结果。
#[derive(Debug, Clone, PartialEq)]
pub struct PfMeasurement {
    pub direction: PfDirection,
    /// 选区列跨距（范本语义：计数由列跨距决定，不是格子数）。
    pub span_cols: usize,
    /// 行位移 = 列跨距 × 转向值。
    pub d: u32,
    pub targets: Vec<PfTarget>,
    /// 任一目标行不存在（高于最高行或低于零价）。
    pub out_of_range: bool,
}

/// 威科夫计数投射（范本 `wyckoff_chart.measure` 的 level 坐标版；上涨扫描
/// 采用修复后的镜像规则——上涨 / 下跌均给「选区行投射 + 最右列低/高点投射」两值）。
///
/// 与范本的逐条对应（app 行号越大价格越低，本项目 level 越大价格越高，已镜像）：
/// - 选区原始格子数 ≤ 1 → None（范本单格静默拒绝）。
/// - 有效列 / 行集 = 选区内含放置格（`cell_dirs` 有条目）的列与行；无有效列 → None。
/// - d = 列跨距 × 转向值；锚1 = 选区放置格最小 level（范本 `rows[-1]` = 最低价行）。
/// - 锚2（最右有效列内扫描）：下跌在 [锚1, max_level] 取最大放置 level（上方高点）；
///   上涨在 [min_level, 选区最大 level] 取最小放置 level（下方低点）；与锚1 相同去重。
/// - 目标 level = 锚 ± d（上涨 + / 下跌 −），价格 = level_price(目标行)；
///   任一目标行不存在（高于 max_level 或低于 0）即 out_of_range，
///   行号运算溢出同样按目标行不存在处理。
///   内容下方的延伸行由视口网格呈现，是否可达由绘制层按视口判定。
pub fn measure_selection(
    result: &PointFigureResult,
    sel: PfSelection,
    reversal: u32,
    rise: bool,
) -> Option<PfMeasurement> {
    if sel.cell_count() <= 1 {
        return None; // 单格静默拒绝
    }
    // 有效列 / 行集：选区内含放置格的列与行。
    let placed = |c: usize, level: i32| {
        result
            .columns
            .get(c)
            .is_some_and(|col| col.cell_dirs.contains_key(&level))
    };
    let col_lo = sel.col0;
    let col_hi = sel.col1.min(result.columns.len().saturating_sub(1));
    let mut width: Vec<usize> = Vec::new();
    let mut sel_min = i32::MAX;
    let mut sel_max = i32::MIN;
    for c in col_lo..=col_hi {
        let mut col_placed = false;
        for level in sel.level0..=sel.level1 {
            if placed(c, level) {
                col_placed = true;
                sel_min = sel_min.min(level);
                sel_max = sel_max.max(level);
            }
        }
        if col_placed {
            width.push(c);
        }
    }
    let left = *width.first()?;
    let right = *width.last()?;
    let d = ((right - left + 1) as u32).saturating_mul(reversal.max(1));

    // 锚1 = 选区放置格最低价；锚2 = 最右有效列内的高/低点扫描（修复版镜像）。
    let anchor1 = sel_min;
    let right_col = &result.columns[right];
    let sec = if rise {
        (result.min_level..=sel_max).find(|&l| right_col.cell_dirs.contains_key(&l))
    } else {
        (anchor1..=result.max_level)
            .rev()
            .find(|&l| right_col.cell_dirs.contains_key(&l))
    };

    let sign: i32 = if rise { 1 } else { -1 };
    // 目标行 = 锚 ± d。d 超出 i32 或行号加法溢出时目标行必然不存在（高于最高行 /
    // 低于零价）：按越界处理，并把该目标钉到紧邻的不存在行，绘制层沿用对
    // 越界目标的提示。
    let project = |anchor: i32| -> (i32, bool) {
        match i32::try_from(d)
            .ok()
            .and_then(|d| sign.checked_mul(d))
            .and_then(|offset| anchor.checked_add(offset))
        {
            Some(level) => (level, false),
            None => (
                if rise {
                    result.max_level.saturating_add(1)
                } else {
                    -1
                },
                true,
            ),
        }
    };
    let (target, overflow) = project(anchor1);
    let mut targets = vec![PfTarget {
        anchor_level: anchor1,
        target_level: target,
        price: level_price(target, result.box_value),
        secondary: false,
    }];
    let mut out_of_range = overflow;
    if let Some(sec) = sec
        && sec != anchor1
    {
        let (target, overflow) = project(sec);
        out_of_range |= overflow;
        targets.push(PfTarget {
            anchor_level: sec,
            target_level: target,
            price: level_price(target, result.box_value),
            secondary: true,
        });
    }
    // 网格铺满视口后，内容下方行在内容不足一屏时真实存在；此处只标记
    // 「目标行根本不存在」的越界（高于最高行 / 低于零价），满屏时低于
    // 内容底部的不可达行由绘制层按视口补充判定。
    out_of_range |= targets
        .iter()
        .any(|t| t.target_level < 0 || t.target_level > result.max_level);

    Some(PfMeasurement {
        direction: if rise {
            PfDirection::Up
        } else {
            PfDirection::Down
        },
        span_cols: right - left + 1,
        d,
        targets,
        out_of_range,
    })
}

// ===========================================================================
// 固定格子绘制
// ===========================================================================

/// 固定格子尺寸（egui 逻辑单位），界面标注为 22 × 22 PX。
pub const CELL_W: f32 = 22.0;
pub const CELL_H: f32 = 22.0;

/// 格子尺寸计算：与内容尺寸无关，始终固定 22 × 22。
/// （绘制路径直接使用 CELL_W / CELL_H 常量；此函数供测试与外部调用验证固定性。）
#[allow(dead_code)]
pub fn cell_size(_content_w: f32, _content_h: f32) -> (f32, f32) {
    (CELL_W, CELL_H)
}

pub const AXIS_PRICE_W: f32 = 64.0;
pub const AXIS_COL_H: f32 = 20.0;
pub const PAD_LEFT: f32 = 10.0;
pub const PAD_RIGHT: f32 = 20.0;
pub const PAD_TOP: f32 = 10.0;
pub const PAD_BOTTOM: f32 = 10.0;
const VOL_PANE_H: f32 = 96.0;

/// 点数图 / 量数图绘制模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PfMode {
    XO,
    VolumeNumber,
}

impl PfMode {
    pub fn from_chart_type(chart: ChartType) -> Self {
        match chart {
            ChartType::PointFigure => Self::XO,
            _ => Self::VolumeNumber,
        }
    }
}

/// 绘制点数图或量数图。
///
/// 固定格子 + 双向滚动：格子恒为 22×22，内容超出可视区域时不随窗口缩放，
/// 格子只绘制可见范围，网格线铺满整个视口（内容不足时向右 / 向下延伸）。
/// 交互分工（原应用模式）：左键拖 = 框选计数区（配合右键
/// 菜单测量上涨 / 下跌 / 清除），平移 = 滚轮 / 中键拖 / 可拖动滚动条 / 方向键，
/// Esc 清除框选与测量。
#[allow(clippy::too_many_arguments)]
pub fn draw_pf(
    ui: &mut egui::Ui,
    rect: Rect,
    result: &Arc<PointFigureResult>,
    mode: PfMode,
    pf: &mut crate::state::PfState,
    precision: u32,
    interactive: bool,
) {
    let painter_all = ui.painter_at(rect);
    painter_all.rect_filled(rect, CornerRadius::ZERO, pal::BG);

    if result.columns.is_empty() {
        draw_center_message(
            &painter_all,
            rect,
            "无有效点数列（数据不足或行情无波动）",
            pal::SUB,
        );
        return;
    }

    let cols = result.columns.len();
    let rows = result.price_rows();
    let axis_w = AXIS_PRICE_W;
    let axis_h = AXIS_COL_H;
    let axis_rect = Rect::from_min_max(rect.min, pos2(rect.min.x + axis_w, rect.max.y - axis_h));
    let col_axis_rect =
        Rect::from_min_max(pos2(rect.min.x + axis_w, rect.max.y - axis_h), rect.max);
    let view = Rect::from_min_max(
        pos2(rect.min.x + axis_w, rect.min.y),
        pos2(rect.max.x, rect.max.y - axis_h),
    );

    let pane_h = if mode == PfMode::VolumeNumber {
        VOL_PANE_H
    } else {
        0.0
    };
    let content_w = PAD_LEFT + cols as f32 * CELL_W + PAD_RIGHT;
    let grid_h = PAD_TOP + rows as f32 * CELL_H + PAD_BOTTOM;
    // 副图固定吸底（下沿贴列号轴上沿），不随内容滚动；格子区的可视与
    // 滚动范围都以其上沿为界。
    let grid_view_h = (view.height() - pane_h).max(0.0);
    let max_x = (content_w - view.width()).max(0.0);
    let max_y = (grid_h - grid_view_h).max(0.0);

    // ---- 交互：滚轮 / 中键拖平移、左键拖框选、方向键、Esc ----
    let resp = ui.allocate_rect(view, Sense::click_and_drag());
    // 选区 / 测量参数身份校验：数据或参数（格值 / 转向）变化即整体失效。
    let params_now = (pf.box_value.to_bits(), pf.reversal, pf.data_id);
    if pf.sel_params != Some(params_now) {
        pf.selection = None;
        pf.selection_ends = None;
        pf.selection_anchor = None;
        pf.measurement = None;
        pf.sel_params = Some(params_now);
    }
    let mut scroll = pf.scroll;
    if pf.scroll_to_latest {
        // 以最后一列的远端（上涨列顶端 / 下跌列底端）为“最新”锚点。
        let anchor_level = match result.columns.last().map(|c| c.direction) {
            Some(PfDirection::Down) => result
                .columns
                .last()
                .map(|c| c.start_level)
                .unwrap_or(result.max_level),
            _ => result
                .columns
                .last()
                .map(|c| c.end_level)
                .unwrap_or(result.max_level),
        };
        let last_row = (result.max_level - anchor_level).max(0) as f32;
        let target_y = (PAD_TOP + last_row * CELL_H + CELL_H * 0.5) - grid_view_h * 0.5;
        scroll = Vec2::new(max_x, target_y.clamp(0.0, max_y));
        pf.scroll_to_latest = false;
    }
    // 指针 → 网格坐标（列, level）：坐标映射的逆运算，夹紧到网格范围。
    let cell_at = |p: egui::Pos2, scroll: Vec2| -> (usize, i32) {
        let col = ((p.x - view.min.x - PAD_LEFT + scroll.x) / CELL_W)
            .floor()
            .max(0.0) as usize;
        let row = ((p.y - view.min.y - PAD_TOP + scroll.y) / CELL_H)
            .floor()
            .max(0.0) as i32;
        (
            col.min(cols.saturating_sub(1)),
            result.max_level - row.min(rows.saturating_sub(1) as i32),
        )
    };
    if interactive {
        if resp.hovered() {
            let (delta, shift) = ui.input(|i| (i.smooth_scroll_delta, i.modifiers.shift));
            if shift {
                scroll.x -= delta.y;
            } else {
                scroll.x -= delta.x;
                scroll.y -= delta.y;
            }
        }
        // 中键拖 = 平移画布（左键拖已让位给框选）。
        if resp.dragged_by(PointerButton::Middle) {
            let d = resp.drag_delta();
            scroll.x -= d.x;
            scroll.y -= d.y;
        }
        // 左键拖 = 框选（标记计数区）；量数图模式下副图区不发起。
        if let Some(p) = resp.interact_pointer_pos() {
            let pane_top = view.max.y - pane_h;
            let in_grid = pane_h <= 0.0 || p.y < pane_top;
            if resp.drag_started_by(PointerButton::Primary) && in_grid {
                pf.selection_anchor = Some(cell_at(p, scroll));
                pf.measurement = None;
            }
            if resp.dragged_by(PointerButton::Primary)
                && let Some(anchor) = pf.selection_anchor
            {
                let end = cell_at(p, scroll);
                pf.selection = Some(PfSelection::from_points(anchor, end));
                pf.selection_ends = Some((anchor, end));
                pf.measurement = None;
            }
        }
        if resp.drag_stopped_by(PointerButton::Primary) {
            // 单格选区放弃（范本：单格静默拒绝）。
            if pf.selection.is_some_and(|s| s.cell_count() <= 1) {
                pf.selection = None;
                pf.selection_ends = None;
            }
            pf.selection_anchor = None;
        }
        if !ui.ctx().egui_wants_keyboard_input() {
            let (left, right, up, down) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::ArrowLeft),
                    i.key_pressed(egui::Key::ArrowRight),
                    i.key_pressed(egui::Key::ArrowUp),
                    i.key_pressed(egui::Key::ArrowDown),
                )
            });
            if left {
                scroll.x -= CELL_W;
            }
            if right {
                scroll.x += CELL_W;
            }
            if up {
                scroll.y -= CELL_H;
            }
            if down {
                scroll.y += CELL_H;
            }
            // Esc 清除框选与测量。
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                pf.selection = None;
                pf.selection_ends = None;
                pf.selection_anchor = None;
                pf.measurement = None;
            }
        }
    }
    scroll.x = scroll.x.clamp(0.0, max_x);
    scroll.y = scroll.y.clamp(0.0, max_y);
    pf.scroll = scroll;

    // ---- 右键菜单：测量上涨 / 测量下跌 / 清除 ----
    // 未框选格子时不调用 show，直接不响应右键（Popup 逐帧驱动，停止
    // show 即关闭已弹出的菜单）。
    {
        let sel = pf.selection.filter(|s| s.cell_count() > 1);
        // 首尾标记一致性：同为放置的 X 才可测量下跌，同为 O 才可测量上涨，
        // 不一致（含空格）双双禁用。
        let (up_ok, down_ok) = sel
            .zip(pf.selection_ends)
            .map(|(_, ends)| selection_ends_match(result, ends))
            .unwrap_or((false, false));
        if let Some(sel) = sel {
            egui::Popup::context_menu(&resp).show(|ui| {
                ui.set_min_width(128.0);
                let mut close = false;
                if crate::ui::widgets::popup_menu_entry_disabled(ui, "测量上涨", false, !up_ok)
                    .clicked()
                {
                    pf.measurement = measure_selection(result, sel, pf.reversal, true);
                    close = true;
                }
                if crate::ui::widgets::popup_menu_entry_disabled(ui, "测量下跌", false, !down_ok)
                    .clicked()
                {
                    pf.measurement = measure_selection(result, sel, pf.reversal, false);
                    close = true;
                }
                ui.separator();
                if crate::ui::widgets::popup_menu_entry(ui, "清除", false).clicked() {
                    pf.selection = None;
                    pf.selection_ends = None;
                    pf.measurement = None;
                    close = true;
                }
                if close {
                    // 测量后自动滚动：目标行范围（不存在的目标钉到零价 / 顶行）垂直居中进视野。
                    if let Some(m) = pf.measurement.as_ref() {
                        let levels: Vec<i32> = m
                            .targets
                            .iter()
                            .map(|t| t.target_level.clamp(0, result.max_level))
                            .collect();
                        let hi = levels.iter().copied().max().unwrap_or(result.max_level);
                        let lo = levels.iter().copied().min().unwrap_or(result.min_level);
                        let r_hi = (result.max_level - hi) as f32;
                        let r_lo = (result.max_level - lo) as f32;
                        let ty = (PAD_TOP + (r_hi + r_lo + 1.0) * 0.5 * CELL_H - grid_view_h * 0.5)
                            .clamp(0.0, max_y);
                        pf.scroll = Vec2::new(pf.scroll.x, ty);
                    }
                    ui.close();
                }
            });
        }
    }

    // ---- 可见范围 ----
    let last_col = cols.saturating_sub(1);
    let c0 = (((scroll.x - PAD_LEFT) / CELL_W).floor().max(0.0)) as usize;
    let c1 = ((((scroll.x + view.width() - PAD_LEFT) / CELL_W)
        .ceil()
        .max(0.0)) as usize)
        .min(last_col);
    let last_row = rows.saturating_sub(1);
    let r0 = (((scroll.y - PAD_TOP) / CELL_H).floor().max(0.0)) as usize;
    let r1 = ((((scroll.y + grid_view_h - PAD_TOP) / CELL_H)
        .ceil()
        .max(0.0)) as usize)
        .min(last_row);

    let painter = ui.painter_at(view);
    // 网格属于点数图 / 量数图的固有呈现，始终绘制，且铺满整个视口：
    // 列 / 行范围不夹紧到内容边界，内容不足时网格向右 / 向下继续延伸
    // （量数图模式下纵向以副图上沿为界）。
    let grid_stroke = crate::charts::grid_chart::stroke(1.0, pal::GRID);
    let gc0 = (((scroll.x - PAD_LEFT) / CELL_W).floor().max(0.0)) as usize;
    let gc1 = (((scroll.x + view.width() - PAD_LEFT) / CELL_W)
        .ceil()
        .max(0.0)) as usize;
    for c in gc0..=gc1 {
        let x = view.min.x + PAD_LEFT + c as f32 * CELL_W - scroll.x;
        if x >= view.min.x && x <= view.max.x {
            painter.line_segment([pos2(x, view.min.y), pos2(x, view.max.y)], grid_stroke);
        }
    }
    let gr0 = (((scroll.y - PAD_TOP) / CELL_H).floor().max(0.0)) as usize;
    let gr1 = (((scroll.y + grid_view_h - PAD_TOP) / CELL_H)
        .ceil()
        .max(0.0)) as usize;
    // 横向网格线只画到格子区下沿（量数图模式下即副图上沿）：ceil 行数
    // 会带出一条残格横线落进副图区，看起来像多画了一行。
    let grid_bottom = view.max.y - pane_h;
    for r in gr0..=gr1 {
        let y = view.min.y + PAD_TOP + r as f32 * CELL_H - scroll.y;
        if y >= view.min.y && y <= grid_bottom {
            painter.line_segment([pos2(view.min.x, y), pos2(view.max.x, y)], grid_stroke);
        }
    }
    let grid_rect = Rect::from_min_max(view.min, pos2(view.max.x, grid_bottom.max(view.min.y)));
    let grid_painter = ui.painter_at(grid_rect);

    // ---- 价格格（X / O / 量数；按每格创建方向呈现）----
    for c in c0..=c1 {
        let col = &result.columns[c];
        let x = view.min.x + PAD_LEFT + c as f32 * CELL_W - scroll.x;
        for r in r0..=r1 {
            let level = result.max_level - r as i32;
            let Some(cell_dir) = col.cell_dirs.get(&level) else {
                continue;
            };
            let y = view.min.y + PAD_TOP + r as f32 * CELL_H - scroll.y;
            let cell = Rect::from_min_size(pos2(x, y), Vec2::new(CELL_W, CELL_H));
            match mode {
                PfMode::XO => draw_xo_cell(&grid_painter, cell, *cell_dir),
                PfMode::VolumeNumber => {
                    let vn = volume_number(col, level, result.max_cell_volume);
                    let color = if vn == 0 {
                        pal::FAINT
                    } else {
                        cell_dir.color()
                    };
                    grid_painter.text(
                        cell.center(),
                        Align2::CENTER_CENTER,
                        format!("{vn:02}"),
                        FontId::monospace(11.0),
                        color,
                    );
                }
            }
        }
    }

    // ---- 框选高亮（拖拽中实时 / 松手后保留；X / O / 量数透出）----
    if let Some(sel) = pf.selection {
        let x0 = view.min.x + PAD_LEFT + sel.col0 as f32 * CELL_W - scroll.x;
        let x1 = view.min.x + PAD_LEFT + (sel.col1 + 1) as f32 * CELL_W - scroll.x;
        let y0 = view.min.y + PAD_TOP + (result.max_level - sel.level1) as f32 * CELL_H - scroll.y;
        let y1 =
            view.min.y + PAD_TOP + (result.max_level - sel.level0 + 1) as f32 * CELL_H - scroll.y;
        let rect = Rect::from_min_max(pos2(x0.min(x1), y0.min(y1)), pos2(x0.max(x1), y0.max(y1)));
        grid_painter.rect_filled(
            rect,
            CornerRadius::same(2),
            pal::ACCENT.gamma_multiply(0.13),
        );
        grid_painter.rect_stroke(
            rect,
            CornerRadius::same(2),
            crate::charts::grid_chart::stroke(1.0, pal::ACCENT),
            egui::StrokeKind::Middle,
        );
    }

    // 目标行是否可达（测量叠加判定）：可达行 = 视口内的完整格子行
    // （与价格轴标签同一判定）——内容不足一屏时含内容下方的延伸行
    // （滚动恒为 0，范围固定），量数图模式下以副图上沿为界；内容满屏时
    // 只有内容行（滚动到不了延伸区）。高于最高行、低于最低可达行 → 越界；
    // 目标价为负是另一类错误（行不存在且价格非法）。
    // 注意不能用含残格的 ceil 行数（gr1）：残格行画不出线与标签，
    // 若视为可达会出现“既不绘制也不报越界”的静默区。
    let row_max = if max_y > 0.0 {
        rows.saturating_sub(1)
    } else {
        (((grid_view_h - PAD_TOP) / CELL_H).floor() as usize).saturating_sub(1)
    };
    let target_no_row = |level: i32| {
        let row = result.max_level - level; // 行号：0 = 最高行
        level < 0 || row < 0 || row > row_max as i32
    };

    // ---- 测量目标位叠加（目标行虚线；价格标签在轴刻度之后绘制避免重叠；
    //      行不可达的目标不画线与标签，以画布正中的横幅提示）----
    if let Some(m) = pf.measurement.as_ref() {
        let color = m.direction.color();
        for t in &m.targets {
            if target_no_row(t.target_level) {
                continue; // 目标行不可达，不落线
            }
            let y = view.min.y
                + PAD_TOP
                + (result.max_level - t.target_level) as f32 * CELL_H
                + CELL_H * 0.5
                - scroll.y;
            // 副图开启时不落入副图区（行在内容内但当前滚动位置被副图遮住）。
            if pane_h > 0.0 && y > view.max.y - pane_h {
                continue;
            }
            crate::charts::grid_chart::dashed_hline(&painter, view.min.x, view.max.x, y, color);
        }
        // 提示横幅（画布正中）：负价错误优先；越界按上涨小→大、下跌大→小排列。
        let rise = m.direction == PfDirection::Up;
        let negative = m.targets.iter().any(|t| t.target_level < 0);
        let mut out_prices: Vec<f64> = m
            .targets
            .iter()
            .filter(|t| target_no_row(t.target_level) && t.target_level >= 0)
            .map(|t| t.price)
            .collect();
        if negative {
            let galley = painter_all.layout_no_wrap(
                "错误：出现负价格".to_owned(),
                FontId::proportional(11.0),
                pal::UP,
            );
            let banner =
                Rect::from_center_size(view.center(), galley.size() + Vec2::new(24.0, 14.0));
            painter_all.rect_filled(
                banner,
                CornerRadius::same(3),
                Color32::from_rgba_unmultiplied(0x3a, 0x14, 0x14, 230),
            );
            painter_all.rect_stroke(
                banner,
                CornerRadius::same(3),
                crate::charts::grid_chart::stroke(1.0, pal::UP),
                egui::StrokeKind::Middle,
            );
            painter_all.galley(
                pos2(banner.min.x + 12.0, banner.min.y + 7.0),
                galley,
                pal::UP,
            );
        } else if !out_prices.is_empty() {
            out_prices.sort_by(|a, b| a.total_cmp(b));
            if !rise {
                out_prices.reverse();
            }
            let text = format!(
                "目标越界：{}",
                out_prices
                    .iter()
                    .map(|p| fmt_price(*p, precision))
                    .collect::<Vec<_>>()
                    .join(" ~ ")
            );
            let galley = painter_all.layout_no_wrap(text, FontId::proportional(11.0), pal::WARN);
            let banner =
                Rect::from_center_size(view.center(), galley.size() + Vec2::new(24.0, 14.0));
            painter_all.rect_filled(
                banner,
                CornerRadius::same(3),
                Color32::from_rgba_unmultiplied(0x3a, 0x2c, 0x10, 230),
            );
            painter_all.rect_stroke(
                banner,
                CornerRadius::same(3),
                crate::charts::grid_chart::stroke(1.0, pal::WARN),
                egui::StrokeKind::Middle,
            );
            painter_all.galley(
                pos2(banner.min.x + 12.0, banner.min.y + 7.0),
                galley,
                pal::WARN,
            );
        }
    }

    // ---- 量数图列成交量副图（固定吸底：下沿贴列号轴上沿）----
    if pane_h > 0.0 {
        let pane_top = view.max.y - pane_h;
        painter.line_segment(
            [pos2(view.min.x, pane_top), pos2(view.max.x, pane_top)],
            crate::charts::grid_chart::stroke(1.0, pal::BORDER),
        );
        painter.text(
            pos2(view.min.x + 8.0, pane_top + 6.0),
            Align2::LEFT_TOP,
            "列成交量",
            FontId::proportional(10.0),
            pal::FAINT,
        );
        let baseline = pane_top + pane_h - 8.0;
        let bar_area = (pane_h - 26.0).max(4.0);
        for c in c0..=c1 {
            let col = &result.columns[c];
            if col.volume <= 0.0 || result.max_column_volume <= 0.0 {
                continue;
            }
            let h = ((col.volume / result.max_column_volume) * bar_area as f64).max(1.0) as f32;
            let x = view.min.x + PAD_LEFT + c as f32 * CELL_W - scroll.x + 6.0;
            let bar = Rect::from_min_size(pos2(x, baseline - h), Vec2::new(CELL_W - 12.0, h));
            painter.rect_filled(
                bar,
                CornerRadius::same(1),
                col.direction.color().gamma_multiply(0.8),
            );
        }
        painter.line_segment(
            [pos2(view.min.x, baseline), pos2(view.max.x, baseline)],
            crate::charts::grid_chart::stroke(1.0, pal::BORDER2),
        );
    }

    // ---- 价格轴（左）与列号（下）：随网格铺满整个视口（副图开启时
    //      价格标签只标到副图上沿的完整格子）----
    for r in gr0..=gr1 {
        let level = result.max_level - r as i32;
        if level < 0 {
            continue; // 网格延伸越过零价无意义
        }
        let y = view.min.y + PAD_TOP + r as f32 * CELL_H + CELL_H * 0.5 - scroll.y;
        if y < axis_rect.min.y + 4.0 || y > axis_rect.max.y - 4.0 {
            continue;
        }
        // 完整格子判定：格子下沿不得越过副图上沿。
        if pane_h > 0.0 && y + CELL_H * 0.5 > view.max.y - pane_h + 0.5 {
            continue;
        }
        painter_all.text(
            pos2(axis_rect.max.x - 6.0, y),
            Align2::RIGHT_CENTER,
            fmt_price(level_price(level, result.box_value), precision),
            FontId::monospace(9.5),
            pal::FAINT,
        );
    }
    for c in gc0..=gc1 {
        let x = view.min.x + PAD_LEFT + c as f32 * CELL_W + CELL_W * 0.5 - scroll.x;
        painter_all.text(
            pos2(x, col_axis_rect.center().y),
            Align2::CENTER_CENTER,
            format!("{}", c + 1),
            FontId::monospace(9.5),
            pal::FAINT,
        );
    }

    // ---- 测量目标价标签（十字光标同款实底牌，盖住同行的轴刻度文字）----
    if let Some(m) = pf.measurement.as_ref() {
        let color = m.direction.color();
        for t in &m.targets {
            // 行不存在的目标不落标签（由画布正中越界横幅统一提示）。
            if target_no_row(t.target_level) {
                continue;
            }
            let y = view.min.y
                + PAD_TOP
                + (result.max_level - t.target_level) as f32 * CELL_H
                + CELL_H * 0.5
                - scroll.y;
            if y < axis_rect.min.y + 8.0 || y > axis_rect.max.y - 8.0 {
                continue;
            }
            // 副图开启时标签同样只到副图上沿的完整格子。
            if pane_h > 0.0 && y + CELL_H * 0.5 > view.max.y - pane_h + 0.5 {
                continue;
            }
            let label = fmt_price(t.price, precision);
            let galley = painter_all.layout_no_wrap(label, FontId::monospace(9.5), color);
            let tag_w = galley.size().x + 10.0;
            let tag_x = axis_rect.max.x - 4.0 - tag_w;
            let tag = Rect::from_min_size(
                pos2(tag_x, y - 8.5),
                Vec2::new(tag_w, 17.0).min(Vec2::new(axis_rect.width() - 2.0, 17.0)),
            );
            painter_all.rect_filled(
                tag,
                CornerRadius::same(2),
                Color32::from_rgba_unmultiplied(0x11, 0x1b, 0x23, 242),
            );
            painter_all.rect_stroke(
                tag,
                CornerRadius::same(2),
                crate::charts::grid_chart::stroke(1.0, color),
                egui::StrokeKind::Middle,
            );
            painter_all.galley(
                pos2(tag.max.x - 5.0 - galley.size().x, y - galley.size().y * 0.5),
                galley,
                color,
            );
        }
    }

    // ---- 分隔线 ----
    painter_all.line_segment(
        [
            pos2(view.min.x - 0.5, rect.min.y),
            pos2(view.min.x - 0.5, rect.max.y),
        ],
        crate::charts::grid_chart::stroke(1.0, pal::BORDER),
    );
    painter_all.line_segment(
        [
            pos2(view.min.x, col_axis_rect.min.y - 0.5),
            pos2(view.max.x, col_axis_rect.min.y - 0.5),
        ],
        crate::charts::grid_chart::stroke(1.0, pal::BORDER),
    );

    // ---- 滚动条（可拖动 thumb / 点击轨道跳转）----
    let hit = crate::charts::grid_chart::SCROLLBAR_HIT;
    if max_x > 0.0 {
        let track = Rect::from_min_max(
            pos2(view.min.x, view.max.y - hit),
            pos2(view.max.x, view.max.y),
        );
        pf.scroll.x = crate::charts::grid_chart::draw_scrollbar(
            ui,
            ui.scope_id().with("pf_hsb"),
            track,
            pf.scroll.x,
            max_x,
            content_w,
            false,
        );
    }
    if max_y > 0.0 {
        let track = Rect::from_min_max(
            pos2(view.max.x - hit, view.min.y),
            pos2(view.max.x, view.max.y),
        );
        pf.scroll.y = crate::charts::grid_chart::draw_scrollbar(
            ui,
            ui.scope_id().with("pf_vsb"),
            track,
            pf.scroll.y,
            max_y,
            grid_h,
            true,
        );
    }

    // ---- 行数上限提示 ----
    if rows > MAX_PRICE_ROWS {
        let banner = Rect::from_center_size(
            pos2(view.center().x, view.min.y + 26.0),
            Vec2::new(360.0, 26.0),
        );
        painter_all.rect_filled(
            banner,
            CornerRadius::same(3),
            Color32::from_rgba_unmultiplied(0x3a, 0x2c, 0x10, 230),
        );
        painter_all.rect_stroke(
            banner,
            CornerRadius::same(3),
            crate::charts::grid_chart::stroke(1.0, pal::WARN),
            egui::StrokeKind::Middle,
        );
        painter_all.text(
            banner.center(),
            Align2::CENTER_CENTER,
            format!("箱格值过小，请增大箱格值（{rows} 行 > {MAX_PRICE_ROWS}）"),
            FontId::proportional(11.0),
            pal::WARN,
        );
    }
}

fn draw_xo_cell(painter: &egui::Painter, cell: Rect, direction: PfDirection) {
    let color = direction.color();
    match direction {
        PfDirection::Up => {
            let m = 6.0;
            let a = pos2(cell.min.x + m, cell.min.y + m);
            let b = pos2(cell.max.x - m, cell.max.y - m);
            let c = pos2(cell.min.x + m, cell.max.y - m);
            let d = pos2(cell.max.x - m, cell.min.y + m);
            let stroke = crate::charts::grid_chart::stroke(2.0, color);
            painter.line_segment([a, b], stroke);
            painter.line_segment([c, d], stroke);
        }
        PfDirection::Down => {
            let radius = (CELL_W.min(CELL_H)) * 0.5 - 6.0;
            painter.circle_stroke(
                cell.center(),
                radius,
                crate::charts::grid_chart::stroke(2.0, color),
            );
        }
    }
}

fn draw_center_message(painter: &egui::Painter, rect: Rect, text: &str, color: Color32) {
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(13.0),
        color,
    );
}

// ===========================================================================
// 测试
// ===========================================================================

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn candle(time: i64, open: f64, high: f64, low: f64, close: f64, volume: f64) -> Candle {
        Candle {
            time,
            open,
            high,
            low,
            close,
            volume: Some(volume),
        }
    }

    const BOX: PointFigureParams = PointFigureParams {
        box_value: 1.0,
        reversal: 3,
    };

    const BOX_R1: PointFigureParams = PointFigureParams {
        box_value: 1.0,
        reversal: 1,
    };

    /// 场景 A（格值 1、转向 3，逐 bar 手工推演）：
    /// bar0 种子 LP=12（h=12.3）；l=9.4 未触发（需 ≤9）。
    /// bar1 上扩 13..15——扩展入口触发后本 bar 不测转向（l=12.2 ≤ 15-3 本可触发）。
    /// bar2 上扩 16..18。
    /// bar3 l=14.9 ≤ 18-3 → 反转下行 17..15；转向首格 17 已存在 → 另起新列。
    /// bar4 下扩 14（l=13.2 ≤ 14），桶量冲入行 15。
    /// bar5 h=17.1 ≥ 14+3 → 反转上行 15..17；转向首格 15 已存在 → 另起新列。
    fn scenario_a() -> Vec<Candle> {
        vec![
            candle(0, 10.2, 12.3, 9.4, 11.6, 100.0),
            candle(1, 11.6, 15.3, 12.2, 14.0, 150.0),
            candle(2, 14.0, 18.4, 13.1, 17.0, 180.0),
            candle(3, 15.0, 15.0, 14.9, 14.9, 120.0),
            candle(4, 14.0, 14.5, 13.2, 13.5, 90.0),
            candle(5, 14.0, 17.1, 14.0, 17.0, 200.0),
        ]
    }

    /// 场景 B（格值 1、转向 1）：bar0 种子 LP=12 后同 bar 反转下行 11..8；
    /// 转向首格 11 不在种子列（仅行 12）→ 原列继续，形成混合方向列。
    fn scenario_b() -> Vec<Candle> {
        vec![
            candle(0, 10.0, 12.3, 8.4, 9.0, 100.0),
            candle(1, 9.0, 12.3, 8.4, 12.0, 50.0),
        ]
    }

    /// 黄金基线：上证指数 2025-10-17 ~ 2025-11-21 共 24 根日 bar（真数据快照，
    /// 与范本 tests/test_chart_logic.py T1/T2/T3 同源），格值 49、转向 1。
    const GOLDEN_CSV: &str = "\
2025-10-17,3912.04,3921.065,3835.365,3839.755,61756301800
2025-10-20,3865.552,3877.722,3850.367,3863.893,54926171200
2025-10-21,3870.749,3919.318,3868.145,3916.332,59941571300
2025-10-22,3896.074,3918.592,3893.325,3913.758,54311734400
2025-10-23,3904.159,3926.217,3877.529,3922.41,56518926400
2025-10-24,3929.115,3950.312,3928.96,3950.312,56785844300
2025-10-27,3969.22,3999.067,3963.102,3996.945,63758954500
2025-10-28,3986.891,4010.728,3976.833,3988.224,57735768400
2025-10-29,3990.266,4016.331,3986.941,4016.331,61291746600
2025-10-30,4007.821,4025.705,3984.828,3986.901,66848560900
2025-10-31,3985.064,3986.743,3951.731,3954.79,67561540600
2025-11-03,3954.078,3977.305,3937.022,3976.521,64124594500
2025-11-04,3973.458,3985.882,3938.52,3960.186,61549379200
2025-11-05,3922.584,3979.754,3922.584,3969.248,61499161800
2025-11-06,3973.349,4008.799,3973.349,4007.76,62736754700
2025-11-07,3994.317,4012.005,3993.691,3997.556,59650703400
2025-11-10,4001.794,4018.696,3990.836,4018.597,63404999300
2025-11-11,4023.877,4024.939,3991.516,4002.758,58199492100
2025-11-12,3996.565,4020.378,3980.676,4000.14,58619322800
2025-11-13,3996.514,4030.398,3994.771,4029.501,61303106100
2025-11-14,4007.126,4034.079,3990.307,3990.492,62201711800
2025-11-17,3988.556,3992.404,3958.948,3972.035,59201795000
2025-11-18,3962.444,3966.885,3926.589,3939.813,59441104600
2025-11-21,3896.665,3912.006,3834.749,3834.891,63164625100";

    fn parse_bars(csv: &str) -> Vec<Candle> {
        csv.lines()
            .filter_map(|ln| {
                let p: Vec<&str> = ln.split(',').map(str::trim).collect();
                if p.len() < 6 {
                    return None;
                }
                let f: Vec<f64> = p[1..6].iter().filter_map(|s| s.parse().ok()).collect();
                if f.len() < 5 {
                    return None;
                }
                Some(Candle {
                    time: 0,
                    open: f[0],
                    high: f[1],
                    low: f[2],
                    close: f[3],
                    volume: Some(f[4]),
                })
            })
            .collect()
    }

    fn span_volume(bars: &[Candle], start: usize, end: usize) -> f64 {
        bars[start..=end]
            .iter()
            .map(|b| b.volume.unwrap_or(0.0))
            .sum()
    }

    const AUTO: PointFigureParams = PointFigureParams {
        box_value: 0.0,
        reversal: 3,
    };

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
    fn column_records_creator_bar_time_and_index() {
        let result = compute_point_figure(&scenario_a(), BOX, 2).expect("计算成功");
        assert_eq!(result.columns[1].start_bar, 3);
        assert!(result.columns[1].time.contains(":"));
    }

    #[test]
    fn auto_box_value_uses_atr100_with_error_rounding() {
        // 场景 A（6 根）TR = 2.9/3.7/5.3/2.1/1.7/3.6，ATR = 19.3/6 ≈ 3.2167；
        // 2×ATR×2% ≈ 0.1287 → 1 位小数 → 格值 3.2（周期不足 100 时取全长）。
        let candles = scenario_a();
        assert!((atr_value(&candles, 100).unwrap() - 19.3 / 6.0).abs() < 1e-9);
        assert!((atr_value(&candles, 3).unwrap() - 7.4 / 3.0).abs() < 1e-9);
        let result = compute_point_figure(&candles, AUTO, 2).expect("计算成功");
        assert!(result.box_was_auto);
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
        assert!(!result.box_was_auto);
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
            time: String::new(),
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
        assert!(result.box_was_auto);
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

    #[test]
    fn fixed_cell_size_ignores_content_dimensions() {
        assert_eq!(cell_size(0.0, 0.0), (22.0, 22.0));
        assert_eq!(cell_size(10000.0, 8000.0), (22.0, 22.0));
        assert_eq!(cell_size(120.0, 90.0), (22.0, 22.0));
    }

    // ---- 测量（范本 tests/test_chart_logic.py T5/T6/T7 真值的 level 坐标版）----

    /// 构造一列测试柱：levels 为放置格行号。
    fn cell_col(levels: &[i32]) -> PointFigureColumn {
        let mut col = PointFigureColumn {
            direction: PfDirection::Up,
            start_level: levels[0],
            end_level: levels[0],
            time: String::new(),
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
    fn grid(columns: Vec<PointFigureColumn>) -> PointFigureResult {
        PointFigureResult {
            columns,
            box_value: 70.0,
            box_was_auto: false,
            reversal: 1,
            min_level: 59,
            max_level: 122,
            max_cell_volume: 0.0,
            max_column_volume: 0.0,
        }
    }

    /// 填充列（不影响扫描：扫描只看最右有效列）。
    fn filler(n: usize) -> Vec<PointFigureColumn> {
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
        let m = measure_selection(&result, sel, 3, false).expect("测量成功");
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
        let m = measure_selection(&result, sel, 3, false).expect("测量成功");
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
        let m = measure_selection(&result, sel, 3, true).expect("测量成功");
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
        assert!(measure_selection(&result, one, 3, false).is_none());
        // 多格但全为未放置格（列 0~1 的 level80 无格子）→ None。
        let empty = PfSelection {
            col0: 0,
            col1: 1,
            level0: 80,
            level1: 81,
        };
        assert!(measure_selection(&result, empty, 3, false).is_none());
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
        let m = measure_selection(&result, sel, 3, false).expect("测量成功");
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
        let m = measure_selection(&result, sel, 30, false).expect("测量成功");
        assert_eq!(m.targets[0].target_level, -21);
        assert!(m.out_of_range);
        // 常规转向下目标 60 / 62 ≥ 0 → 不越界。
        let m2 = measure_selection(&result, sel, 3, false).expect("测量成功");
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

        let m = measure_selection(&result, sel, 3, true).expect("测量成功");
        assert!(m.out_of_range);
        assert_eq!(m.targets.len(), 1);
        assert!(
            m.targets[0].target_level > result.max_level,
            "溢出目标按不存在的行记录：{}",
            m.targets[0].target_level
        );

        // 未溢出的近顶投射保持真实行号：目标 = (i32::MAX − 4) + 3，高于最高行同样越界。
        let m = measure_selection(&result, sel, 1, true).expect("测量成功");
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

        let m = measure_selection(&result, sel, u32::MAX, false).expect("测量成功");
        assert_eq!(m.d, u32::MAX);
        assert!(m.out_of_range);
        assert_eq!(m.targets.len(), 2);
        assert!(
            m.targets.iter().all(|t| t.target_level < 0),
            "下跌溢出目标按零价之下的行记录：{:?}",
            m.targets
        );
    }

    #[test]
    fn volume_cells_and_selection_are_clipped_above_volume_pane() {
        let levels: Vec<i32> = (0..30).collect();
        let mut column = cell_col(&levels);
        column.volume = 1.0;
        for level in levels {
            column.volume_by_level.insert(level, 1.0);
        }
        let result = Arc::new(PointFigureResult {
            columns: vec![column],
            box_value: 1.0,
            box_was_auto: false,
            reversal: 1,
            min_level: 0,
            max_level: 29,
            max_cell_volume: 1.0,
            max_column_volume: 1.0,
        });
        let rect = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 500.0));
        let pane_top = rect.max.y - AXIS_COL_H - VOL_PANE_H;
        let mut pf = crate::state::PfState {
            box_value: 1.0,
            data_id: Some(1),
            scroll_to_latest: false,
            selection: Some(PfSelection {
                col0: 0,
                col1: 0,
                level0: 0,
                level1: 29,
            }),
            ..Default::default()
        };
        pf.sel_params = Some((pf.box_value.to_bits(), pf.reversal, pf.data_id));

        for (case, scroll_y) in [0.0, 11.0, 10_000.0].into_iter().enumerate() {
            let ctx = egui::Context::default();
            crate::theme::apply(&ctx);
            pf.scroll = Vec2::new(0.0, scroll_y);
            pf.scroll_to_latest = false;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(rect),
                    ..Default::default()
                },
                |ui| {
                    draw_pf(ui, rect, &result, PfMode::VolumeNumber, &mut pf, 2, false);
                },
            );
            let labels: Vec<(f32, f32)> = output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == "99" => Some((
                        text.pos.y + text.galley.size().y * 0.5,
                        clipped.clip_rect.max.y,
                    )),
                    _ => None,
                })
                .collect();
            assert!(!labels.is_empty(), "case {case} 应有可见量数");
            if case == 0 {
                assert!(
                    labels.iter().any(|(center_y, _)| *center_y > pane_top),
                    "测试必须构造出旧实现会画进副图的文字中心"
                );
            }
            assert!(
                labels
                    .iter()
                    .all(|(_, clip_bottom)| *clip_bottom <= pane_top + 0.01),
                "case {case} 的量数裁剪下沿进入副图"
            );
            assert!(output.shapes.iter().all(|clipped| {
                !matches!(
                    &clipped.shape,
                    egui::Shape::Rect(rect_shape)
                        if rect_shape.fill == pal::ACCENT.gamma_multiply(0.13)
                            && clipped.clip_rect.max.y > pane_top + 0.01
                )
            }));
            output.textures_delta.clear();
        }
    }

    /// 混合方向格列：逐格按 (level, dir) 放置（首尾一致性测试用）。
    fn cell_col_dirs(cells: &[(i32, PfDirection)]) -> PointFigureColumn {
        let mut col = PointFigureColumn {
            direction: PfDirection::Up,
            start_level: cells[0].0,
            end_level: cells[0].0,
            time: String::new(),
            start_bar: 0,
            cell_dirs: HashMap::new(),
            volume_by_level: HashMap::new(),
            volume: 0.0,
        };
        for &(l, d) in cells {
            col.cell_dirs.insert(l, d);
            col.start_level = col.start_level.min(l);
            col.end_level = col.end_level.max(l);
        }
        col
    }

    #[test]
    fn selection_ends_match_gates_measure_directions() {
        // 首尾同为 X（上涨）→ 测量下跌可用、测量上涨禁用。
        let mut cols = filler(2);
        cols.push(cell_col_dirs(&[(71, PfDirection::Up)]));
        cols.push(cell_col_dirs(&[(71, PfDirection::Up)]));
        let result = grid(cols);
        assert_eq!(
            selection_ends_match(&result, ((2, 71), (3, 71))),
            (false, true)
        );

        // 首尾同为 O（下跌）→ 测量上涨可用、测量下跌禁用。
        let mut cols = filler(2);
        cols.push(cell_col_dirs(&[(71, PfDirection::Down)]));
        cols.push(cell_col_dirs(&[(71, PfDirection::Down)]));
        let result = grid(cols);
        assert_eq!(
            selection_ends_match(&result, ((2, 71), (3, 71))),
            (true, false)
        );

        // 首尾标记不一致（X 与 O）→ 双双禁用。
        let mut cols = filler(2);
        cols.push(cell_col_dirs(&[(71, PfDirection::Up)]));
        cols.push(cell_col_dirs(&[(71, PfDirection::Down)]));
        let result = grid(cols);
        assert_eq!(
            selection_ends_match(&result, ((2, 71), (3, 71))),
            (false, false)
        );

        // 终点落在未放置的空格（level70 无格子）→ 双双禁用。
        let mut cols = filler(2);
        cols.push(cell_col_dirs(&[(71, PfDirection::Up)]));
        cols.push(cell_col_dirs(&[(71, PfDirection::Up)]));
        let result = grid(cols);
        assert_eq!(
            selection_ends_match(&result, ((2, 71), (3, 70))),
            (false, false)
        );

        // 同列混合方向（同行重复放格保留先到方向）：首 X 尾 O → 双双禁用。
        let mut cols = filler(1);
        cols.push(cell_col_dirs(&[
            (71, PfDirection::Up),
            (70, PfDirection::Down),
        ]));
        let result = grid(cols);
        assert_eq!(
            selection_ends_match(&result, ((1, 71), (1, 70))),
            (false, false)
        );
    }
}
