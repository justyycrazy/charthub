//! 设置模态窗口：居中 540 逻辑宽，正文独立滚动，背后深色半透明遮罩。
//! 排版为标题栏、分节卡片（标签居左、控件居右、布尔项为自绘开关）与
//! 底部操作栏。支持右上角关闭、完成按钮、Esc 与点击遮罩关闭；
//! 关闭后焦点返回设置按钮。

use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Layout, Rect, RichText, Sense, Stroke,
};

use crate::app::ChartHubApp;
use crate::theme::palette as pal;
use crate::ui::widgets::{chip, icon_button, Icon};

pub fn show(app: &mut ChartHubApp, ctx: &egui::Context) {
    // egui 0.37：Context::screen_rect 更名为 viewport_rect。
    let screen = ctx.viewport_rect();
    egui::Area::new(egui::Id::unique("charthub_settings_modal"))
        .order(egui::Order::Foreground)
        .movable(false)
        .anchor(egui::Align2::LEFT_TOP, vec2(0.0, 0.0))
        .show(ctx, |ui| {
            // 遮罩：拦截背后内容的交互。
            let backdrop = ui.allocate_rect(screen, Sense::click());
            if backdrop.clicked() {
                app.close_settings();
            }
            ui.painter()
                .rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(150));

            let width = 540.0_f32.min(screen.width() - 40.0);
            let height = 600.0_f32.min(screen.height() - 60.0);
            let modal = Rect::from_center_size(screen.center(), vec2(width, height));

            // 拦截模态内部的点击（不做额外行为）。
            ui.allocate_rect(modal, Sense::click());

            {
                let p = ui.painter();
                p.rect_filled(modal, CornerRadius::same(6), pal::PANEL);
                p.rect_stroke(
                    modal,
                    CornerRadius::same(6),
                    crate::charts::grid_chart::stroke(1.0, pal::BORDER2),
                    egui::StrokeKind::Middle,
                );

                // 标题行 + 分隔线（标题下、底部操作栏上）。
                p.text(
                    pos2(modal.min.x + 16.0, modal.min.y + 22.0),
                    Align2::LEFT_CENTER,
                    "设置",
                    FontId::proportional(15.0),
                    pal::TEXT,
                );
                p.line_segment(
                    [
                        pos2(modal.min.x, modal.min.y + 44.0 - 0.5),
                        pos2(modal.max.x, modal.min.y + 44.0 - 0.5),
                    ],
                    crate::charts::grid_chart::stroke(1.0, pal::BORDER),
                );
                p.line_segment(
                    [
                        pos2(modal.min.x, modal.max.y - 52.0 - 0.5),
                        pos2(modal.max.x, modal.max.y - 52.0 - 0.5),
                    ],
                    crate::charts::grid_chart::stroke(1.0, pal::BORDER),
                );
            }

            let title_rect = Rect::from_min_max(modal.min, pos2(modal.max.x, modal.min.y + 44.0));
            let footer_rect = Rect::from_min_max(pos2(modal.min.x, modal.max.y - 52.0), modal.max);
            let body_rect = Rect::from_min_max(
                pos2(modal.min.x + 12.0, title_rect.max.y),
                pos2(modal.max.x - 12.0, footer_rect.min.y),
            );

            let close_rect = Rect::from_min_max(
                pos2(modal.max.x - 44.0, modal.min.y + 6.0),
                pos2(modal.max.x - 8.0, modal.min.y + 40.0),
            );
            let mut close_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(close_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            if icon_button(
                &mut close_ui,
                Icon::Close,
                vec2(32.0, 30.0),
                false,
                true,
                "关闭（Esc）",
            )
            .clicked()
            {
                app.close_settings();
            }

            // 正文（独立滚动）
            let mut body_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(body_rect)
                    .layout(Layout::top_down(Align::LEFT)),
            );
            egui::ScrollArea::vertical()
                .id_salt("settings_body_scroll")
                .auto_shrink(false)
                .show(&mut body_ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.add_space(8.0);
                    settings_body(app, ui);
                    ui.add_space(8.0);
                });

            // 底部操作栏（分隔线已在上方绘制）。
            let mut footer_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(footer_rect)
                    .layout(Layout::right_to_left(Align::Center)),
            );
            footer_ui.add_space(16.0);
            let done = egui::Button::new(RichText::new("完成").size(12.5).color(Color32::WHITE))
                .fill(pal::ACCENT_DIM)
                .stroke(crate::charts::grid_chart::stroke(1.0, pal::ACCENT))
                .min_size(vec2(96.0, 28.0))
                .corner_radius(CornerRadius::same(3));
            if footer_ui.add(done).clicked() {
                app.close_settings();
            }
        });
}

// ---------------------------------------------------------------------------
// 设置正文：分节卡片
// ---------------------------------------------------------------------------

