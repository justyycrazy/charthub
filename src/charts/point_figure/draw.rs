//! 点数图 / 量数图的固定格子绘制。

use std::sync::Arc;

use egui::{Align2, Color32, CornerRadius, FontId, PointerButton, Rect, Sense, Vec2, pos2};

use crate::charts::grid_chart::{Axis, Interaction};
use crate::model::market::{ChartType, fmt_price};
use crate::theme::palette as pal;
use crate::ui::widgets::MenuEntry;

use super::measure::{PfSelection, measure_selection, selection_ends_match};
use super::{MAX_PRICE_ROWS, PfDirection, PointFigureResult, level_price, volume_number};

// ===========================================================================
// 固定格子绘制
// ===========================================================================

/// 固定格子尺寸（egui 逻辑单位），界面标注为 22 × 22 PX。
/// 格子尺寸与内容尺寸无关，绘制路径直接使用这两个常量。
pub(super) const CELL_W: f32 = 22.0;
pub(super) const CELL_H: f32 = 22.0;

pub(super) const AXIS_PRICE_W: f32 = 64.0;
pub(super) const AXIS_COL_H: f32 = 20.0;
pub(super) const PAD_LEFT: f32 = 10.0;
pub(super) const PAD_RIGHT: f32 = 20.0;
pub(super) const PAD_TOP: f32 = 10.0;
pub(super) const PAD_BOTTOM: f32 = 10.0;
pub(super) const VOL_PANE_H: f32 = 96.0;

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
/// Esc 清除框选与测量。`interaction` 为 [`Interaction::Disabled`] 时只读。
pub fn draw_pf(
    ui: &mut egui::Ui,
    rect: Rect,
    result: &Arc<PointFigureResult>,
    mode: PfMode,
    pf: &mut crate::state::PfState,
    precision: u32,
    interaction: Interaction,
) {
    let interactive = interaction.is_enabled();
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
            let entry = |allowed| {
                if allowed {
                    MenuEntry::Normal
                } else {
                    MenuEntry::Disabled
                }
            };
            egui::Popup::context_menu(&resp).show(|ui| {
                ui.set_min_width(128.0);
                let mut close = false;
                if crate::ui::widgets::popup_menu_entry(ui, "测量上涨", entry(up_ok)).clicked()
                {
                    pf.measurement = measure_selection(result, sel, pf.reversal, PfDirection::Up);
                    close = true;
                }
                if crate::ui::widgets::popup_menu_entry(ui, "测量下跌", entry(down_ok)).clicked()
                {
                    pf.measurement = measure_selection(result, sel, pf.reversal, PfDirection::Down);
                    close = true;
                }
                ui.separator();
                if crate::ui::widgets::popup_menu_entry(ui, "清除", MenuEntry::Normal).clicked() {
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
            Axis::Horizontal,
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
            Axis::Vertical,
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
