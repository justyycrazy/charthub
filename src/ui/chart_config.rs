//! 左侧“图表分析”面板：品种代码、时间周期、数据源、数据资产与交易所，
//! 各分区以分隔线划分。周期「未定义」档位不在可选行中，仅本地数据文件
//! 无法识别周期时以禁用形式显示。图表类型已移至右侧工具栏的左中右切换控件。

use chrono::Datelike;
use egui::TextStyle;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, Rect, RichText, Sense, pos2, vec2,
};

use crate::app::ChartHubApp;
use crate::model::market::{ASSET_TYPES, Exchange, IntervalId, MarketSegment};
use crate::theme::palette as pal;
use crate::ui::widgets::{
    Enabled, Icon, MenuEntry, chip, icon_button, icon_button_at, paint_icon, popup_menu_entry,
    section_divider, section_header, status_dot_colored, tool_button,
};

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
                        Enabled::Yes,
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
                ui.label(
                    RichText::new("图表分析")
                        .size(14.0)
                        .strong()
                        .color(pal::TEXT),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(
                        ui,
                        Icon::ChevronLeft,
                        vec2(20.0, 20.0),
                        Enabled::Yes,
                        "收起功能面板",
                    )
                    .clicked()
                    {
                        app.panel_collapsed = true;
                    }
                });
            });
            // 标题下方分隔线。
            section_divider(ui);

            egui::ScrollArea::vertical()
                .id_salt("left_chart_scroll")
                .auto_shrink(false)
                .show(ui, |ui| {
                    let tab_id = app.tabs[app.active].id;
                    ui.push_id(tab_id, |ui| body(app, ui));
                });
        });
}

