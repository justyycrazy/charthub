//! 通用控件：自绘图标、工具按钮、状态点、标签与 Toast 提示。
//! 不使用 emoji 作为功能图标，全部由 egui Painter 自绘。

use std::time::Instant;

use egui::{
    Align2, Color32, CornerRadius, Id, Margin, Order, Rect, RichText, Sense, Shape, Stroke, Ui,
    Vec2, pos2, vec2,
};

use crate::state::{Toast, ToastKind};
use crate::theme::palette as pal;

/// 自绘图标集合。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Chart,
    /// 空心五角星（未收藏）。
    Star,
    /// 金黄色实心五角星（已收藏）。
    StarFilled,
    Gear,
    Plus,
    Search,
    Close,
    Trash,
    ChevronLeft,
    ChevronRight,
}

const ICON_HALF: f32 = 7.0;

/// 用基础图元绘制图标。
pub fn paint_icon(p: &egui::Painter, center: egui::Pos2, icon: Icon, color: Color32) {
    let stroke = crate::charts::grid_chart::stroke(1.5, color);
    let half = ICON_HALF;
    match icon {
        Icon::Chart => {
            // 三根小蜡烛。
            let candles = [(-4.5, -1.5), (0.0, 1.5), (4.5, -0.5)];
            for (dx, offset) in candles {
                let x = center.x + dx;
                p.line_segment(
                    [pos2(x, center.y - half), pos2(x, center.y + half)],
                    crate::charts::grid_chart::stroke(1.2, color),
                );
                let body =
                    Rect::from_min_size(pos2(x - 2.0, center.y + offset - 3.0), vec2(4.0, 6.0));
                p.rect_filled(body, CornerRadius::ZERO, color);
            }
        }
        Icon::Star => {
            // 空心五角星：描边轮廓。
            let outer = 6.8f64;
            let inner = 2.9f64;
            let mut points = Vec::with_capacity(11);
            for i in 0..10 {
                let angle = -std::f64::consts::FRAC_PI_2 + i as f64 * std::f64::consts::PI / 5.0;
                let r = if i % 2 == 0 { outer } else { inner };
                points.push(pos2(
                    center.x + (angle.cos() * r) as f32,
                    center.y + (angle.sin() * r) as f32,
                ));
            }
            points.push(points[0]);
            p.add(Shape::line(points, stroke));
        }
        Icon::StarFilled => {
            // 金黄色实心五角星：星形对中心星凸，从中心的三角扇填充精确覆盖。
            let outer = 6.8f64;
            let inner = 2.9f64;
            let mut points = Vec::with_capacity(10);
            for i in 0..10 {
                let angle = -std::f64::consts::FRAC_PI_2 + i as f64 * std::f64::consts::PI / 5.0;
                let r = if i % 2 == 0 { outer } else { inner };
                points.push(pos2(
                    center.x + (angle.cos() * r) as f32,
                    center.y + (angle.sin() * r) as f32,
                ));
            }
            for i in 0..10 {
                let a = points[i];
                let b = points[(i + 1) % 10];
                p.add(Shape::convex_polygon(
                    vec![center, a, b],
                    pal::GOLD,
                    Stroke::NONE,
                ));
            }
            let mut outline = points.clone();
            outline.push(points[0]);
            p.add(Shape::line(
                outline,
                crate::charts::grid_chart::stroke(1.0, pal::GOLD),
            ));
        }
        Icon::Gear => {
            p.circle_stroke(center, 4.6, stroke);
            for i in 0..8 {
                let angle = i as f32 * std::f32::consts::TAU / 8.0;
                let (sin, cos) = angle.sin_cos();
                p.line_segment(
                    [
                        pos2(center.x + cos * 4.6, center.y + sin * 4.6),
                        pos2(center.x + cos * (half + 0.6), center.y + sin * (half + 0.6)),
                    ],
                    stroke,
                );
            }
        }
        Icon::Search => {
            let lens = pos2(center.x - 1.5, center.y - 1.5);
            p.circle_stroke(lens, 4.5, stroke);
            p.line_segment(
                [
                    pos2(center.x + 2.0, center.y + 2.0),
                    pos2(center.x + half, center.y + half),
                ],
                stroke,
            );
        }
        Icon::Plus => {
            p.line_segment(
                [
                    pos2(center.x - half, center.y),
                    pos2(center.x + half, center.y),
                ],
                stroke,
            );
            p.line_segment(
                [
                    pos2(center.x, center.y - half),
                    pos2(center.x, center.y + half),
                ],
                stroke,
            );
        }
        Icon::Close => {
            let h = half - 1.0;
            p.line_segment(
                [
                    pos2(center.x - h, center.y - h),
                    pos2(center.x + h, center.y + h),
                ],
                stroke,
            );
            p.line_segment(
                [
                    pos2(center.x - h, center.y + h),
                    pos2(center.x + h, center.y - h),
                ],
                stroke,
            );
        }
        Icon::Trash => {
            let body = Rect::from_min_size(pos2(center.x - 4.0, center.y - 2.0), vec2(8.0, 7.5));
            p.rect_stroke(
                body,
                CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Middle,
            );
            p.line_segment(
                [
                    pos2(center.x - half, center.y - 2.0),
                    pos2(center.x + half, center.y - 2.0),
                ],
                stroke,
            );
            p.line_segment(
                [
                    pos2(center.x - 1.5, center.y - 4.5),
                    pos2(center.x + 1.5, center.y - 4.5),
                ],
                stroke,
            );
            for dx in [-2.0, 0.0, 2.0] {
                p.line_segment(
                    [
                        pos2(center.x + dx, center.y),
                        pos2(center.x + dx, center.y + 3.5),
                    ],
                    crate::charts::grid_chart::stroke(1.0, color),
                );
            }
        }
        Icon::ChevronLeft => {
            p.line_segment(
                [
                    pos2(center.x + 1.5, center.y - half),
                    pos2(center.x - 2.5, center.y),
                ],
                stroke,
            );
            p.line_segment(
                [
                    pos2(center.x - 2.5, center.y),
                    pos2(center.x + 1.5, center.y + half),
                ],
                stroke,
            );
        }
        Icon::ChevronRight => {
            p.line_segment(
                [
                    pos2(center.x - 1.5, center.y - half),
                    pos2(center.x + 2.5, center.y),
                ],
                stroke,
            );
            p.line_segment(
                [
                    pos2(center.x + 2.5, center.y),
                    pos2(center.x - 1.5, center.y + half),
                ],
                stroke,
            );
        }
    }
}

