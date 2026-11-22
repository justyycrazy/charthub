//! 最左侧导航栏（固定 68px）：Logo、图表、收藏、设置。
//! 没有“数据源”导航入口。

use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontId, Margin, Rect, Sense};

use crate::app::{ChartHubApp, NavMode};
use crate::theme::palette as pal;
use crate::ui::widgets::{paint_icon, Icon};

pub fn show(app: &mut ChartHubApp, ui: &mut egui::Ui) {
    egui::Panel::left("ch_nav")
        .exact_size(68.0)
        .resizable(false)
        .frame(
            egui::Frame::NONE
                .fill(pal::PANEL)
                .inner_margin(Margin::ZERO),
        )
        .show(ui, |ui| {
            ui.add_space(10.0);

            // Logo
            let (logo_area, _) = ui.allocate_exact_size(vec2(68.0, 52.0), Sense::hover());
            let logo = Rect::from_center_size(logo_area.center(), vec2(38.0, 38.0));
            let p = ui.painter();
            p.rect_filled(logo, CornerRadius::same(6), pal::ACCENT_BG);
            p.rect_stroke(
                logo,
                CornerRadius::same(6),
                crate::charts::grid_chart::stroke(1.2, pal::ACCENT),
                egui::StrokeKind::Middle,
            );
            p.text(
                logo.center(),
                Align2::CENTER_CENTER,
                "CH",
                FontId::monospace(15.0),
                pal::ACCENT,
            );
            ui.add_space(8.0);

            // 图表 / 收藏
            for (mode, icon, label) in [
                (NavMode::Charts, Icon::Chart, "图表"),
                (NavMode::Favorites, Icon::Star, "收藏"),
            ] {
                let selected = app.nav == mode;
                let (rect, resp) = ui.allocate_exact_size(vec2(68.0, 56.0), Sense::click());
                if resp.clicked() {
                    app.nav = mode;
                }
                let bg = if selected {
                    pal::ACCENT_BG
                } else if resp.hovered() {
                    pal::HOVER_BG
                } else {
                    Color32::TRANSPARENT
                };
                let p = ui.painter();
                p.rect_filled(rect, CornerRadius::ZERO, bg);
                if selected {
                    p.rect_filled(
                        Rect::from_min_size(pos2(rect.min.x, rect.min.y), vec2(3.0, rect.height())),
                        CornerRadius::ZERO,
                        pal::ACCENT,
                    );
                }
                let icon_color = if selected {
                    pal::ACCENT
                } else if resp.hovered() {
                    pal::TEXT
                } else {
                    pal::SUB
                };
                paint_icon(
                    p,
                    pos2(rect.center().x, rect.center().y - 8.0),
                    icon,
                    icon_color,
                );
                p.text(
                    pos2(rect.center().x, rect.max.y - 12.0),
                    Align2::CENTER_CENTER,
                    label,
                    FontId::proportional(11.0),
                    if selected { pal::TEXT } else { pal::SUB },
                );
            }

            ui.add_space(4.0);

            // 设置（模态入口；记录按钮 ID 用于关闭后归还焦点）
            let settings_selected = app.settings_open;
            let pushed = ui.push_id("nav_settings", |ui| {
                let (rect, resp) = ui.allocate_exact_size(vec2(68.0, 56.0), Sense::click());
                if resp.clicked() {
                    app.open_settings();
                }
                let bg = if settings_selected {
                    pal::ACCENT_BG
                } else if resp.hovered() {
                    pal::HOVER_BG
                } else {
                    Color32::TRANSPARENT
                };
                let p = ui.painter();
                p.rect_filled(rect, CornerRadius::ZERO, bg);
                if resp.has_focus() {
                    p.rect_stroke(
                        rect,
                        CornerRadius::ZERO,
                        crate::charts::grid_chart::stroke(1.5, pal::ACCENT),
                        egui::StrokeKind::Middle,
                    );
                }
                if settings_selected {
                    p.rect_filled(
                        Rect::from_min_size(pos2(rect.min.x, rect.min.y), vec2(3.0, rect.height())),
                        CornerRadius::ZERO,
                        pal::ACCENT,
                    );
                }
                let icon_color = if settings_selected {
                    pal::ACCENT
                } else if resp.hovered() {
                    pal::TEXT
                } else {
                    pal::SUB
                };
                paint_icon(
                    p,
                    pos2(rect.center().x, rect.center().y - 8.0),
                    Icon::Gear,
                    icon_color,
                );
                p.text(
                    pos2(rect.center().x, rect.max.y - 12.0),
                    Align2::CENTER_CENTER,
                    "设置",
                    FontId::proportional(11.0),
                    if settings_selected {
                        pal::TEXT
                    } else {
                        pal::SUB
                    },
                );
                (rect, resp)
            });
            let (_, resp) = pushed.inner;
            app.settings_btn_id = Some(resp.id);
        });
}