fn body(app: &mut ChartHubApp, ui: &mut egui::Ui) {
    let csv_pending = app.tabs[app.active].draft.pending_csv.is_some();

    // ---- 1. 品种代码 ----
    section_header(ui, "品种代码");
    if csv_pending {
        let mut display = app.tabs[app.active]
            .draft
            .pending_csv
            .as_ref()
            .map(|p| p.filename.clone())
            .unwrap_or_default();
        ui.add_enabled(
            false,
            egui::TextEdit::singleline(&mut display)
                .font(TextStyle::Monospace)
                .desired_width(f32::INFINITY),
        )
        .on_disabled_hover_text("已导入数据文件，清除后可重新输入");
    } else {
        let resolving = app.instrument_resolving_current();
        let query_enabled = !app.tabs[app.active].draft.code.is_empty() && !resolving;
        let popup_id = ui.make_persistent_id(("instrument_candidates", app.tabs[app.active].id));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let edit_width = (ui.available_width() - 26.0).max(40.0);
            let resp = ui.add_enabled(
                !resolving,
                egui::TextEdit::singleline(&mut app.tabs[app.active].draft.code)
                    .hint_text("请输入品种代码")
                    .font(TextStyle::Monospace)
                    .desired_width(edit_width),
            );
            if resp.changed() {
                let raw = app.tabs[app.active].draft.code.clone();
                app.tabs[app.active].draft.set_code(&raw);
                app.clear_instrument_candidates();
                egui::Popup::close_id(ui.ctx(), popup_id);
            }
            let query = icon_button(
                ui,
                Icon::Search,
                vec2(22.0, 22.0),
                Enabled::from(query_enabled),
                if resolving {
                    "正在查询 TapeHub 标准码"
                } else {
                    "查询 TapeHub 标准码"
                },
            );
            if query.clicked() {
                app.start_instrument_resolve();
                egui::Popup::open_id(ui.ctx(), popup_id);
            }
            let popup_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
            let candidates = if popup_open {
                app.instrument_candidates_current().to_vec()
            } else {
                Vec::new()
            };
            let resolving = app.instrument_resolving_current();
            let popup_frame = egui::Frame::popup(ui.style());
            let horizontal_margin = popup_frame.inner_margin.left + popup_frame.inner_margin.right;
            let content_width = (resp.rect.width() - f32::from(horizontal_margin)).max(0.0);
            egui::Popup::new(popup_id, ui.ctx().clone(), &resp, resp.layer_id)
                .kind(egui::PopupKind::Menu)
                .layout(egui::Layout::top_down_justified(egui::Align::Min))
                .frame(popup_frame)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .open_memory(None)
                .width(resp.rect.width())
                .gap(4.0)
                .show(|ui| {
                    ui.set_min_width(content_width);
                    ui.set_max_width(content_width);
                    if resolving {
                        ui.label(RichText::new("正在查询…").size(11.5).color(pal::SUB));
                        return;
                    }
                    if candidates.is_empty() {
                        ui.label(RichText::new("没有匹配候选").size(11.5).color(pal::FAINT));
                        return;
                    }
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .show(ui, |ui| {
                            for candidate in candidates {
                                let detail = candidate.asset_type.as_deref().unwrap_or("未指定");
                                let text = RichText::new(format!(
                                    "{} · {} · {detail}",
                                    candidate.instrument, candidate.market
                                ))
                                .size(11.0)
                                .monospace()
                                .color(pal::TEXT);
                                let button = egui::Button::new(text)
                                    .wrap_mode(egui::TextWrapMode::Truncate)
                                    .fill(Color32::TRANSPARENT)
                                    .min_size(vec2(ui.available_width(), 24.0));
                                if ui.add(button).clicked() {
                                    app.apply_instrument_selection(candidate);
                                    ui.close();
                                }
                            }
                        });
                });
        });
    }
    section_divider(ui);

    // ---- 2. 时间周期：日内一行，日 / 周 / 月一行（「未定义」不在可选行，
    //      仅本地文件无法识别周期时以禁用形式出现）----
    section_header(ui, "时间周期");
    if csv_pending {
        // 本地文件周期由导入时起始几根 K 线的相邻间隔推断；无法识别时显示为禁用的
        // 「未定义」标签，文件名后缀只参与 MT 品种代码剥离。
        let interval = app.tabs[app.active]
            .draft
            .pending_csv
            .as_ref()
            .map(|pending| pending.interval)
            .unwrap_or(IntervalId::Custom);
        chip(ui, interval.label(), pal::SUB);
    } else {
        interval_row(app, ui, &IntervalId::INTRADAY_ROW);
        interval_row(app, ui, &IntervalId::CALENDAR_ROW);
    }
    section_divider(ui);

    // ---- 3. 日期范围：开始 / 结束两个日历选择框（含端点；TapeHub 均须选择）----
    // 本地数据文件路径下日期为文件首末 K 线日期，控件禁用只读展示。
    section_header(ui, "日期范围");
    {
        let draft = &mut app.tabs[app.active].draft;
        let f0 = draft.date_from;
        // 本地数据文件路径下日期由文件决定，只读展示。
        let editing = Enabled::from(!csv_pending);
        calendar_row(
            ui,
            "ch_date_from",
            "开始日期",
            &mut draft.date_from,
            editing,
        );
        ui.add_space(4.0);
        calendar_row(ui, "ch_date_to", "结束日期", &mut draft.date_to, editing);
        // 保持开始 ≤ 结束：谁刚被改动，另一个就向它钳制。
        if let (Some(f), Some(t)) = (draft.date_from, draft.date_to)
            && f > t
        {
            if draft.date_from != f0 {
                draft.date_to = Some(f);
            } else {
                draft.date_from = Some(t);
            }
        }
    }
    section_divider(ui);

    // ---- 4. 数据源：本地数据文件行 + TapeHub 状态行（各自方框，状态点在文字前方；
    //      本地文件导入后 TapeHub 行隐藏，仅剩数据文件行）----
    section_header(ui, "数据源");
    // 本地数据文件行：状态点恒为绿色（本地文件始终可用）。
    egui::Frame::NONE
        .stroke(crate::charts::grid_chart::stroke(1.0, pal::BORDER))
        .inner_margin(Margin::symmetric(8, 6))
        .corner_radius(CornerRadius::same(3))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                // 本地文件始终可用：状态点恒为绿色。
                status_dot_colored(ui, pal::DOWN, "可用");
                ui.add_space(2.0);
                ui.label(
                    RichText::new("数据文件")
                        .size(12.5)
                        .monospace()
                        .color(pal::TEXT),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let busy = app.dialog.is_some();
                    // 箭头按钮：点击弹出导入格式菜单（无悬停提示）。
                    let arrow = icon_button(
                        ui,
                        Icon::ChevronRight,
                        vec2(20.0, 20.0),
                        Enabled::from(!busy),
                        "",
                    );
                    egui::Popup::menu(&arrow).show(|ui| {
                        ui.set_min_width(110.0);
                        for format in crate::app::ImportFormat::ALL {
                            if popup_menu_entry(ui, format.label(), MenuEntry::Normal).clicked() {
                                app.start_csv_import(format);
                                ui.close();
                            }
                        }
                    });
                    let has_pending = app.tabs[app.active].draft.pending_csv.is_some();
                    if has_pending
                        && icon_button(ui, Icon::Close, vec2(18.0, 20.0), Enabled::Yes, "清除")
                            .clicked()
                    {
                        app.clear_pending_csv();
                    }
                });
            });
        });
    ui.add_space(4.0);
    // TapeHub 行：右侧箭头始终可打开数据通道单选菜单。
    // 本地数据文件导入后隐藏：数据源唯一，只剩数据文件行。
    if !csv_pending {
        egui::Frame::NONE
            .stroke(crate::charts::grid_chart::stroke(1.0, pal::BORDER))
            .inner_margin(Margin::symmetric(8, 6))
            .corner_radius(CornerRadius::same(3))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    status_dot_colored(ui, app.tapehub_status.color(), app.tapehub_status.label());
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new("TapeHub")
                            .size(12.5)
                            .monospace()
                            .color(pal::TEXT),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let arrow =
                            icon_button(ui, Icon::ChevronRight, vec2(20.0, 20.0), Enabled::Yes, "");
                        egui::Popup::menu(&arrow).show(|ui| {
                            ui.set_min_width(110.0);
                            // auto 在分隔符之前，其余通道在下方。
                            for (index, feed) in crate::app::TAPEHUB_FEEDS.iter().enumerate() {
                                if index == 1 {
                                    ui.separator();
                                }
                                let selected = app.tabs[app.active].draft.feed == *feed;
                                let entry = if selected {
                                    MenuEntry::Selected
                                } else {
                                    MenuEntry::Normal
                                };
                                if popup_menu_entry(ui, feed, entry).clicked() {
                                    app.tabs[app.active].draft.feed = (*feed).to_owned();
                                    ui.close();
                                }
                            }
                        });
                    });
                });
            });
    }
    // 数据源行以下内容（分隔线 / 资产类型 / 交易所 / 确认按钮）仅 TapeHub 路径需要；
    // 本地文件导入后已自动绘图，无需再确认。
    if !csv_pending {
        section_divider(ui);
    }

    // ---- 5. 数据资产：选择资产后才出现对应市场分段。----
    if !csv_pending {
        section_header(ui, "资产类型");
        let current_asset = app.tabs[app.active].draft.asset_type;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for asset in ASSET_TYPES {
                let selected = current_asset == Some(asset);
                if tool_button(ui, asset.label(), selected.into(), "").clicked() {
                    app.select_data_asset(asset);
                }
            }
        });

        if let Some(asset) = current_asset {
            for group in MarketSegment::groups_for(asset) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for seg in *group {
                        let selected = app.tabs[app.active].draft.segment == Some(*seg);
                        if tool_button(ui, seg.label(), selected.into(), "").clicked() {
                            app.select_segment(*seg);
                        }
                    }
                });
            }
        }
        section_divider(ui);
    }

    // ---- 6. 交易所：股票/期货须先选分段；外汇/加密固定 GLOBAL。----
    let exchange_visible = match app.tabs[app.active].draft.asset_type {
        Some(
            crate::model::market::AssetType::Stock | crate::model::market::AssetType::Commodity,
        ) => app.tabs[app.active].draft.segment.is_some(),
        Some(crate::model::market::AssetType::Forex | crate::model::market::AssetType::Crypto) => {
            true
        }
        None => false,
    };
    if !csv_pending && exchange_visible {
        section_header(ui, "交易所");
        let rows = match app.tabs[app.active].draft.segment {
            Some(seg) => Exchange::rows_for_segment(seg),
            None => Exchange::global_rows(),
        };
        for group in rows {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for ex in *group {
                    let selected = app.tabs[app.active].draft.exchange == Some(*ex);
                    if tool_button(ui, ex.label(), selected.into(), "").clicked() {
                        app.tabs[app.active].draft.exchange = Some(*ex);
                    }
                }
            });
        }
    }

    // ---- 7. 确认（仅 TapeHub 路径显示；本地文件导入后已自动绘图）----
    if csv_pending {
        return;
    }
    let loading = app.market_loading_current();
    let confirmation_error = app.tabs[app.active].draft.confirmation_error();
    let enabled = !loading && confirmation_error.is_none();
    ui.add_space(20.0);
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
    let p = ui.painter();
    let fill = if !enabled {
        pal::ACCENT_DIM.gamma_multiply(0.4)
    } else if resp.hovered() {
        pal::ACCENT
    } else {
        pal::ACCENT_DIM
    };
    let stroke_color = if enabled {
        pal::ACCENT
    } else {
        pal::ACCENT_DIM.gamma_multiply(0.5)
    };
    p.rect_filled(rect, CornerRadius::same(3), fill);
    p.rect_stroke(
        rect,
        CornerRadius::same(3),
        crate::charts::grid_chart::stroke(1.0, stroke_color),
        egui::StrokeKind::Middle,
    );
    p.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        if loading { "获取中…" } else { "确认" },
        egui::FontId::proportional(12.5),
        if enabled {
            Color32::WHITE
        } else {
            Color32::WHITE.gamma_multiply(0.45)
        },
    );
    if loading {
        resp.on_hover_text("正在获取 TapeHub 数据");
    } else if let Some(message) = confirmation_error {
        resp.on_hover_text(message);
    } else if resp.clicked() {
        // 失败原因已由 apply_config 以提示弹出。
        let _ = app.apply_config();
    }
}

