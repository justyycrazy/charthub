//! 右侧工作区：多标签栏、品种摘要栏、当前已应用配置与图表工具栏、
//! 绘图区与底部状态栏。

use egui::TextStyle;
use egui::{
    Align, Align2, Color32, CornerRadius, Layout, Margin, Rect, RichText, Sense, pos2, vec2,
};

use crate::app::ChartHubApp;
use crate::charts::grid_chart::Interaction;
use crate::charts::point_figure::REVERSAL_CHOICES;
use crate::model::market::{ChartType, SourceId, fmt_price};
use crate::model::timestamp::{TsFormat, fmt_ts};
use crate::state::MAX_TABS;
use crate::theme::palette as pal;
use crate::ui::widgets::{Enabled, Icon, icon_button, paint_icon, tool_button};

pub fn show(app: &mut ChartHubApp, ui: &mut egui::Ui) {
    tab_bar(app, ui);
    summary_bar(app, ui);
    toolbar(app, ui);
    // 底部状态栏面板必须在 CentralPanel 之前声明，否则中央面板取走全部剩余
    // 空间后，底部面板只会得到零高度矩形而被裁剪。
    status_bar(app, ui);
    central_chart(app, ui);
}

// ---------------------------------------------------------------------------
// 多标签栏
// ---------------------------------------------------------------------------

const TAB_WIDTH: f32 = 168.0;
const TAB_STRIDE: f32 = 174.0;
const TAB_CONTROL_WIDTH: f32 = 24.0;
const TAB_CONTROL_GAP: f32 = 6.0;

fn tab_content_width(count: usize) -> f32 {
    if count == 0 {
        0.0
    } else {
        count as f32 * TAB_STRIDE - TAB_CONTROL_GAP
    }
}

fn ensure_tab_visible(scroll_x: &mut f32, index: usize, view_width: f32) {
    let first = index as f32 * TAB_STRIDE;
    let last = first + TAB_WIDTH;
    if first < *scroll_x {
        *scroll_x = first;
    } else if last > *scroll_x + view_width {
        *scroll_x = (last - view_width).max(0.0);
    }
}

