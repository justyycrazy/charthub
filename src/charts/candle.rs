//! K 线图：egui Painter 自绘 OHLC、成交量副图、坐标轴、十字光标、
//! 最新价标记与键盘浏览。

use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontId, PointerButton, Rect, Sense, Vec2};

use crate::charts::grid_chart::{
    clamp_label_x, dashed_hline, dashed_vline, draw_tooltip, nice_step, TooltipLine,
};
use crate::model::market::{fmt_price, fmt_ts, fmt_volume, Candle, IntervalId};
use crate::theme::palette as pal;

const AXIS_W: f32 = 64.0;
const TIME_H: f32 = 22.0;
const VOL_SHARE: f32 = 0.24;
/// 固定柱宽（逻辑像素），全部数据按此宽度渲染，超出窗口部分拖动浏览。
const BAR_W: f32 = 12.0;

// ---------------------------------------------------------------------------
// 绘制
// ---------------------------------------------------------------------------

fn time_label_pattern(interval: IntervalId) -> &'static str {
    match interval {
        IntervalId::M5
        | IntervalId::M15
        | IntervalId::M30
        | IntervalId::M60
        | IntervalId::M120
        | IntervalId::M240 => "%m-%d %H:%M",
        IntervalId::D1 | IntervalId::W1 | IntervalId::Custom => "%Y-%m-%d",
        IntervalId::MO1 => "%Y-%m",
    }
}

fn tooltip_time_pattern(interval: IntervalId) -> &'static str {
    match interval {
        IntervalId::M5
        | IntervalId::M15
        | IntervalId::M30
        | IntervalId::M60
        | IntervalId::M120
        | IntervalId::M240 => "%Y-%m-%d %H:%M",
        _ => "%Y-%m-%d",
    }
}