/// 一行周期切换按钮（可选行不含「未定义」档位）。
fn interval_row(app: &mut ChartHubApp, ui: &mut egui::Ui, intervals: &[IntervalId]) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        for interval in intervals {
            let selected = app.tabs[app.active].draft.interval == Some(*interval);
            if tool_button(ui, interval.label(), selected.into(), "").clicked() {
                app.tabs[app.active].draft.select_interval(*interval);
            }
        }
    });
}

// ---------------------------------------------------------------------------
// 日历选择框
// ---------------------------------------------------------------------------

/// 日历选择框行：方框显示占位或当前日期，点击弹出月历；有值时右侧可清除。
/// 禁用态（本地数据文件路径）：仍显示具体日期，但不可清除、不可弹出月历选择。
fn calendar_row(
    ui: &mut egui::Ui,
    id_salt: &str,
    placeholder: &str,
    value: &mut Option<chrono::NaiveDate>,
    enabled: Enabled,
) {
    let enabled = enabled == Enabled::Yes;
    let id = ui.make_persistent_id(("ch_calendar", id_salt));
    let set = value.is_some();
    let text = match value {
        Some(d) => format!("{}  {}", placeholder, d.format("%Y-%m-%d")),
        None => placeholder.to_owned(),
    };
    let color = if !enabled {
        pal::SUB
    } else if set {
        pal::TEXT
    } else {
        pal::FAINT
    };
    let mut popup_resp: Option<egui::Response> = None;
    egui::Frame::NONE
        .stroke(crate::charts::grid_chart::stroke(1.0, pal::BORDER))
        .inner_margin(Margin::symmetric(8, 4))
        .corner_radius(CornerRadius::same(3))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            // 禁用态只读：不注册点击，行内也不出现清除区与弹窗。
            let (rect, mut resp) = ui.allocate_exact_size(
                vec2(ui.available_width(), 24.0),
                if enabled {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            ui.painter().text(
                pos2(rect.min.x + 4.0, rect.center().y),
                Align2::LEFT_CENTER,
                text,
                FontId::monospace(12.0),
                color,
            );
            if enabled {
                let mut hovered_clear = false;
                if set {
                    // 清除区位于行末；命中清除时不再触发行本身的打开行为。
                    let clear_rect =
                        Rect::from_min_max(pos2(rect.max.x - 22.0, rect.min.y), rect.max);
                    let clear = ui.interact(clear_rect, id.with("clear"), Sense::click());
                    paint_icon(
                        ui.painter(),
                        clear_rect.center(),
                        Icon::Close,
                        if clear.hovered() { pal::TEXT } else { pal::SUB },
                    );
                    if clear.clicked() {
                        *value = None;
                    }
                    hovered_clear = clear.hovered();
                    if hovered_clear {
                        clear.on_hover_text("清除日期");
                    }
                }
                if !hovered_clear {
                    resp = resp.on_hover_text("点击选择日期");
                }
                popup_resp = Some(resp);
            } else {
                resp.on_hover_text("日期范围由数据文件决定，不可修改");
            }
        });
    if let Some(resp) = popup_resp {
        // 固定弹窗宽度（7 列 × 26 + 列距 ≈ 194 + 边距），避免内容自适应
        // 与撑满布局互相反馈导致弹窗逐帧变宽；点击弹窗内部不关闭，
        // 仅点击外部（如切换月份、空白处）时保持打开。
        egui::Popup::from_toggle_button_response(&resp)
            .width(216.0)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                if let Some(d) = calendar_popup(ui, id, *value) {
                    *value = Some(d);
                    ui.close();
                }
            });
    }
}