fn tab_bar(app: &mut ChartHubApp, ui: &mut egui::Ui) {
    egui::Panel::top("ch_tabs")
        .exact_size(34.0)
        .frame(
            egui::Frame::NONE
                .fill(pal::BG)
                .inner_margin(Margin::symmetric(8, 5)),
        )
        .show(ui, |ui| {
            let mut switch_to: Option<usize> = None;
            let mut close_idx: Option<usize> = None;
            let mut new_tab = false;
            ui.horizontal(|ui| {
                let count = app.tabs.len();
                let can_new = app.can_create_tab();
                if icon_button(
                    ui,
                    Icon::Plus,
                    vec2(TAB_CONTROL_WIDTH, 24.0),
                    Enabled::from(can_new),
                    "打开新的标签页",
                )
                .clicked()
                    && can_new
                {
                    new_tab = true;
                }

                let available = ui.available_width().max(0.0);
                let content_width = tab_content_width(count);
                let overflow = content_width > available;
                let arrow_space = if overflow {
                    3.0 * TAB_CONTROL_GAP + 2.0 * TAB_CONTROL_WIDTH
                } else {
                    0.0
                };
                let scroll_width = (available - arrow_space).max(0.0);
                let max_scroll = (content_width - scroll_width).max(0.0);
                if (app.tab_view_width - scroll_width).abs() > 0.5 {
                    app.tab_view_width = scroll_width;
                    app.tab_scroll_x = app.tab_scroll_x.clamp(0.0, max_scroll);
                    ensure_tab_visible(&mut app.tab_scroll_x, app.active, scroll_width);
                }
                app.tab_scroll_x = app.tab_scroll_x.clamp(0.0, max_scroll);

                let output = ui.allocate_ui(vec2(scroll_width, 23.0), |ui| {
                    egui::ScrollArea::horizontal()
                        .id_salt("ch_tabs_scroll")
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                        .auto_shrink([false, false])
                        .horizontal_scroll_offset(app.tab_scroll_x)
                        .show(ui, |ui| {
                            for i in 0..count {
                                let selected = i == app.active;
                                let title = app.tabs[i].title();
                                let tab_id = app.tabs[i].id;
                                let closable = app.tabs[i].can_close(count);
                                ui.push_id(tab_id, |ui| {
                                    let (rect, resp) = ui
                                        .allocate_exact_size(vec2(TAB_WIDTH, 23.0), Sense::click());
                                    let hovered = resp.hovered();
                                    let bg = if selected {
                                        pal::ACCENT_BG
                                    } else if hovered {
                                        pal::HOVER_BG
                                    } else {
                                        Color32::TRANSPARENT
                                    };
                                    let p = ui.painter();
                                    p.rect_filled(rect, CornerRadius::same(3), bg);
                                    p.rect_stroke(
                                        rect,
                                        CornerRadius::same(3),
                                        crate::charts::grid_chart::stroke(
                                            1.0,
                                            if selected {
                                                pal::ACCENT_DIM
                                            } else {
                                                pal::BORDER
                                            },
                                        ),
                                        egui::StrokeKind::Middle,
                                    );
                                    let title_p = ui.painter_at(Rect::from_min_max(
                                        pos2(rect.min.x + 6.0, rect.min.y),
                                        pos2(rect.max.x - 20.0, rect.max.y),
                                    ));
                                    title_p.text(
                                        pos2(rect.min.x + 6.0, rect.center().y),
                                        Align2::LEFT_CENTER,
                                        title,
                                        egui::FontId::proportional(11.5),
                                        if selected { pal::TEXT } else { pal::SUB },
                                    );
                                    let x_rect = Rect::from_min_max(
                                        pos2(rect.max.x - 20.0, rect.min.y + 2.0),
                                        pos2(rect.max.x - 2.0, rect.max.y - 2.0),
                                    );
                                    let x_hovered =
                                        resp.hover_pos().is_some_and(|p| x_rect.contains(p));
                                    paint_icon(
                                        p,
                                        x_rect.center(),
                                        Icon::Close,
                                        if !closable {
                                            pal::FAINT
                                        } else if x_hovered {
                                            pal::TEXT
                                        } else {
                                            pal::SUB
                                        },
                                    );
                                    if resp.clicked()
                                        && let Some(pos) = resp.interact_pointer_pos()
                                    {
                                        if closable && x_rect.contains(pos) {
                                            close_idx = Some(i);
                                        } else {
                                            switch_to = Some(i);
                                        }
                                    }
                                });
                            }
                        })
                });
                app.tab_scroll_x = output.inner.state.clamped_offset().x.clamp(0.0, max_scroll);

                if overflow {
                    let can_left = app.tab_scroll_x > 0.5;
                    if icon_button(
                        ui,
                        Icon::ChevronLeft,
                        vec2(TAB_CONTROL_WIDTH, 24.0),
                        Enabled::from(can_left),
                        "向左滚动标签",
                    )
                    .clicked()
                        && can_left
                    {
                        app.tab_scroll_x = (app.tab_scroll_x - TAB_STRIDE).max(0.0);
                    }
                    let can_right = app.tab_scroll_x < max_scroll - 0.5;
                    if icon_button(
                        ui,
                        Icon::ChevronRight,
                        vec2(TAB_CONTROL_WIDTH, 24.0),
                        Enabled::from(can_right),
                        "向右滚动标签",
                    )
                    .clicked()
                        && can_right
                    {
                        app.tab_scroll_x = (app.tab_scroll_x + TAB_STRIDE).min(max_scroll);
                    }
                }
            });
            if let Some(i) = switch_to {
                app.active = i;
                ensure_tab_visible(&mut app.tab_scroll_x, i, app.tab_view_width);
            }
            if let Some(i) = close_idx {
                app.close_tab(i);
                app.tab_scroll_x = app.tab_scroll_x.max(0.0);
                ensure_tab_visible(&mut app.tab_scroll_x, app.active, app.tab_view_width);
            }
            if new_tab {
                app.new_tab();
            }
        });
}

// ---------------------------------------------------------------------------
// 品种摘要栏
// ---------------------------------------------------------------------------

