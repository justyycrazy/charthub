//! 右侧工作区：多标签栏、品种摘要栏、当前已应用配置与图表工具栏、
//! 绘图区与可隐藏的底部状态栏。

use egui::TextStyle;
use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, Layout, Margin, Rect, RichText, Sense,
};

use crate::app::ChartHubApp;
use crate::charts::point_figure::{PfDirection, REVERSAL_CHOICES};
use crate::model::market::{fmt_price, fmt_ts, ChartType, SourceId};
use crate::state::MAX_TABS;
use crate::theme::palette as pal;
use crate::ui::widgets::{chip, icon_button, paint_icon, status_dot, tool_button, Icon};

pub fn show(app: &mut ChartHubApp, ui: &mut egui::Ui) {
    tab_bar(app, ui);
    summary_bar(app, ui);
    toolbar(app, ui);
    // 上下/侧面板必须在 CentralPanel 之前声明，否则中央面板取走全部剩余
    // 空间后，底部面板只会得到零高度矩形而被裁剪。
    if app.settings.show_status_bar {
        status_bar(app, ui);
    }
    central_chart(app, ui);
}

// ---------------------------------------------------------------------------
// 多标签栏
// ---------------------------------------------------------------------------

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
                for i in 0..count {
                    let selected = i == app.active;
                    let title = app.tabs[i].title();
                    let tab_id = app.tabs[i].id;
                    let closable = count > 1;
                    ui.push_id(tab_id, |ui| {
                        // 标题与关闭按钮为一个整体：同一块可点击区域，
                        // 点击右侧 X 区域关闭标签，其余区域切换标签。
                        let (rect, resp) =
                            ui.allocate_exact_size(vec2(168.0, 23.0), Sense::click());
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
                        // 标题（裁剪到 X 区之前，避免重叠）。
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
                        // X 区
                        let x_rect = Rect::from_min_max(
                            pos2(rect.max.x - 20.0, rect.min.y + 2.0),
                            pos2(rect.max.x - 2.0, rect.max.y - 2.0),
                        );
                        let x_hovered = resp.hover_pos().is_some_and(|p| x_rect.contains(p));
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
                        if resp.clicked() {
                            if let Some(pos) = resp.interact_pointer_pos() {
                                if closable && x_rect.contains(pos) {
                                    close_idx = Some(i);
                                } else {
                                    switch_to = Some(i);
                                }
                            }
                        }
                    });
                }
                let can_new = count < MAX_TABS;
                if icon_button(
                    ui,
                    Icon::Plus,
                    vec2(24.0, 24.0),
                    false,
                    can_new,
                    "新建标签（最多 6 个）",
                )
                .clicked()
                    && can_new
                {
                    new_tab = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{count}/{MAX_TABS}"))
                            .size(10.5)
                            .monospace()
                            .color(pal::FAINT),
                    );
                });
            });
            if let Some(i) = switch_to {
                app.active = i;
            }
            if let Some(i) = close_idx {
                app.close_tab(i);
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
    name: String,
    code: String,
    market: String,
    segment: Option<&'static str>,
    exchange: Option<&'static str>,
    source_short: &'static str,
    starred: bool,
}