/// 日历网格总宽：7 列 × 26 + 6 × 列距 2。
const CALENDAR_GRID_W: f32 = 7.0 * 26.0 + 6.0 * 2.0;

/// 月历弹窗：年月导航 + 星期表头 + 日格（周一起始）。返回本次点选的日期。
fn calendar_popup(
    ui: &mut egui::Ui,
    id: egui::Id,
    current: Option<chrono::NaiveDate>,
) -> Option<chrono::NaiveDate> {
    // 今天按 UTC+8（与数据 / 状态栏日期口径一致）。
    let today = crate::model::market::today_utc8();
    let (y0, m0) = current
        .map(|d| (d.year(), d.month()))
        .unwrap_or((today.year(), today.month()));
    let (mut year, mut month) = ui.memory_mut(|m| {
        *m.data
            .get_temp_mut_or_insert_with(id.with("ym"), || (y0, m0))
    });

    // 导航行整体一次分配为固定尺寸区域，两个箭头精确贴齐日格区左右
    // 边界（与弹窗边框等距），标题在两箭头之间绝对居中；不使用任何
    // 依赖剩余可用宽度的撑满布局。
    let (row_rect, _) = ui.allocate_exact_size(vec2(CALENDAR_GRID_W, 22.0), Sense::hover());
    let prev_rect = Rect::from_min_size(row_rect.min, vec2(22.0, 22.0));
    let next_rect = Rect::from_min_max(pos2(row_rect.max.x - 22.0, row_rect.min.y), row_rect.max);
    if icon_button_at(
        ui,
        id.with("prev"),
        prev_rect,
        Icon::ChevronLeft,
        Enabled::Yes,
        "上一个月",
    )
    .clicked()
    {
        let (ny, nm) = if month == 1 {
            (year - 1, 12)
        } else {
            (year, month - 1)
        };
        year = ny;
        month = nm;
        ui.memory_mut(|m| m.data.insert_temp(id.with("ym"), (year, month)));
    }
    // 标题绘制在两箭头之间、与箭头同一水平线（行垂直中心）。
    let title_center = pos2(
        (prev_rect.max.x + next_rect.min.x) * 0.5,
        row_rect.center().y,
    );
    ui.painter().text(
        title_center,
        Align2::CENTER_CENTER,
        format!("{year}年{month:02}月"),
        FontId::monospace(12.0),
        pal::TEXT,
    );
    if icon_button_at(
        ui,
        id.with("next"),
        next_rect,
        Icon::ChevronRight,
        Enabled::Yes,
        "下一个月",
    )
    .clicked()
    {
        let (ny, nm) = if month == 12 {
            (year + 1, 1)
        } else {
            (year, month + 1)
        };
        year = ny;
        month = nm;
        ui.memory_mut(|m| m.data.insert_temp(id.with("ym"), (year, month)));
    }

    let mut picked = None;
    egui::Grid::new(id.with("grid"))
        .min_col_width(26.0)
        .spacing(vec2(2.0, 2.0))
        .show(ui, |ui| {
            // 表头与日格同为 26 宽并居中，保证每列上下对齐同一竖线。
            for w in ["一", "二", "三", "四", "五", "六", "日"] {
                ui.allocate_ui(vec2(26.0, 14.0), |ui| {
                    ui.with_layout(
                        Layout::centered_and_justified(egui::Direction::LeftToRight),
                        |ui| {
                            ui.label(RichText::new(w).size(10.0).color(pal::FAINT).strong());
                        },
                    );
                });
            }
            ui.end_row();
            let first = chrono::NaiveDate::from_ymd_opt(year, month, 1);
            let lead = first
                .map(|d| d.weekday().num_days_from_monday())
                .unwrap_or(0) as usize;
            for _ in 0..lead {
                ui.label("");
            }
            for day in 1..=days_in_month(year, month) {
                let Some(date) = chrono::NaiveDate::from_ymd_opt(year, month, day) else {
                    continue;
                };
                let selected = current == Some(date);
                let is_today = date == today;
                let stroke_color = if selected {
                    pal::ACCENT_DIM
                } else if is_today {
                    pal::BORDER2
                } else {
                    Color32::TRANSPARENT
                };
                let btn = egui::Button::new(
                    RichText::new(day.to_string())
                        .size(11.0)
                        .monospace()
                        .color(if selected { pal::ACCENT } else { pal::TEXT }),
                )
                .fill(if selected {
                    pal::ACCENT_BG
                } else {
                    Color32::TRANSPARENT
                })
                .stroke(crate::charts::grid_chart::stroke(1.0, stroke_color))
                .min_size(vec2(26.0, 20.0))
                .corner_radius(CornerRadius::same(3));
                if ui.add(btn).clicked() {
                    picked = Some(date);
                }
                if (day as usize + lead).is_multiple_of(7) {
                    ui.end_row();
                }
            }
        });
    picked
}

/// 某年某月的天数。
fn days_in_month(year: i32, month: u32) -> u32 {
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    chrono::NaiveDate::from_ymd_opt(ny, nm, 1)
        .and_then(|d| d.pred_opt())
        .map(|d| d.day())
        .unwrap_or(30)
}