struct SummarySnap {
    code: String,
    period: String,
    data_notice: Option<String>,
    starred: bool,
    /// 收藏星标是否可用：收藏夹仅支持 TapeHub 数据源，本地文件导入禁用。
    star_enabled: bool,
}

fn summary_snapshot(app: &ChartHubApp) -> Option<SummarySnap> {
    let applied = app.tabs[app.active].applied.as_ref()?;
    Some(SummarySnap {
        code: applied.display_code.clone(),
        period: applied.period_label(),
        data_notice: applied.data_notice.clone(),
        starred: applied.is_favorite(&app.favorites),
        star_enabled: applied.source == SourceId::TapeHub,
    })
}

fn summary_bar(app: &mut ChartHubApp, ui: &mut egui::Ui) {
    let snap = summary_snapshot(app);
    egui::Panel::top("ch_summary")
        .exact_size(62.0)
        .frame(
            egui::Frame::NONE
                .fill(pal::PANEL)
                .inner_margin(Margin::symmetric(12, 8)),
        )
        .show(ui, |ui| {
            match snap {
                None => {
                    ui.centered_and_justified(|ui| {
                        ui.label(RichText::new("未导入数据").size(12.0).color(pal::FAINT));
                    });
                }
                Some(snap) => {
                    ui.horizontal(|ui| {
                        // 收藏星标：已收藏为金黄色实心，未收藏为空心。
                        let star_icon = if snap.starred {
                            Icon::StarFilled
                        } else {
                            Icon::Star
                        };
                        let star_resp = icon_button(
                            ui,
                            star_icon,
                            vec2(28.0, 36.0),
                            Enabled::from(snap.star_enabled),
                            if !snap.star_enabled {
                                "收藏夹仅支持 TapeHub 数据源"
                            } else if snap.starred {
                                "取消收藏当前查询配置"
                            } else {
                                "收藏当前查询配置"
                            },
                        );
                        if snap.star_enabled && star_resp.clicked() {
                            app.toggle_favorite_current();
                        }

                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(snap.code.clone())
                                    .size(14.5)
                                    .strong()
                                    .color(pal::TEXT),
                            );
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(snap.period.clone())
                                        .size(10.5)
                                        .monospace()
                                        .color(pal::SUB),
                                );
                                if let Some(notice) = snap.data_notice {
                                    ui.label(
                                        RichText::new("数据可能不完整").size(10.0).color(pal::WARN),
                                    )
                                    .on_hover_text(notice);
                                }
                            });
                        });
                    });
                }
            }
        });
}

// ---------------------------------------------------------------------------
// 工具栏：模式行（图表类型切换 + 点数/量数参数）
// ---------------------------------------------------------------------------

fn toolbar(app: &mut ChartHubApp, ui: &mut egui::Ui) {
    mode_row(app, ui);
}

