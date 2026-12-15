//! 点数图 / 量数图：共用点数列算法、固定格子绘制与量数换算。
//! `Pf` 是 Point Figure 的缩写。
//!
//! 点数列算法以 `wyckoff-chart-core/wyckoff_chart.py::build_columns` 为范本移植
//! （原应用逆向算法，经 24 根真数据基线 T1/T2/T3 验证）：LP 逐格状态机 +
//! 尖端桶量分配，点数图（XO）与量数图（量数）共享同一骨架。
//! 视图状态在 [`view`]，框选测量在 [`measure`]，固定格子绘制在 [`draw`]。

mod draw;
mod measure;
mod view;

use std::collections::{HashMap, VecDeque};

use egui::Color32;
use thiserror::Error;

use crate::model::market::Candle;
use crate::theme::palette as pal;

// 对外路径保持 `crate::charts::point_figure::X` 不变。
pub use draw::{PfMode, draw_pf};
pub use measure::{PfMeasurement, PfSelection};
pub use view::{PfKey, PfSelParams, PfState};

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
    // 箱格值为 0 表示自动计算；其余必须是正的有限数值。
    let box_value = if params.box_value == 0.0 {
        auto_box_value(candles, precision)?
    } else {
        params.box_value
    };
    if !(box_value > 0.0 && box_value.is_finite()) {
        return Err(PfError::InvalidBox(box_value));
    }
    let rev = i32::try_from(params.reversal.max(1))
        .map_err(|_| PfError::InvalidReversal(params.reversal))?;

    // 种子：LP 行 = floor(首bar最高价/格值)；种子行放一颗种子格。
    // 当前列是局部变量，列关闭时才 push 进 columns，不需要反复取末列。
    let first = &candles[0];
    let mut lp_row = checked_price_level(first.high, box_value)?;
    let mut trend = PfDirection::Up;
    let seed_row = lp_row;
    let mut columns: Vec<PointFigureColumn> = Vec::new();
    let mut current = PointFigureColumn {
        direction: PfDirection::Up,
        start_level: seed_row,
        end_level: seed_row,
        start_bar: 0,
        cell_dirs: HashMap::from([(seed_row, PfDirection::Up)]),
        volume_by_level: HashMap::new(),
        volume: 0.0,
    };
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
            *current.volume_by_level.entry(tip_row).or_insert(0.0) += bucket;
            bucket = 0.0;
            let (first_row, _, first_flip) = made[0];
            if first_flip && current.cell_dirs.contains_key(&first_row) {
                // 列关闭，方向 = 结束时趋势；转向 bar 归新列。
                current.direction = trend_in;
                let next = PointFigureColumn {
                    direction: trend_in,
                    start_level: first_row,
                    end_level: first_row,
                    start_bar: i,
                    cell_dirs: HashMap::new(),
                    volume_by_level: HashMap::new(),
                    volume: 0.0,
                };
                columns.push(std::mem::replace(&mut current, next));
            }
            for (row, dir, _) in made {
                if current.cell_dirs.contains_key(&row) {
                    continue; // 去重，保留先到方向
                }
                current.cell_dirs.insert(row, dir);
                current.start_level = current.start_level.min(row);
                current.end_level = current.end_level.max(row);
                tip_row = row;
            }
        }
        bucket += bar.volume.unwrap_or(0.0);
    }

    // 收尾：末列方向 = 最终趋势，冲刷余量入当前尖端桶。
    current.direction = trend;
    *current.volume_by_level.entry(tip_row).or_insert(0.0) += bucket;
    columns.push(current);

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

#[cfg(test)]
mod tests;
