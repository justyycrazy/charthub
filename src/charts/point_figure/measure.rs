//! 框选测量：范本 `wyckoff_chart.measure` 的移植（level 坐标：越大价格越高）。

use super::{PfDirection, PointFigureResult, level_price};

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
    direction: PfDirection,
) -> Option<PfMeasurement> {
    let rise = direction == PfDirection::Up;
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
        direction,
        span_cols: right - left + 1,
        d,
        targets,
        out_of_range,
    })
}
