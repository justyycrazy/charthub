//! 设置模态窗口：居中 540 逻辑宽，正文独立滚动，背后深色半透明遮罩。
//! 排版为标题栏、分节卡片（标签居左、控件居右）与
//! 底部操作栏。支持右上角关闭、完成按钮、Esc 与点击遮罩关闭；
//! 关闭后焦点返回设置按钮。

use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Layout, Rect, RichText, Sense, pos2, vec2,
};

use crate::app::ChartHubApp;
use crate::model::settings::{
    DEFAULT_TAPEHUB_URL, MAX_TAPEHUB_TIMEOUT_SECONDS, MIN_TAPEHUB_TIMEOUT_SECONDS,
};
use crate::theme::palette as pal;
use crate::ui::widgets::{Icon, icon_button, section_header};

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
    // ---- TapeHub ----
    card(ui, "TapeHub", |ui| {
        setting_row(ui, "TapeHub 地址", |ui| {
            let testing = app.tapehub_test.is_some();
            // right_to_left：先添加的控件居右（按钮在最右，输入框居其左）。
            let label = if testing { "测试中…" } else { "测试" };
            let test_btn = egui::Button::new(RichText::new(label).size(12.0).color(Color32::WHITE))
                .fill(pal::ACCENT_DIM)
                .stroke(crate::charts::grid_chart::stroke(1.0, pal::ACCENT))
                .min_size(vec2(64.0, 26.0))
                .corner_radius(CornerRadius::same(3));
            if ui.add_enabled(!testing, test_btn).clicked() {
                app.start_tapehub_test();
            }
            let edit = egui::TextEdit::singleline(&mut app.tapehub_url_draft)
                .desired_width(230.0)
                .font(egui::TextStyle::Monospace)
                .hint_text(DEFAULT_TAPEHUB_URL);
            let resp = ui.add(edit);
            if resp.lost_focus() {
                app.commit_tapehub_url();
            }
        });
        note(
            ui,
            "「测试」向该地址的 /health 发起连通性检查；失焦、点击测试或关闭设置时保存",
        );
        ui.add_space(12.0);
        setting_row(ui, "X-Api-Key", |ui| {
            let validating = app.tapehub_api_test.is_some();
            let can_validate = !validating && !app.tapehub_api_key_draft.is_empty();
            let label = if validating { "验证中…" } else { "验证" };
            let validate_btn =
                egui::Button::new(RichText::new(label).size(12.0).color(Color32::WHITE))
                    .fill(pal::ACCENT_DIM)
                    .stroke(crate::charts::grid_chart::stroke(1.0, pal::ACCENT))
                    .min_size(vec2(64.0, 26.0))
                    .corner_radius(CornerRadius::same(3));
            if ui.add_enabled(can_validate, validate_btn).clicked() {
                app.start_tapehub_api_test();
            }
            let edit = egui::TextEdit::singleline(&mut app.tapehub_api_key_draft)
                .desired_width(230.0)
                .font(egui::TextStyle::Monospace)
                .password(true)
                .hint_text("X-Api-Key");
            let resp = ui.add(edit);
            if resp.lost_focus() {
                app.commit_tapehub_api_key();
            }
        });
        note(
            ui,
            "非空时除 /health 外均携带；「验证」请求 /v1/capabilities，失焦或关闭设置时保存",
        );
        ui.add_space(12.0);
        setting_row(ui, "定时轮询", |ui| {
            let response = ui.add(
                egui::DragValue::new(&mut app.settings.tapehub_health_poll_seconds)
                    .range(0..=300)
                    .speed(1.0)
                    .suffix(" 秒"),
            );
            persist_numeric_setting(app, &response);
        });
        note(ui, "地址非空时后台轮询 /health；0 秒表示禁止轮询");
        ui.add_space(12.0);
        setting_row(ui, "数据查询超时", |ui| {
            let response = ui.add(
                egui::DragValue::new(&mut app.settings.tapehub_timeout_seconds)
                    .range(MIN_TAPEHUB_TIMEOUT_SECONDS..=MAX_TAPEHUB_TIMEOUT_SECONDS)
                    .speed(1.0)
                    .suffix(" 秒"),
            );
            persist_numeric_setting(app, &response);
        });
        note(ui, "仅影响图表确认请求；每页请求超时为 1～60 秒");
    });
}

fn persist_numeric_setting(app: &mut ChartHubApp, response: &egui::Response) {
    if response.changed() {
        if response.dragged() {
            app.on_settings_preview();
        } else {
            app.on_settings_changed();
        }
    }
    if response.drag_stopped() {
        app.on_settings_changed();
    }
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
            section_header(ui, title);
            add(ui);
        });
}

const SETTING_INDENT: f32 = 12.0;
const NOTE_INDENT: f32 = 24.0;

/// 仅缩进内容左侧，不改变右边界。
fn indented<R>(ui: &mut egui::Ui, amount: f32, add: impl FnOnce(&mut egui::Ui) -> R) {
    let mut max_rect = ui.available_rect_before_wrap();
    max_rect.min.x += amount;
    ui.scope_builder(egui::UiBuilder::new().max_rect(max_rect), add);
}

/// 设置行：标签居左、控件居右，同一水平线。
fn setting_row<R>(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui) -> R) {
    indented(ui, SETTING_INDENT, |ui| {
        ui.horizontal(|ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(label.to_owned()).size(12.5).color(pal::TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                add(ui);
            });
        });
    });
    ui.add_space(2.0);
}

/// 弱化说明小字。
fn note(ui: &mut egui::Ui, text: &str) {
    indented(ui, NOTE_INDENT, |ui| {
        ui.label(RichText::new(text.to_owned()).size(10.0).color(pal::FAINT));
    });
}