fn summary_snapshot(app: &ChartHubApp) -> Option<SummarySnap> {
    let applied = app.tabs[app.active].applied.as_ref()?;
    Some(SummarySnap {
        name: applied.name.clone(),
        code: applied.display_code.clone(),
        market: applied.market.clone(),
        segment: applied.segment.map(|seg| seg.label()),
        exchange: applied.exchange.map(|ex| ex.label()),
        source_short: applied.source.short(),
        starred: applied.is_favorite(&app.favorites),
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
                        ui.label(RichText::new("尚未应用配置").size(12.0).color(pal::FAINT));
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
                            false,
                            true,
                            if snap.starred {
                                "取消收藏当前图表类型"
                            } else {
                                "收藏当前图表类型"
                            },
                        );
                        if star_resp.clicked() {
                            app.toggle_favorite_current();
                        }

                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(snap.name.clone())
                                    .size(14.5)
                                    .strong()
                                    .color(pal::TEXT),
                            );
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(snap.code.clone())
                                        .size(10.5)
                                        .monospace()
                                        .color(pal::SUB),
                                );
                                ui.label(
                                    RichText::new(snap.market.clone())
                                        .size(10.5)
                                        .color(pal::FAINT),
                                );
                                if let Some(seg) = snap.segment {
                                    chip(ui, seg, pal::SUB);
                                }
                                if let Some(ex) = snap.exchange {
                                    chip(ui, ex, pal::SUB);
                                }
                                chip(ui, snap.source_short, pal::SUB);
                                chip(ui, "模拟数据", pal::WARN);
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
            let mut switch_to: Option<ChartType> = None;
            ui.horizontal(|ui| {
                // 左中右滑动控制按钮。
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for chart in crate::model::market::CHART_TYPES {
                        let selected = draft_chart == chart;
                        if tool_button(ui, chart.label(), selected, true, "").clicked() {
                            switch_to = Some(chart);
                        }
                    }
                });

                // 十字光标：独属于 K 线图，仅在选择 K线图时显示。
                if draft_chart == ChartType::Candlestick {
                    let crosshair = app.tabs[app.active].candle.crosshair;
                    if tool_button(ui, "十字", crosshair, true, "十字光标").clicked() {
                        app.tabs[app.active].candle.crosshair = !crosshair;
                    }
                }

                // 点数图 / 量数图：格值、转向值配置出现在切换控件之后。
                if draft_chart != ChartType::Candlestick {
                    ui.separator();
                    let box_error = app.tabs[app.active].pf.box_error.clone();
                    ui.label(
                        RichText::new("格值")
                            .size(11.5)
                            .color(if box_error.is_some() {
                                pal::UP
                            } else {
                                pal::SUB
                            }),
                    );
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut app.tabs[app.active].pf.box_input)
                            .hint_text("0=自动")
                            .font(TextStyle::Monospace)
                            .desired_width(64.0),
                    );
                    let resp = match box_error {
                        Some(err) => resp.on_hover_text(err),
                        None => resp.on_hover_text(
                            "0 或留空 = 自动（ATR(100) 按 2% 最大相对误差取整，不低于品种最小报价单位）",
                        ),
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
                                selected,
                                true,
                                format!("{rev} 格反转").as_str(),
                            )
                            .clicked()
                            {
                                app.tabs[app.active].pf.reversal = rev;
                            }
                        }
                    });
                    if draft_chart == ChartType::VolumeNumber {
                        let vp = app.tabs[app.active].pf.volume_pane;
                        if tool_button(ui, "量副图", vp, true, "列成交量副图").clicked() {
                            app.tabs[app.active].pf.volume_pane = !vp;
                        }
                    }
                }
            });
            if let Some(chart) = switch_to {
                if chart != draft_chart {
                    app.set_chart_type(chart);
                }
            }
        });
}

// ---------------------------------------------------------------------------
// 绘图区
// ---------------------------------------------------------------------------

fn central_chart(app: &mut ChartHubApp, ui: &mut egui::Ui) {
    egui::CentralPanel::no_frame()
        .frame(egui::Frame::NONE.fill(pal::BG).inner_margin(Margin::ZERO))
        .show(ui, |ui| {
            let interactive = !app.settings_open;
            let Some(applied) = app.tabs[app.active].applied.clone() else {
                draw_empty_state(ui);
                return;
            };
            let rect = ui.max_rect();
            match applied.chart_type {
                ChartType::Candlestick => {
                    let candles = applied.data.clone();
                    crate::charts::candle::draw_candles(
                        ui,
                        rect,
                        candles.as_ref(),
                        &mut app.tabs[app.active].candle,
                        applied.interval,
                        applied.precision,
                        interactive,
                    );
                }
                ChartType::PointFigure | ChartType::VolumeNumber => {
                    // 按 Tab 隔离交互 id：框选 / 右键菜单的 egui 状态不跨标签串用。
                    let tab_id = app.tabs[app.active].id;
                    ui.push_id(tab_id, |ui| {
                        let mode = crate::charts::point_figure::PfMode::from_chart_type(
                            applied.chart_type,
                        );
                        let Some(result) = app.pf_result_for_active() else {
                            let painter = ui.painter_at(rect);
                            let message = app
                                .last_pf_error
                                .clone()
                                .unwrap_or_else(|| "无法计算点数列".to_owned());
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
                            applied.precision,
                            interactive,
                        );
                    });
                }
            }
        });
}

