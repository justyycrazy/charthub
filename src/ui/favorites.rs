//! 左侧“收藏夹”面板：按品种收藏（不再区分图表类型），搜索框与统一收藏列表。
//! 点击条目只载入草稿，确认后才绘图。

use egui::TextStyle;
use egui::{vec2, Align, Color32, CornerRadius, Layout, Margin, RichText};

use crate::app::ChartHubApp;
use crate::model::favorite::FavoriteChart;
use crate::model::market::AssetType;
use crate::theme::palette as pal;
use crate::ui::widgets::{icon_button, section_divider, section_header, Icon};

pub fn show(app: &mut ChartHubApp, ui: &mut egui::Ui) {
    let collapsed = app.panel_collapsed;
    egui::Panel::left("ch_panel_left")
        .exact_size(if collapsed { 26.0 } else { 280.0 })
        .resizable(false)
        .frame(
            egui::Frame::NONE
                .fill(pal::PANEL)
                .inner_margin(Margin::symmetric(10, 10)),
        )
        .show(ui, |ui| {
            if collapsed {
                ui.with_layout(Layout::top_down(Align::Center), |ui| {
                    ui.add_space(6.0);
                    if icon_button(
                        ui,
                        Icon::ChevronRight,
                        vec2(22.0, 22.0),
                        false,
                        true,
                        "展开功能面板",
                    )
                    .clicked()
                    {
                        app.panel_collapsed = false;
                    }
                });
                return;
            }

            ui.horizontal(|ui| {
                ui.label(RichText::new("收藏夹").size(14.0).strong().color(pal::TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(
                        ui,
                        Icon::ChevronLeft,
                        vec2(20.0, 20.0),
                        false,
                        true,
                        "收起功能面板",
                    )
                    .clicked()
                    {
                        app.panel_collapsed = true;
                    }
                });
            });
            section_divider(ui);

            egui::ScrollArea::vertical()
                .id_salt("left_favorites_scroll")
                .auto_shrink(false)
                .show(ui, |ui| {
                    body(app, ui);
                });
        });
}

fn body(app: &mut ChartHubApp, ui: &mut egui::Ui) {
    // ---- 搜索框 ----
    section_header(ui, "搜索");
    ui.add(
        egui::TextEdit::singleline(&mut app.favorites_query)
            .hint_text("搜索名称或代码…")
            .font(TextStyle::Monospace)
            .desired_width(f32::INFINITY),
    );
    section_divider(ui);

    // ---- 收藏列表（按品种）----
    let query = app.favorites_query.clone();
    let items: Vec<FavoriteChart> = app
        .favorites
        .filtered(&query)
        .into_iter()
        .cloned()
        .collect();

    egui::Frame::NONE
        .stroke(crate::charts::grid_chart::stroke(1.0, pal::BORDER))
        .inner_margin(Margin::same(8))
        .corner_radius(CornerRadius::same(3))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if items.is_empty() {
                ui.label(RichText::new("暂无收藏").size(11.0).color(pal::FAINT));
            } else {
                ui.add_space(4.0);
                let mut open_fav: Option<FavoriteChart> = None;
                let mut remove_fav: Option<FavoriteChart> = None;
                for fav in &items {
                    let asset =
                        crate::data::mock_tapehub::MockTapeHub::asset_of(&fav.instrument_id)
                            .unwrap_or(AssetType::Stock);
                    let info = crate::data::mock_tapehub::MockTapeHub::instrument_info(
                        asset,
                        &fav.instrument_id,
                    );
                    let code_display = crate::data::mock_tapehub::MockTapeHub::display_code(
                        asset,
                        &fav.instrument_id,
                    );
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(info.name.clone()).size(12.0).color(pal::TEXT));
                            ui.label(
                                RichText::new(format!("{code_display} · {}", info.market))
                                    .size(10.0)
                                    .monospace()
                                    .color(pal::FAINT),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if icon_button(
                                ui,
                                Icon::Trash,
                                vec2(18.0, 20.0),
                                false,
                                true,
                                "删除收藏",
                            )
                            .clicked()
                            {
                                remove_fav = Some(fav.clone());
                            }
                            if tool_open(ui).clicked() {
                                open_fav = Some(fav.clone());
                            }
                        });
                    });
                    ui.add_space(2.0);
                }
                if let Some(fav) = remove_fav {
                    app.remove_favorite(&fav);
                }
                if let Some(fav) = open_fav {
                    app.load_favorite(&fav);
                }
            }
        });
}

fn tool_open(ui: &mut egui::Ui) -> egui::Response {
    let button = egui::Button::new(RichText::new("打开").size(11.0).color(pal::TEXT))
        .fill(Color32::TRANSPARENT)
        .stroke(crate::charts::grid_chart::stroke(1.0, pal::BORDER2))
        .min_size(vec2(42.0, 22.0))
        .corner_radius(CornerRadius::same(3));
    ui.add(button).on_hover_text("载入草稿（确认前不改变主图）")
}
