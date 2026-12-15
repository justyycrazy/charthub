//! 见 `tests.rs`。

use super::super::*;
use super::common::*;

fn pf_key(data_id: u64) -> PfKey {
    PfKey {
        data_id,
        box_bits: 1.0f64.to_bits(),
        reversal: 1,
        precision: 2,
    }
}

fn pf_result() -> Arc<PointFigureResult> {
    Arc::new(PointFigureResult {
        columns: Vec::new(),
        box_value: 1.0,
        min_level: 0,
        max_level: 0,
        max_cell_volume: 0.0,
        max_column_volume: 0.0,
    })
}

#[test]
fn data_ids_distinguish_same_length_datasets() {
    let mut app = test_app();
    let mut first = DraftConfig::new();
    first.local_import = Some(local_import("FIRST"));
    let mut second = DraftConfig::new();
    second.local_import = Some(local_import("SECOND"));

    apply_local_draft(&mut app, 1, &first);
    let first_id = app.tabs[0].applied.as_ref().unwrap().data_id;
    let first_len = app.tabs[0].applied.as_ref().unwrap().data.len();
    apply_local_draft(&mut app, 1, &second);
    let applied = app.tabs[0].applied.as_ref().unwrap();

    assert_eq!(applied.data.len(), first_len);
    assert_ne!(applied.data_id, first_id);
    assert_ne!(pf_key(applied.data_id), pf_key(first_id));
}

#[test]
fn pf_failures_are_cached_until_parameter_identity_changes() {
    let mut app = test_app();
    let mut pending = local_import("TOO-MANY-ROWS");
    let valid = Arc::get_mut(&mut pending.candles).unwrap()[0];
    Arc::get_mut(&mut pending.candles)
        .unwrap()
        .push(crate::model::market::Candle {
            time: valid.time + 86_400,
            high: 300.0,
            ..valid
        });
    let mut draft = DraftConfig::new();
    draft.chart_type = ChartType::PointFigure;
    draft.local_import = Some(pending);
    apply_local_draft(&mut app, 1, &draft);
    app.tabs[0].pf.box_value = 1.0;
    let data_id = app.tabs[0].applied.as_ref().unwrap().data_id;

    assert!(app.pf_result_for_active().is_none());
    let failed_key = app.tabs[0]
        .pf
        .failed_calculation
        .as_ref()
        .unwrap()
        .0
        .clone();
    assert_eq!(failed_key.data_id, data_id);
    app.tabs[0].applied.as_mut().unwrap().data = Arc::new(vec![valid]);

    assert!(app.pf_result_for_active().is_none());
    assert_eq!(
        app.tabs[0].pf.failed_calculation.as_ref().unwrap().0,
        failed_key
    );
    app.tabs[0].pf.box_value = 2.0;
    assert!(app.pf_result_for_active().is_some());
    assert!(app.tabs[0].pf.failed_calculation.is_none());
}

#[test]
fn volume_number_rejects_missing_volume_even_with_cached_columns() {
    let mut app = test_app();
    let mut pending = local_import("NO-VOLUME");
    Arc::get_mut(&mut pending.candles).unwrap()[0].volume = None;
    let mut draft = DraftConfig::new();
    draft.chart_type = ChartType::PointFigure;
    draft.local_import = Some(pending);
    apply_local_draft(&mut app, 1, &draft);
    assert!(!app.tabs[0].applied.as_ref().unwrap().volume_complete);

    app.tabs[0].pf.box_value = 1.0;
    assert!(app.pf_result_for_active().is_some());
    assert!(app.pf_result_for_active().is_some());

    app.set_chart_type(ChartType::VolumeNumber);
    assert!(app.pf_result_for_active().is_none());
    assert_eq!(app.last_pf_error, Some(PfError::MissingVolume.to_string()));
}

#[test]
fn pf_cache_is_lru_bounded() {
    let mut app = test_app();
    let mut inserted_for_one = None;
    for id in 0..=MAX_PF_CACHE_ENTRIES as u64 {
        let result = pf_result();
        if id == 1 {
            inserted_for_one = Some(result.clone());
        }
        app.pf_cache_insert(pf_key(id), result);
    }
    assert_eq!(app.pf_cache.len(), MAX_PF_CACHE_ENTRIES);
    assert_eq!(app.pf_cache_order.len(), MAX_PF_CACHE_ENTRIES);
    assert!(!app.pf_cache.contains_key(&pf_key(0)));

    // 命中返回的是插入时的同一份结果（Arc 去重，不重新计算）。
    let inserted = inserted_for_one.expect("键 1 应已插入");
    let first = app.pf_cache_get(&pf_key(1)).expect("首次读取应命中");
    let second = app.pf_cache_get(&pf_key(1)).expect("二次读取应命中");
    assert!(Arc::ptr_eq(&first, &inserted));
    assert!(Arc::ptr_eq(&second, &inserted));
    app.pf_cache_insert(pf_key(MAX_PF_CACHE_ENTRIES as u64 + 1), pf_result());
    assert!(app.pf_cache.contains_key(&pf_key(1)));
    assert!(!app.pf_cache.contains_key(&pf_key(2)));
    assert_eq!(app.pf_cache.len(), MAX_PF_CACHE_ENTRIES);
}