/// 模式行：左中右图表类型切换控件（左 K线图 / 中 点数图 / 右 量数图）。
/// 十字光标独属于 K 线图（仅在选择 K线图时显示）；
/// 选择点数图或量数图时，其后出现格值与转向值配置。
fn mode_row(app: &mut ChartHubApp, ui: &mut egui::Ui) {
    let draft_chart = app.tabs[app.active].draft.chart_type;
    egui::Panel::top("ch_toolbar_mode")
        .exact_size(38.0)
        .frame(
            egui::Frame::NONE
                .fill(pal::PANEL)
                .inner_margin(Margin::symmetric(10, 6)),
        )
        .show(ui, |ui| {
            let tab_id = app.tabs[app.active].id;
            ui.push_id(tab_id, |ui| {
                let mut switch_to: Option<ChartType> = None;
                ui.horizontal(|ui| {
                    // 左中右滑动控制按钮。
                    ui.scope(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for chart in crate::model::market::CHART_TYPES {
                            let selected = draft_chart == chart;
                            if tool_button(ui, chart.label(), selected.into(), "").clicked() {
                                switch_to = Some(chart);
                            }
                        }
                    });

                    // 十字光标：独属于 K 线图，仅在选择 K线图时显示。
                    if draft_chart == ChartType::Candlestick {
                        let crosshair = app.tabs[app.active].candle.crosshair;
                        if tool_button(ui, "十字", crosshair.into(), "十字光标").clicked() {
                            app.tabs[app.active].candle.crosshair = !crosshair;
                        }
                    }

                    // 点数图 / 量数图：格值、转向值配置出现在切换控件之后。
                    if draft_chart != ChartType::Candlestick {
                        ui.separator();
                        ui.label(RichText::new("格值").size(11.5).color(
                            if app.tabs[app.active].pf.box_error.is_some() {
                                pal::UP
                            } else {
                                pal::SUB
                            },
                        ));
                        // 输入框为空时提示自动算出的格值（来自缓存的点数列结果，
                        // 留空时 box_value = 0，结果里的格值即自动格值）。
                        let hint = if app.tabs[app.active].pf.box_value == 0.0 {
                            let precision = app.tabs[app.active]
                                .applied
                                .as_ref()
                                .map(|a| a.precision)
                                .unwrap_or(2);
                            app.pf_result_for_active()
                                .map(|r| fmt_price(r.box_value, precision))
                                .unwrap_or_else(|| "自动".to_owned())
                        } else {
                            "自动".to_owned()
                        };
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut app.tabs[app.active].pf.box_input)
                                .hint_text(hint)
                                .font(TextStyle::Monospace)
                                .desired_width(64.0),
                        );
                        let resp = match app.tabs[app.active].pf.box_error.as_deref() {
                            Some(error) => resp.on_hover_text(error),
                            None => resp.on_hover_text("留空则采用自动格值"),
                        };
                        if resp.changed() {
                            app.tabs[app.active].pf.update_box_from_input();
                        }
                        ui.label(RichText::new("转向值").size(11.5).color(pal::SUB));
                        ui.scope(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for rev in REVERSAL_CHOICES {
                                let selected = app.tabs[app.active].pf.reversal == rev;
                                if tool_button(
                                    ui,
                                    &rev.to_string(),
                                    selected.into(),
                                    format!("{rev} 格反转").as_str(),
                                )
                                .clicked()
                                {
                                    app.tabs[app.active].pf.reversal = rev;
                                }
                            }
                        });
                    }
                });
                if let Some(chart) = switch_to
                    && chart != draft_chart
                {
                    app.set_chart_type(chart);
                }
            });
        });
}

// ---------------------------------------------------------------------------
// 绘图区
// ---------------------------------------------------------------------------

/// 空白绘图区的成因：正在等待行情，或当前标签还没有数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EmptyReason {
    Loading,
    NoData,
}

/// 绘制当前图表所需的最小快照：几个 `Copy` 字段加上 K 线缓冲区的句柄，
/// 避免为了绕开借用而整份克隆 `AppliedChart`。
struct ChartFrame {
    chart_type: ChartType,
    precision: u32,
    data: std::sync::Arc<Vec<crate::model::market::Candle>>,
    format: crate::charts::candle::CandleFormat,
}

impl ChartFrame {
    fn new(applied: &crate::state::AppliedChart) -> Self {
        Self {
            chart_type: applied.chart_type,
            precision: applied.precision,
            data: applied.data.clone(),
            format: crate::charts::candle::CandleFormat {
                interval: applied.interval,
                time_precision: applied.time_precision,
                precision: applied.precision,
            },
        }
    }
}