/// 绘制 K 线图（固定柱宽、全量渲染；滚轮 / 拖拽 / 方向键横向浏览，
/// 价格轴随可见范围自适应）。
pub fn draw_candles(
    ui: &mut egui::Ui,
    rect: Rect,
    candles: &[Candle],
    view: &mut crate::state::CandleView,
    interval: IntervalId,
    precision: u32,
    interactive: bool,
) {
    let painter_all = ui.painter_at(rect);
    painter_all.rect_filled(rect, CornerRadius::ZERO, pal::BG);

    if candles.is_empty() {
        painter_all.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "没有可显示的数据",
            FontId::proportional(13.0),
            pal::SUB,
        );
        return;
    }

    // ---- 布局 ----
    let axis_rect = Rect::from_min_max(pos2(rect.max.x - AXIS_W, rect.min.y), rect.max);
    let chart_right = rect.max.x - AXIS_W;
    let time_rect = Rect::from_min_max(
        pos2(rect.min.x, rect.max.y - TIME_H),
        pos2(chart_right, rect.max.y),
    );
    let body = Rect::from_min_max(rect.min, pos2(chart_right, rect.max.y - TIME_H));
    let vol_h = if view.volume_pane {
        (body.height() * VOL_SHARE).clamp(36.0, 130.0)
    } else {
        0.0
    };
    let vol_rect = Rect::from_min_max(pos2(body.min.x, body.max.y - vol_h), body.max);
    let price_rect = Rect::from_min_max(body.min, pos2(body.max.x, body.max.y - vol_h));

    painter_all.rect_filled(axis_rect, CornerRadius::ZERO, pal::PANEL2);
    painter_all.rect_filled(time_rect, CornerRadius::ZERO, pal::PANEL2);

    // ---- 滚动状态与交互浏览：滚轮 / 拖拽 / 方向键 ----
    let total = candles.len();
    let content_w = total as f32 * BAR_W;
    let max_x = (content_w - body.width()).max(0.0);
    // 数据变化时锚定到最新一端（与点数图的 scroll_to_latest 一致）。
    if view.data_len != total {
        view.data_len = total;
        view.scroll_x = max_x;
    }
    let resp = ui.allocate_rect(body, Sense::click_and_drag());
    let mut scroll_x = view.scroll_x;
    if interactive {
        if resp.hovered() {
            // 纵向无滚动，滚轮的纵向增量同样用于横向平移。
            let delta = ui.input(|i| i.smooth_scroll_delta);
            scroll_x -= delta.x + delta.y;
        }
        if resp.dragged_by(PointerButton::Primary) {
            scroll_x -= resp.drag_delta().x;
        }
        if !ui.ctx().egui_wants_keyboard_input() {
            let (left, right) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::ArrowLeft),
                    i.key_pressed(egui::Key::ArrowRight),
                )
            });
            if left {
                scroll_x -= BAR_W;
            }
            if right {
                scroll_x += BAR_W;
            }
        }
    }
    view.scroll_x = scroll_x.clamp(0.0, max_x);

    // ---- 可见切片 ----
    let start = ((view.scroll_x / BAR_W).floor().max(0.0)) as usize;
    let end = (((view.scroll_x + body.width()) / BAR_W).ceil() as usize).clamp(start + 1, total);
    let count = end - start;
    view.visible_count = count;

    // ---- 价格范围 ----
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for c in &candles[start..end] {
        lo = lo.min(c.low);
        hi = hi.max(c.high);
    }
    if hi <= lo {
        let base = if hi.is_finite() { hi } else { 1.0 };
        lo = base - 1.0;
        hi = base + 1.0;
    }
    let pad = (hi - lo) * 0.06;
    lo -= pad;
    hi += pad;
    let price_span = hi - lo;

    let y_of = |price: f64| -> f32 {
        price_rect.max.y - ((price - lo) / price_span * price_rect.height() as f64) as f32
    };
    let price_at = |y: f32| -> f64 {
        lo + (price_rect.max.y - y) as f64 / price_rect.height() as f64 * price_span
    };

    let body_w = (BAR_W * 0.62).clamp(1.0, 22.0);
    let x_of =
        |index: usize| -> f32 { price_rect.min.x + ((index as f32 + 0.5) * BAR_W) - view.scroll_x };

    // ---- 网格 ----
    if view.grid {
        let step = nice_step(price_span, 5);
        let mut tick = (lo / step).ceil() * step;
        while tick <= hi {
            let y = y_of(tick);
            if y > price_rect.min.y && y < price_rect.max.y {
                painter_all.line_segment(
                    [pos2(price_rect.min.x, y), pos2(price_rect.max.x, y)],
                    crate::charts::grid_chart::stroke(1.0, pal::GRID),
                );
            }
            tick += step;
        }
        let k = ((count as f32 / 6.5).ceil() as usize).max(1);
        for index in (start..end).step_by(k) {
            if (index - start) == 0 && start > 0 {
                continue;
            }
            let x = x_of(index);
            if x > price_rect.min.x + 1.0 && x < price_rect.max.x - 1.0 {
                painter_all.line_segment(
                    [pos2(x, body.min.y), pos2(x, body.max.y)],
                    crate::charts::grid_chart::stroke(1.0, pal::GRID),
                );
            }
        }
    }

    // ---- 成交量 ----
    let vol_max = candles[start..end]
        .iter()
        .map(|c| c.volume)
        .fold(0.0f64, f64::max);
    if view.volume_pane && vol_max > 0.0 {
        for (offset, c) in candles[start..end].iter().enumerate() {
            let index = start + offset;
            let x_c = x_of(index);
            let h = ((c.volume / vol_max) * (vol_rect.height() - 4.0) as f64).max(1.0) as f32;
            let color = if c.close >= c.open {
                pal::UP
            } else {
                pal::DOWN
            };
            let bar = Rect::from_min_size(
                pos2(x_c - body_w * 0.5, vol_rect.max.y - h),
                Vec2::new(body_w, h),
            );
            painter_all.rect_filled(bar, CornerRadius::ZERO, color.gamma_multiply(0.75));
        }
    }
    if view.volume_pane {
        painter_all.line_segment(
            [
                pos2(vol_rect.min.x, vol_rect.min.y - 0.5),
                pos2(vol_rect.max.x, vol_rect.min.y - 0.5),
            ],
            crate::charts::grid_chart::stroke(1.0, pal::BORDER),
        );
    }

    // ---- 蜡烛 ----
    for (offset, c) in candles[start..end].iter().enumerate() {
        let index = start + offset;
        let x_c = x_of(index);
        let color = if c.close >= c.open {
            pal::UP
        } else {
            pal::DOWN
        };
        painter_all.line_segment(
            [pos2(x_c, y_of(c.high)), pos2(x_c, y_of(c.low))],
            crate::charts::grid_chart::stroke(1.0, color),
        );
        let y_open = y_of(c.open);
        let y_close = y_of(c.close);
        let top = y_open.min(y_close);
        let bottom = y_open.max(y_close);
        let body_rect = Rect::from_min_max(
            pos2(x_c - body_w * 0.5, top),
            pos2(x_c + body_w * 0.5, bottom.max(top + 1.0)),
        );
        painter_all.rect_filled(body_rect, CornerRadius::ZERO, color);
    }

    // ---- 时间标签（最新一根优先，首尾兜底，按实际文字宽度去重防重叠）----
    {
        let pattern = time_label_pattern(interval);
        let k = ((count as f32 / 6.5).ceil() as usize).max(1);
        let mut drawn: Vec<f32> = Vec::new();
        let mut draw_time = |index: usize, painter: &egui::Painter| {
            let text = fmt_ts(candles[index].time, pattern);
            let galley = painter.layout_no_wrap(text, FontId::monospace(10.0), pal::FAINT);
            let half_w = galley.size().x * 0.5;
            let desired = x_of(index);
            let x = clamp_label_x(
                desired,
                half_w,
                time_rect.min.x + 2.0,
                time_rect.max.x - 2.0,
            );
            // 中心距须大于标签全宽加间距，否则必重叠。
            let min_gap = galley.size().x + 8.0;
            if drawn.iter().any(|dx| (dx - x).abs() < min_gap) {
                return;
            }
            painter.galley(
                pos2(
                    x - half_w,
                    time_rect.min.y + (time_rect.height() - galley.size().y) * 0.5,
                ),
                galley,
                pal::FAINT,
            );
            drawn.push(x);
        };
        draw_time(end - 1, &painter_all);
        for index in (start..end).step_by(k) {
            draw_time(index, &painter_all);
        }
        draw_time(start, &painter_all);
    }

    // ---- 价格轴标签 ----
    {
        let step = nice_step(price_span, 5);
        let mut tick = (lo / step).ceil() * step;
        while tick <= hi {
            let y = y_of(tick);
            if y > axis_rect.min.y + 8.0 && y < axis_rect.max.y - 8.0 {
                painter_all.text(
                    pos2(axis_rect.max.x - 6.0, y),
                    Align2::RIGHT_CENTER,
                    fmt_price(tick, precision),
                    FontId::monospace(9.5),
                    pal::FAINT,
                );
            }
            tick += step;
        }
    }

    // ---- 分隔线 ----
    painter_all.line_segment(
        [
            pos2(axis_rect.min.x - 0.5, rect.min.y),
            pos2(axis_rect.min.x - 0.5, rect.max.y),
        ],
        crate::charts::grid_chart::stroke(1.0, pal::BORDER),
    );
    painter_all.line_segment(
        [
            pos2(rect.min.x, time_rect.min.y - 0.5),
            pos2(chart_right, time_rect.min.y - 0.5),
        ],
        crate::charts::grid_chart::stroke(1.0, pal::BORDER),
    );

    // ---- 横向滚动条（可拖动 thumb / 点击轨道跳转，与点数图同款）----
    // 先暂存新偏移：x_of 闭包仍借用 view.scroll_x，末尾统一写回。
    let mut new_scroll_x = view.scroll_x;
    if max_x > 0.0 {
        let hit = crate::charts::grid_chart::SCROLLBAR_HIT;
        let track = Rect::from_min_max(
            pos2(body.min.x, body.max.y - hit),
            pos2(body.max.x, body.max.y),
        );
        new_scroll_x = crate::charts::grid_chart::draw_scrollbar(
            ui,
            ui.scope_id().with("k_hsb"),
            track,
            view.scroll_x,
            max_x,
            content_w,
            false,
        );
    }

    // ---- 十字光标与 OHLCV 提示 ----
    if view.crosshair && interactive {
        if let Some(hp) = resp.hover_pos() {
            if body.contains(hp) {
                let offset = (((hp.x - price_rect.min.x) + view.scroll_x) / BAR_W)
                    .floor()
                    .max(0.0) as usize;
                let index = offset.min(end - 1);
                let x_c = x_of(index);
                dashed_vline(&painter_all, x_c, body.min.y, body.max.y, pal::BORDER2);
                dashed_hline(
                    &painter_all,
                    price_rect.min.x,
                    price_rect.max.x,
                    hp.y,
                    pal::BORDER2,
                );

                // 轴标签
                let time_text = fmt_ts(candles[index].time, time_label_pattern(interval));
                let t_galley =
                    painter_all.layout_no_wrap(time_text, FontId::monospace(10.0), pal::TEXT);
                let tag_w = t_galley.size().x + 10.0;
                let tag_x = clamp_label_x(x_c, tag_w * 0.5, time_rect.min.x, time_rect.max.x);
                painter_all.rect_filled(
                    Rect::from_min_size(
                        pos2(tag_x - tag_w * 0.5, time_rect.min.y + 2.0),
                        vec2(tag_w, time_rect.height() - 4.0),
                    ),
                    CornerRadius::same(2),
                    pal::BORDER2,
                );
                painter_all.galley(
                    pos2(
                        tag_x - t_galley.size().x * 0.5,
                        time_rect.center().y - t_galley.size().y * 0.5,
                    ),
                    t_galley,
                    pal::TEXT,
                );
                if price_rect.contains(hp) {
                    let p = price_at(hp.y);
                    let label = fmt_price(p, precision);
                    let galley =
                        painter_all.layout_no_wrap(label, FontId::monospace(10.0), pal::TEXT);
                    let tag = Rect::from_min_size(
                        pos2(axis_rect.min.x + 4.0, hp.y - 8.5),
                        vec2(axis_rect.width() - 6.0, 17.0),
                    );
                    painter_all.rect_filled(tag, CornerRadius::same(2), pal::BORDER2);
                    painter_all.galley(
                        pos2(
                            tag.max.x - 4.0 - galley.size().x,
                            hp.y - galley.size().y * 0.5,
                        ),
                        galley,
                        pal::TEXT,
                    );
                }

                // 高亮蜡烛
                let highlight = Rect::from_min_size(
                    pos2(x_c - BAR_W * 0.5, body.min.y),
                    vec2(BAR_W, body.height()),
                );
                painter_all.rect_filled(
                    highlight,
                    CornerRadius::ZERO,
                    Color32::WHITE.gamma_multiply(0.04),
                );

                // OHLCV 提示框
                let c = candles[index];
                let up = c.close >= c.open;
                let accent = if up { pal::UP } else { pal::DOWN };
                let lines = vec![
                    TooltipLine {
                        text: fmt_ts(c.time, tooltip_time_pattern(interval)),
                        color: pal::TEXT,
                    },
                    TooltipLine {
                        text: format!("开 {}", fmt_price(c.open, precision)),
                        color: pal::TEXT,
                    },
                    TooltipLine {
                        text: format!("高 {}", fmt_price(c.high, precision)),
                        color: pal::TEXT,
                    },
                    TooltipLine {
                        text: format!("低 {}", fmt_price(c.low, precision)),
                        color: pal::TEXT,
                    },
                    TooltipLine {
                        text: format!("收 {}", fmt_price(c.close, precision)),
                        color: accent,
                    },
                    TooltipLine {
                        text: format!("量 {}", fmt_volume(c.volume)),
                        color: pal::SUB,
                    },
                ];
                draw_tooltip(&painter_all, rect, hp, &lines, 10.5);
            }
        }
    }

    // 滚动条交互结果写回（x_of 闭包生命周期已结束）。
    view.scroll_x = new_scroll_x;
}