fn settings_body(app: &mut ChartHubApp, ui: &mut egui::Ui) {
    // ---- 界面 ----
    card(ui, "界面", |ui| {
        setting_row(ui, "底部状态栏", |ui| {
            if toggle_switch(ui, &mut app.settings.show_status_bar).changed() {
                app.on_settings_changed();
            }
        });
    });
    ui.add_space(8.0);

    // ---- 绘图默认 ----
    card(ui, "绘图默认", |ui| {
        setting_row(ui, "显示网格", |ui| {
            if toggle_switch(ui, &mut app.settings.default_grid).changed() {
                app.on_settings_changed();
            }
        });
        setting_row(ui, "十字光标", |ui| {
            if toggle_switch(ui, &mut app.settings.default_crosshair).changed() {
                app.on_settings_changed();
            }
        });
        setting_row(ui, "成交量副图", |ui| {
            if toggle_switch(ui, &mut app.settings.default_volume_pane).changed() {
                app.on_settings_changed();
            }
        });
        note(ui, "以上默认项也会即时应用到当前打开的标签页");
    });
    ui.add_space(8.0);

    // ---- 行情配色 ----
    card(ui, "行情配色", |ui| {
        ui.horizontal(|ui| {
            swatch(ui, pal::UP);
            ui.label(RichText::new("红涨").size(12.5).color(pal::TEXT));
            ui.add_space(10.0);
            swatch(ui, pal::DOWN);
            ui.label(RichText::new("绿跌").size(12.5).color(pal::TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                chip(ui, "已固定", pal::SUB);
            });
        });
    });
    ui.add_space(8.0);

    // ---- 其他 ----
    card(ui, "其他", |ui| {
        setting_row(ui, "版本", |ui| {
            ui.label(
                RichText::new("ChartHub Desktop")
                    .size(11.5)
                    .monospace()
                    .color(pal::TEXT),
            );
        });
        setting_row(ui, "技术栈", |ui| {
            ui.label(
                RichText::new("Rust · egui · Reqwest")
                    .size(11.5)
                    .monospace()
                    .color(pal::FAINT),
            );
        });
        ui.add_space(2.0);
        setting_row(ui, "模拟 TapeHub 不可用", |ui| {
            if toggle_switch(ui, &mut app.settings.mock_tapehub_unavailable).changed() {
                app.on_settings_changed();
            }
        });
        note(ui, "测试开关：验证红色状态点与数据源不可用时的反馈");
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let danger = egui::Button::new(RichText::new("清空本地收藏").size(12.0).color(pal::UP))
                .fill(Color32::TRANSPARENT)
                .stroke(crate::charts::grid_chart::stroke(1.0, pal::BORDER2))
                .min_size(vec2(120.0, 26.0))
                .corner_radius(CornerRadius::same(3));
            if ui.add(danger).clicked() {
                app.clear_favorites();
            }
        });
        note(ui, "清空后收藏列表仍显示，但内容为空");
    });
}

// ---------------------------------------------------------------------------
// 卡片与行控件
// ---------------------------------------------------------------------------

/// 分节卡片：边框方框 + 内嵌节标题 + 内容。
fn card<R>(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui) -> R) {
    egui::Frame::NONE
        .stroke(crate::charts::grid_chart::stroke(1.0, pal::BORDER))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .corner_radius(CornerRadius::same(3))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(title.to_owned())
                    .size(10.5)
                    .color(pal::FAINT)
                    .strong(),
            );
            ui.add_space(4.0);
            add(ui);
        });
}

/// 设置行：标签居左、控件居右，同一水平线。
fn setting_row<R>(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui) -> R) {
    ui.horizontal(|ui| {
        ui.set_min_width(ui.available_width());
        ui.label(RichText::new(label.to_owned()).size(12.5).color(pal::TEXT));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            add(ui);
        });
    });
    ui.add_space(6.0);
}

/// 弱化说明小字。
fn note(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text.to_owned()).size(10.0).color(pal::FAINT));
}

/// 自绘拨动开关：36×20 圆角轨道 + 圆形滑块。
/// 值变化时通过 `mark_changed` 标记，调用方的 `.changed()` 才能感知。
fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = vec2(36.0, 20.0);
    let before = *on;
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
    }
    if before != *on {
        resp.mark_changed();
    }
    let hovered = resp.hovered();
    let p = ui.painter();
    let track = if *on {
        if hovered {
            pal::ACCENT
        } else {
            pal::ACCENT_DIM
        }
    } else if hovered {
        pal::BORDER2
    } else {
        pal::BORDER
    };
    p.rect_filled(rect, CornerRadius::same(10), track);
    if *on {
        p.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0, pal::ACCENT),
            egui::StrokeKind::Middle,
        );
    }
    let knob_x = if *on {
        rect.max.x - 12.0
    } else {
        rect.min.x + 12.0
    };
    let knob_color = if *on { pal::TEXT } else { pal::SUB };
    p.circle_filled(pos2(knob_x, rect.center().y), 7.0, knob_color);
    resp
}

/// 行情配色色块（圆角 + 描边）。
fn swatch(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(3), color);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(1.0, pal::BORDER2),
        egui::StrokeKind::Middle,
    );
}