fn central_chart(app: &mut ChartHubApp, ui: &mut egui::Ui) {
    egui::CentralPanel::no_frame()
        .frame(egui::Frame::NONE.fill(pal::BG).inner_margin(Margin::ZERO))
        .show(ui, |ui| {
            let interaction = if app.settings_open {
                Interaction::Disabled
            } else {
                Interaction::Enabled
            };
            let Some(frame) = app.tabs[app.active].applied.as_ref().map(ChartFrame::new) else {
                let loading = app.market_loading_current();
                draw_empty_state(
                    ui,
                    if loading {
                        EmptyReason::Loading
                    } else {
                        EmptyReason::NoData
                    },
                );
                return;
            };
            let rect = ui.max_rect();
            match frame.chart_type {
                ChartType::Candlestick => {
                    crate::charts::candle::draw_candles(
                        ui,
                        rect,
                        frame.data.as_slice(),
                        &mut app.tabs[app.active].candle,
                        frame.format,
                        interaction,
                    );
                }
                ChartType::PointFigure | ChartType::VolumeNumber => {
                    // 按 Tab 隔离交互 id：框选 / 右键菜单的 egui 状态不跨标签串用。
                    let tab_id = app.tabs[app.active].id;
                    ui.push_id(tab_id, |ui| {
                        let mode =
                            crate::charts::point_figure::PfMode::from_chart_type(frame.chart_type);
                        let Some(result) = app.pf_result_for_active() else {
                            let painter = ui.painter_at(rect);
                            let message = app
                                .last_pf_error
                                .as_deref()
                                .unwrap_or("无法计算点数列")
                                .to_owned();
                            painter.text(
                                rect.center(),
                                Align2::CENTER_CENTER,
                                message,
                                egui::FontId::proportional(13.0),
                                pal::SUB,
                            );
                            return;
                        };
                        crate::charts::point_figure::draw_pf(
                            ui,
                            rect,
                            &result,
                            mode,
                            &mut app.tabs[app.active].pf,
                            frame.precision,
                            interaction,
                        );
                    });
                }
            }
        });
}

fn draw_empty_state(ui: &mut egui::Ui, reason: EmptyReason) {
    let rect = ui.max_rect();
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::ZERO, pal::BG);
    let center = pos2(rect.center().x, rect.center().y - 20.0);
    crate::ui::widgets::paint_icon(&painter, center, Icon::Chart, pal::BORDER2);
    let message = match reason {
        EmptyReason::Loading => "正在获取 TapeHub 数据",
        EmptyReason::NoData => "未导入数据",
    };
    painter.text(
        pos2(rect.center().x, rect.center().y + 18.0),
        egui::Align2::CENTER_CENTER,
        message,
        egui::FontId::proportional(13.5),
        pal::SUB,
    );
    if reason == EmptyReason::Loading {
        painter.text(
            pos2(rect.center().x, rect.center().y + 40.0),
            egui::Align2::CENTER_CENTER,
            "请求在后台执行，可继续编辑其他标签",
            egui::FontId::proportional(11.0),
            pal::FAINT,
        );
    }
}

// ---------------------------------------------------------------------------
// 底部状态栏
// ---------------------------------------------------------------------------

fn status_bar(app: &mut ChartHubApp, ui: &mut egui::Ui) {
    // 状态栏不修改任何状态，直接借用当前标签，不克隆 AppliedChart。
    let (status_text, loaded_at) = match app.tabs[app.active].applied.as_ref() {
        Some(applied) => (applied.status_label(), applied.loaded_at),
        None => ("未导入数据".to_owned(), 0),
    };
    egui::Panel::bottom("ch_status")
        .exact_size(26.0)
        .frame(
            egui::Frame::NONE
                .fill(pal::PANEL)
                .inner_margin(Margin::symmetric(10, 4)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(status_text)
                        .size(10.5)
                        .monospace()
                        .color(pal::SUB),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let time_text = if loaded_at > 0 {
                        format!("更新 {} · UTC+8", fmt_ts(loaded_at, TsFormat::Second))
                    } else {
                        "UTC+8".to_owned()
                    };
                    ui.label(
                        RichText::new(time_text)
                            .size(10.5)
                            .monospace()
                            .color(pal::FAINT),
                    );
                });
            });
        });
}

const _: () = {
    assert!(MAX_TABS == 99);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_content_width_includes_gaps_between_tabs() {
        assert_eq!(tab_content_width(0), 0.0);
        assert_eq!(tab_content_width(1), TAB_WIDTH);
        assert_eq!(tab_content_width(6), 1038.0);
    }

    #[test]
    fn active_tab_is_scrolled_into_view() {
        let mut scroll = 300.0;
        ensure_tab_visible(&mut scroll, 0, 300.0);
        assert_eq!(scroll, 0.0);

        let mut scroll = 0.0;
        ensure_tab_visible(&mut scroll, 3, 300.0);
        assert_eq!(scroll, 390.0);

        let mut scroll = 400.0;
        ensure_tab_visible(&mut scroll, 2, 300.0);
        assert_eq!(scroll, 348.0);
    }
}
