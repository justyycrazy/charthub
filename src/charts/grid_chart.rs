//! 图表共用绘制辅助：步长、网格线、虚线与提示框。

use egui::{Color32, CornerRadius, FontId, Id, Painter, Pos2, Rect, Sense, Shape, Ui, Vec2, pos2};

/// 构造线宽 / 颜色描边（显式 `f32` 参数，避免字面量类型回退告警）。
/// 转发自 [`crate::theme::stroke`]。
pub use crate::theme::stroke;

/// 图表是否响应鼠标与键盘。设置窗口打开时，背后的图表只读。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interaction {
    Enabled,
    Disabled,
}

impl Interaction {
    pub fn is_enabled(self) -> bool {
        self == Self::Enabled
    }
}

/// 滚动条的轴向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Horizontal,
    Vertical,
}

/// 计算坐标轴的“好看”步长（1 / 2 / 2.5 / 5 × 10^n）。
pub fn nice_step(range: f64, target_lines: usize) -> f64 {
    if !range.is_finite() || range <= 0.0 || target_lines == 0 {
        return 1.0;
    }
    let raw = range / target_lines as f64;
    if !raw.is_finite() || raw <= 0.0 {
        return 1.0;
    }
    let magnitude = 10f64.powf(raw.abs().log10().floor());
    for m in [1.0, 2.0, 2.5, 5.0, 10.0] {
        let step = m * magnitude;
        if step.is_finite() && step > 0.0 && step >= raw {
            return step;
        }
    }
    let fallback = 10.0 * magnitude;
    if fallback.is_finite() && fallback > 0.0 {
        fallback
    } else {
        1.0
    }
}

/// 水平虚线。
pub fn dashed_hline(p: &Painter, x0: f32, x1: f32, y: f32, color: Color32) {
    let shapes = Shape::dashed_line(
        &[pos2(x0, y), pos2(x1, y)],
        crate::charts::grid_chart::stroke(1.0, color),
        5.0,
        4.0,
    );
    p.extend(shapes);
}

/// 垂直虚线。
pub fn dashed_vline(p: &Painter, x: f32, y0: f32, y1: f32, color: Color32) {
    let shapes = Shape::dashed_line(
        &[pos2(x, y0), pos2(x, y1)],
        crate::charts::grid_chart::stroke(1.0, color),
        5.0,
        4.0,
    );
    p.extend(shapes);
}

/// 提示框中的一行。
pub struct TooltipLine {
    pub text: String,
    pub color: Color32,
}

/// 在 `area` 内靠近 `at` 绘制提示框（自动翻转与夹紧，不超出区域）。
pub fn draw_tooltip(p: &Painter, area: Rect, at: Pos2, lines: &[TooltipLine], font_size: f32) {
    if lines.is_empty() {
        return;
    }
    let font = FontId::monospace(font_size);
    let line_h = font_size * 1.5;
    let mut width = 0.0f32;
    let mut galleys = Vec::with_capacity(lines.len());
    for line in lines {
        let galley = p.layout_no_wrap(line.text.clone(), font.clone(), line.color);
        width = width.max(galley.size().x);
        galleys.push(galley);
    }
    let box_w = width + 16.0;
    let box_h = lines.len() as f32 * line_h + 10.0;
    let size = Vec2::new(box_w, box_h);

    let mut origin = at + Vec2::new(14.0, 14.0);
    if origin.x + box_w > area.max.x {
        origin.x = at.x - box_w - 14.0;
    }
    if origin.y + box_h > area.max.y {
        origin.y = at.y - box_h - 14.0;
    }
    origin.x = origin.x.clamp(
        area.min.x + 2.0,
        (area.max.x - box_w - 2.0).max(area.min.x + 2.0),
    );
    origin.y = origin.y.clamp(
        area.min.y + 2.0,
        (area.max.y - box_h - 2.0).max(area.min.y + 2.0),
    );

    let rect = Rect::from_min_size(origin, size);
    p.rect_filled(
        rect,
        CornerRadius::same(3),
        Color32::from_rgba_unmultiplied(0x11, 0x1b, 0x23, 238),
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(3),
        crate::charts::grid_chart::stroke(1.0, crate::theme::palette::BORDER2),
        egui::StrokeKind::Middle,
    );
    for (index, galley) in galleys.iter().enumerate() {
        p.galley(
            pos2(origin.x + 8.0, origin.y + 5.0 + index as f32 * line_h),
            galley.clone(),
            crate::theme::palette::TEXT,
        );
    }
}