/// 控件是否响应用户输入。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enabled {
    Yes,
    No,
}

impl Enabled {
    fn is_yes(self) -> bool {
        self == Self::Yes
    }
}

impl From<bool> for Enabled {
    fn from(yes: bool) -> Self {
        if yes { Self::Yes } else { Self::No }
    }
}

/// 自绘图标按钮。
pub fn icon_button(
    ui: &mut Ui,
    icon: Icon,
    size: Vec2,
    enabled: Enabled,
    tooltip: &str,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    paint_icon_button_ui(ui, rect, &resp, icon, enabled);
    attach_hover_text(resp, enabled, tooltip)
}

/// 在调用方指定的矩形上绘制的图标按钮（视觉与 [`icon_button`] 一致），
/// 用于需要精确控制左右对齐的场合。
pub fn icon_button_at(
    ui: &mut Ui,
    id: egui::Id,
    rect: Rect,
    icon: Icon,
    enabled: Enabled,
    tooltip: &str,
) -> egui::Response {
    let resp = ui.interact(rect, id, Sense::click());
    paint_icon_button_ui(ui, rect, &resp, icon, enabled);
    attach_hover_text(resp, enabled, tooltip)
}

/// 图标按钮的绘制与悬停反馈。
fn paint_icon_button_ui(ui: &Ui, rect: Rect, resp: &egui::Response, icon: Icon, enabled: Enabled) {
    let enabled = enabled.is_yes();
    let color = if !enabled {
        pal::FAINT
    } else if resp.hovered() {
        pal::TEXT
    } else {
        pal::SUB
    };
    let bg = if resp.hovered() && enabled {
        pal::HOVER_BG
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(3), bg);
    // 悬停时描一圈边框。
    if enabled && resp.hovered() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(3),
            crate::charts::grid_chart::stroke(1.0, pal::BORDER2),
            egui::StrokeKind::Middle,
        );
    }
    // 禁用时也绘制淡色图标，保持工具栏视觉完整。
    paint_icon(ui.painter(), rect.center(), icon, color);
}

/// 悬停提示：空文本不挂悬停，避免出现空白提示框；禁用态用禁用样式。
fn attach_hover_text(resp: egui::Response, enabled: Enabled, tooltip: &str) -> egui::Response {
    if tooltip.is_empty() {
        resp
    } else if enabled.is_yes() {
        resp.on_hover_text(tooltip)
    } else {
        resp.on_disabled_hover_text(tooltip)
    }
}

/// 切换类按钮的当前状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selected {
    Yes,
    No,
}

impl From<bool> for Selected {
    fn from(yes: bool) -> Self {
        if yes { Self::Yes } else { Self::No }
    }
}