fn draw_empty_state(ui: &mut egui::Ui) {
    let rect = ui.max_rect();
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::ZERO, pal::BG);
    let center = pos2(rect.center().x, rect.center().y - 20.0);
    icon_at(&painter, center, Icon::Chart, pal::BORDER2, 3.0);
    painter.text(
        pos2(rect.center().x, rect.center().y + 18.0),
        egui::Align2::CENTER_CENTER,
        "尚未应用图表配置",
        egui::FontId::proportional(13.5),
        pal::SUB,
    );
    painter.text(
        pos2(rect.center().x, rect.center().y + 40.0),
        egui::Align2::CENTER_CENTER,
        "在左侧配置品种与周期，点击「确认并绘图」",
        egui::FontId::proportional(11.0),
        pal::FAINT,
    );
}

fn icon_at(painter: &egui::Painter, center: egui::Pos2, icon: Icon, color: Color32, scale: f32) {
    let _ = scale;
    crate::ui::widgets::paint_icon(painter, center, icon, color);
}

// ---------------------------------------------------------------------------
// 底部状态栏
// ---------------------------------------------------------------------------

fn status_bar(app: &mut ChartHubApp, ui: &mut egui::Ui) {
    let applied = app.tabs[app.active].applied.clone();
    let pf_columns = if matches!(
        applied.as_ref().map(|a| a.chart_type),
        Some(ChartType::PointFigure | ChartType::VolumeNumber)
    ) {
        app.pf_result_for_active()
            .map(|r| r.columns.len())
            .unwrap_or(0)
    } else {
        0
    };
    let (source_text, provider_text, count_text, loaded_at, ok) = match &applied {
        Some(applied) => {
            let total = applied.data.len();
            let count_text = if applied.chart_type == ChartType::Candlestick {
                let shown = app.tabs[app.active].candle.visible_count.min(total);
                format!("数据 {total} · 显示 {shown}")
            } else {
                let mut text = format!("数据 {total} 根 · {pf_columns} 列");
                if let Some(m) = app.tabs[app.active].pf.measurement.as_ref() {
                    let arrow = if m.direction == PfDirection::Up {
                        "↑"
                    } else {
                        "↓"
                    };
                    let prices: Vec<String> = m
                        .targets
                        .iter()
                        .map(|t| fmt_price(t.price, applied.precision))
                        .collect();
                    text.push_str(&format!(" · 测量{arrow} 目标 {}", prices.join("/")));
                    if m.out_of_range {
                        text.push_str("（目标越界）");
                    }
                }
                text
            };
            let source_text = match applied.source {
                SourceId::TapeHub => "模拟 TapeHub".to_owned(),
                SourceId::LocalCsv => {
                    format!(
                        "本地数据 · {}",
                        applied.csv_file.clone().unwrap_or_default()
                    )
                }
            };
            (
                source_text,
                applied.provider.to_owned(),
                count_text,
                applied.loaded_at,
                app.mock.available || applied.source == SourceId::LocalCsv,
            )
        }
        None => (
            "未应用配置".to_owned(),
            "—".to_owned(),
            "—".to_owned(),
            0,
            true,
        ),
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
                status_dot(ui, ok, "模拟连接正常", "TapeHub 不可用");
                ui.label(
                    RichText::new(source_text)
                        .size(10.5)
                        .monospace()
                        .color(pal::SUB),
                );
                ui.label(RichText::new("·").size(10.5).color(pal::FAINT));
                ui.label(
                    RichText::new(provider_text)
                        .size(10.5)
                        .monospace()
                        .color(pal::FAINT),
                );
                ui.separator();
                ui.label(
                    RichText::new(count_text)
                        .size(10.5)
                        .monospace()
                        .color(pal::SUB),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let time_text = if loaded_at > 0 {
                        format!("更新 {} · UTC+8", fmt_ts(loaded_at, "%Y-%m-%d %H:%M:%S"))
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
    assert!(MAX_TABS == 6);
};