/// 首尾时间标签的水平位置夹紧：保证标签完整落在区域内（不裁切）。
pub fn clamp_label_x(desired_center: f32, half_w: f32, min_x: f32, max_x: f32) -> f32 {
    let lo = min_x + half_w;
    let hi = max_x - half_w;
    if lo > hi {
        return (min_x + max_x) * 0.5;
    }
    desired_center.clamp(lo, hi)
}

/// 自绘滚动条的视觉条厚度（热区为 [`SCROLLBAR_HIT`]）。
pub const SCROLLBAR_VISUAL: f32 = 5.0;
/// 滚动条交互热区厚度（内嵌自视口边缘；视觉条仍贴边细线）。
pub const SCROLLBAR_HIT: f32 = 10.0;

/// 自绘可交互滚动条：拖动 thumb / 点击轨道跳转（点击即将 thumb 中心对准指针，
/// 拖动连续映射），返回该轴新的滚动偏移。
///
/// `track` 为热区矩形（`axis` 决定轴向）；`content_len` 为该轴内容总长。
/// 热区需在画布交互（`allocate_rect`）之后注册——egui 后注册者在上，重叠带
/// 由滚动条优先接管，画布拖拽不会从滚动条带误触发。
pub fn draw_scrollbar(
    ui: &mut Ui,
    id: Id,
    track: Rect,
    scroll: f32,
    max_scroll: f32,
    content_len: f32,
    axis: Axis,
) -> f32 {
    let vertical = axis == Axis::Vertical;
    let track_len = if vertical {
        track.height()
    } else {
        track.width()
    };
    if max_scroll <= 0.0 || track_len <= 0.0 || content_len <= 0.0 {
        return scroll;
    }
    let thumb_len = (track_len * track_len / content_len).clamp(24.0, track_len);
    let denom = (track_len - thumb_len).max(0.001);
    let pos = scroll / max_scroll * denom;
    let resp = ui.interact(track, id, Sense::click_and_drag());
    let mut new_scroll = scroll;
    if let Some(p) = resp.interact_pointer_pos()
        && (resp.dragged() || resp.clicked())
    {
        let t = if vertical {
            (p.y - track.min.y - thumb_len * 0.5) / denom
        } else {
            (p.x - track.min.x - thumb_len * 0.5) / denom
        };
        new_scroll = (t.clamp(0.0, 1.0) * max_scroll).clamp(0.0, max_scroll);
    }
    let color = if resp.dragged() {
        crate::theme::palette::ACCENT
    } else if resp.hovered() {
        crate::theme::palette::SUB
    } else {
        crate::theme::palette::BORDER2
    };
    let painter = ui.painter_at(track);
    let thumb = if vertical {
        Rect::from_min_size(
            pos2(track.max.x - SCROLLBAR_VISUAL, track.min.y + pos),
            Vec2::new(SCROLLBAR_VISUAL, thumb_len),
        )
    } else {
        Rect::from_min_size(
            pos2(track.min.x + pos, track.max.y - SCROLLBAR_VISUAL),
            Vec2::new(thumb_len, SCROLLBAR_VISUAL),
        )
    };
    painter.rect_filled(thumb, CornerRadius::same(2), color);
    new_scroll
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nice_step_picks_readable_values() {
        assert!((nice_step(1.0, 5) - 0.2).abs() < 1e-9);
        assert!((nice_step(100.0, 5) - 20.0).abs() < 1e-9);
        assert!((nice_step(10.0, 4) - 2.5).abs() < 1e-9);
        assert_eq!(nice_step(0.0, 5), 1.0);
        assert_eq!(nice_step(f64::NAN, 5), 1.0);
        assert_eq!(nice_step(f64::INFINITY, 5), 1.0);
        assert_eq!(nice_step(f64::NEG_INFINITY, 5), 1.0);
    }

    #[test]
    fn label_clamping_keeps_text_inside_area() {
        // 中心贴左边时被夹紧到左边界。
        assert!((clamp_label_x(2.0, 20.0, 0.0, 300.0) - 20.0).abs() < 1e-4);
        // 中心贴右边时被夹紧到右边界。
        assert!((clamp_label_x(298.0, 20.0, 0.0, 300.0) - 280.0).abs() < 1e-4);
        // 区域过窄时取中点，不 panic。
        assert!((clamp_label_x(10.0, 50.0, 0.0, 20.0) - 10.0).abs() < 1e-4);
    }
}