/// 工具栏文字按钮：恒可用，`selected` 决定强调色与边框。
pub fn tool_button(ui: &mut Ui, label: &str, selected: Selected, tooltip: &str) -> egui::Response {
    let active = selected == Selected::Yes;
    let text_color = if active { pal::ACCENT } else { pal::TEXT };
    let button = egui::Button::new(RichText::new(label).size(11.5).color(text_color))
        .fill(if active {
            pal::ACCENT_BG
        } else {
            Color32::TRANSPARENT
        })
        .stroke(crate::charts::grid_chart::stroke(
            1.0,
            if active { pal::ACCENT_DIM } else { pal::BORDER },
        ))
        .min_size(vec2(0.0, 24.0))
        .corner_radius(CornerRadius::same(3));
    attach_hover_text(ui.add(button), Enabled::Yes, tooltip)
}

/// 状态点，带无障碍 tooltip。
pub fn status_dot_colored(ui: &mut Ui, color: Color32, text: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(10.0, 12.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
    resp.on_hover_text(text)
}

/// 分节分隔线：上下各留 6px 边距，避免各节过于紧凑。
pub fn section_divider(ui: &mut Ui) {
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(6.0);
}

/// 弹出菜单条目的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuEntry {
    /// 普通可点选项。
    Normal,
    /// 当前选中的项：前带圆点并以强调色显示。
    Selected,
    /// 不可用的项：变暗且不可点击。
    Disabled,
}

impl MenuEntry {
    fn is_selected(self) -> bool {
        self == Self::Selected
    }
}

/// 弹出菜单条目：统一 110×24 透明按钮。
/// 与 [`crate::ui::widgets::section_divider`] 配合的 `Popup::menu` 内容行。
pub fn popup_menu_entry(ui: &mut Ui, label: &str, entry: MenuEntry) -> egui::Response {
    let selected = entry.is_selected();
    let disabled = entry == MenuEntry::Disabled;
    let color = if disabled {
        pal::FAINT
    } else if selected {
        pal::ACCENT
    } else {
        pal::TEXT
    };
    let prefix = if selected { "● " } else { "   " };
    let text = RichText::new(format!("{prefix}{label}"))
        .size(12.0)
        .monospace()
        .color(color);
    ui.add_enabled(
        !disabled,
        egui::Button::new(text)
            .fill(Color32::TRANSPARENT)
            .min_size(vec2(110.0, 24.0))
            .corner_radius(CornerRadius::same(3)),
    )
}

/// 小标签胶囊。
pub fn chip(ui: &mut Ui, text: &str, color: Color32) {
    egui::Frame::NONE
        .stroke(crate::charts::grid_chart::stroke(
            1.0,
            color.gamma_multiply(0.65),
        ))
        .inner_margin(Margin::symmetric(6, 2))
        .corner_radius(CornerRadius::same(3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(10.0).monospace().color(color));
        });
}

/// 小节标题。
pub fn section_header(ui: &mut Ui, text: &str) {
    ui.add_space(2.0);
    ui.label(
        RichText::new(text.to_owned())
            .size(12.0)
            .color(pal::SUB)
            .strong(),
    );
    ui.add_space(2.0);
}

/// Toast 提示渲染（右下角，自动过期）。
pub fn draw_toasts(ctx: &egui::Context, toasts: &mut Vec<Toast>) {
    let now = Instant::now();
    toasts.retain(|t| now.duration_since(t.born) < t.ttl);
    if toasts.is_empty() {
        return;
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(200));
    egui::Area::new(Id::unique("charthub_toasts"))
        .order(Order::Foreground)
        .anchor(Align2::RIGHT_BOTTOM, vec2(-14.0, -14.0))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 8.0);
            for toast in toasts.iter() {
                let accent = match toast.kind {
                    ToastKind::Success => pal::DOWN,
                    ToastKind::Error => pal::UP,
                    ToastKind::Info => pal::ACCENT,
                };
                egui::Frame::NONE
                    .fill(pal::PANEL)
                    .stroke(crate::charts::grid_chart::stroke(1.0, pal::BORDER2))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_min_width(230.0);
                        ui.horizontal(|ui| {
                            let (bar_rect, _) = ui.allocate_exact_size(
                                vec2(3.0, ui.available_height()),
                                Sense::hover(),
                            );
                            ui.painter()
                                .rect_filled(bar_rect, CornerRadius::same(1), accent);
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(toast.title.clone())
                                        .size(12.0)
                                        .color(pal::TEXT)
                                        .strong(),
                                );
                                if let Some(body) = &toast.body {
                                    ui.label(
                                        RichText::new(body.clone()).size(10.5).color(pal::SUB),
                                    );
                                }
                            });
                        });
                    });
            }
        });
}
