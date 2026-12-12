//! 见 `tests.rs`。

use std::collections::HashMap;
use std::sync::Arc;

use egui::{Rect, Vec2};

use crate::charts::grid_chart::Interaction;
use crate::theme::palette as pal;

use super::super::draw::{AXIS_COL_H, PfMode, VOL_PANE_H, draw_pf};
use super::super::measure::selection_ends_match;
use super::super::*;
use super::measure::{cell_col, filler, grid};

#[test]
fn volume_cells_and_selection_are_clipped_above_volume_pane() {
    let levels: Vec<i32> = (0..30).collect();
    let mut column = cell_col(&levels);
    column.volume = 1.0;
    for level in levels {
        column.volume_by_level.insert(level, 1.0);
    }
    let result = Arc::new(PointFigureResult {
        columns: vec![column],
        box_value: 1.0,
        min_level: 0,
        max_level: 29,
        max_cell_volume: 1.0,
        max_column_volume: 1.0,
    });
    let rect = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 500.0));
    let pane_top = rect.max.y - AXIS_COL_H - VOL_PANE_H;
    let mut pf = crate::state::PfState {
        box_value: 1.0,
        data_id: Some(1),
        scroll_to_latest: false,
        selection: Some(PfSelection {
            col0: 0,
            col1: 0,
            level0: 0,
            level1: 29,
        }),
        ..Default::default()
    };
    pf.sel_params = Some((pf.box_value.to_bits(), pf.reversal, pf.data_id));

    for (case, scroll_y) in [0.0, 11.0, 10_000.0].into_iter().enumerate() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        pf.scroll = Vec2::new(0.0, scroll_y);
        pf.scroll_to_latest = false;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(rect),
                ..Default::default()
            },
            |ui| {
                draw_pf(
                    ui,
                    rect,
                    &result,
                    PfMode::VolumeNumber,
                    &mut pf,
                    2,
                    Interaction::Disabled,
                );
            },
        );
        let labels: Vec<(f32, f32)> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == "99" => Some((
                    text.pos.y + text.galley.size().y * 0.5,
                    clipped.clip_rect.max.y,
                )),
                _ => None,
            })
            .collect();
        assert!(!labels.is_empty(), "case {case} 应有可见量数");
        if case == 0 {
            assert!(
                labels.iter().any(|(center_y, _)| *center_y > pane_top),
                "测试必须构造出旧实现会画进副图的文字中心"
            );
        }
        assert!(
            labels
                .iter()
                .all(|(_, clip_bottom)| *clip_bottom <= pane_top + 0.01),
            "case {case} 的量数裁剪下沿进入副图"
        );
        assert!(output.shapes.iter().all(|clipped| {
            !matches!(
                &clipped.shape,
                egui::Shape::Rect(rect_shape)
                    if rect_shape.fill == pal::ACCENT.gamma_multiply(0.13)
                        && clipped.clip_rect.max.y > pane_top + 0.01
            )
        }));
        output.textures_delta.clear();
    }
}

/// 混合方向格列：逐格按 (level, dir) 放置（首尾一致性测试用）。
pub(super) fn cell_col_dirs(cells: &[(i32, PfDirection)]) -> PointFigureColumn {
    let mut col = PointFigureColumn {
        direction: PfDirection::Up,
        start_level: cells[0].0,
        end_level: cells[0].0,
        start_bar: 0,
        cell_dirs: HashMap::new(),
        volume_by_level: HashMap::new(),
        volume: 0.0,
    };
    for &(l, d) in cells {
        col.cell_dirs.insert(l, d);
        col.start_level = col.start_level.min(l);
        col.end_level = col.end_level.max(l);
    }
    col
}

#[test]
fn selection_ends_match_gates_measure_directions() {
    // 首尾同为 X（上涨）→ 测量下跌可用、测量上涨禁用。
    let mut cols = filler(2);
    cols.push(cell_col_dirs(&[(71, PfDirection::Up)]));
    cols.push(cell_col_dirs(&[(71, PfDirection::Up)]));
    let result = grid(cols);
    assert_eq!(
        selection_ends_match(&result, ((2, 71), (3, 71))),
        (false, true)
    );

    // 首尾同为 O（下跌）→ 测量上涨可用、测量下跌禁用。
    let mut cols = filler(2);
    cols.push(cell_col_dirs(&[(71, PfDirection::Down)]));
    cols.push(cell_col_dirs(&[(71, PfDirection::Down)]));
    let result = grid(cols);
    assert_eq!(
        selection_ends_match(&result, ((2, 71), (3, 71))),
        (true, false)
    );

    // 首尾标记不一致（X 与 O）→ 双双禁用。
    let mut cols = filler(2);
    cols.push(cell_col_dirs(&[(71, PfDirection::Up)]));
    cols.push(cell_col_dirs(&[(71, PfDirection::Down)]));
    let result = grid(cols);
    assert_eq!(
        selection_ends_match(&result, ((2, 71), (3, 71))),
        (false, false)
    );

    // 终点落在未放置的空格（level70 无格子）→ 双双禁用。
    let mut cols = filler(2);
    cols.push(cell_col_dirs(&[(71, PfDirection::Up)]));
    cols.push(cell_col_dirs(&[(71, PfDirection::Up)]));
    let result = grid(cols);
    assert_eq!(
        selection_ends_match(&result, ((2, 71), (3, 70))),
        (false, false)
    );

    // 同列混合方向（同行重复放格保留先到方向）：首 X 尾 O → 双双禁用。
    let mut cols = filler(1);
    cols.push(cell_col_dirs(&[
        (71, PfDirection::Up),
        (70, PfDirection::Down),
    ]));
    let result = grid(cols);
    assert_eq!(
        selection_ends_match(&result, ((1, 71), (1, 70))),
        (false, false)
    );
}
