//! 见 `tests.rs`。

use super::super::*;
use super::common::*;

#[test]
fn local_import_result_applies_to_originating_tab_after_active_tab_changes() {
    let mut app = test_app();
    app.tabs[0].local_import_request = Some(9);
    app.active = 1;
    queue_local_import(&mut app, 1, 9, local_import("LOCAL-A"));

    app.process_dialogs();

    let applied = app.tabs[0].applied.as_ref().unwrap();
    assert_eq!(applied.source, SourceId::LocalFile);
    assert_eq!(applied.display_code, "LOCAL-A");
    assert!(app.tabs[1].applied.is_none());
    assert!(app.tabs[0].local_import_request.is_none());
}

#[test]
fn stale_local_import_result_is_ignored() {
    let mut app = test_app();
    queue_local_import(&mut app, 1, 9, local_import("STALE"));

    app.process_dialogs();

    assert!(app.tabs[0].applied.is_none());
    assert!(app.tabs[0].draft.local_import.is_none());
}

#[test]
fn local_import_result_for_closed_tab_is_ignored() {
    let mut app = test_app();
    app.tabs.remove(0);
    queue_local_import(&mut app, 1, 9, local_import("CLOSED"));

    app.process_dialogs();

    assert!(app.tabs[0].applied.is_none());
    assert!(app.tabs[0].draft.local_import.is_none());
}

#[test]
fn new_market_request_invalidates_local_import_result() {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0u8; 8192];
        let _ = stream.read(&mut buffer).unwrap();
        stream
            .write_all(b"HTTP/1.1 500 Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    });
    let mut app = test_app();
    app.settings.tapehub_url = url;
    app.tabs[0].local_import_request = Some(9);

    app.start_market_fetch(tapehub_draft(), Feedback::Quiet)
        .unwrap();
    assert!(app.tabs[0].local_import_request.is_none());
    queue_local_import(&mut app, 1, 9, local_import("STALE"));
    app.process_dialogs();
    assert!(app.tabs[0].draft.local_import.is_none());
    assert!(app.tabs[0].applied.is_none());

    server.join().unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !app.market_tasks.is_empty() && Instant::now() < deadline {
        app.poll_market_tasks();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.market_tasks.is_empty());
}

#[test]
fn local_import_invalidates_old_market_response() {
    let mut app = test_app();
    app.tabs[0].market_request = Some(7);
    app.market_tasks.insert(1, market_task(7));
    let mut draft = DraftConfig::new();
    draft.local_import = Some(local_import("LOCAL"));

    apply_local_draft(&mut app, 1, &draft);

    assert!(app.tabs[0].market_request.is_none());
    assert!(!app.market_tasks.contains_key(&1));
    let old_response = TapeHubBars {
        instrument: "CN-SSE-600519".to_owned(),
        provider: "akshare".to_owned(),
        variant: "akshare".to_owned(),
        received_at: "2026-01-01T00:00:00+08:00".to_owned(),
        partial: false,
        warnings: Vec::new(),
        candles: Vec::new(),
    };
    app.finish_market_task(1, market_task(7), Ok(old_response));
    assert_eq!(
        app.tabs[0].applied.as_ref().unwrap().source,
        SourceId::LocalFile
    );
    assert_eq!(app.tabs[0].applied.as_ref().unwrap().display_code, "LOCAL");
}

#[test]
fn data_budget_counts_shared_arc_once_and_allows_exact_limit() {
    let mut app = test_app();
    apply_local_chart(&mut app, 1, "SHARED");
    let tab = &app.tabs[0];
    let applied = tab.applied.as_ref().unwrap();
    let pending = tab.draft.local_import.as_ref().unwrap();
    assert!(Arc::ptr_eq(&applied.data, &pending.candles));

    let mut usage = HashMap::new();
    add_tab_data_usage(tab, &mut usage);
    let bytes = candle_buffer_bytes(&applied.data);
    assert_eq!(usage.len(), 1);
    assert_eq!(usage.values().copied().sum::<usize>(), bytes);

    app.ohlcv_budget_bytes = bytes;
    assert!(!app.would_exceed_data_budget(1, &applied.data));
    app.ohlcv_budget_bytes = bytes - 1;
    assert!(app.would_exceed_data_budget(1, &applied.data));
}

#[test]
fn tapehub_over_budget_keeps_old_chart() {
    let mut app = test_app();
    apply_local_chart(&mut app, 1, "OLD");
    apply_local_chart(&mut app, 2, "OTHER");
    app.ohlcv_budget_bytes = candle_buffer_bytes(&app.tabs[1].applied.as_ref().unwrap().data);
    app.tabs[0].market_request = Some(7);
    let mut task = market_task(7);
    task.feedback = Feedback::Toast;
    let result = TapeHubBars {
        instrument: "CN-SSE-600519".to_owned(),
        provider: "akshare".to_owned(),
        variant: "akshare".to_owned(),
        received_at: "2026-01-01T00:00:00+08:00".to_owned(),
        partial: false,
        warnings: Vec::new(),
        candles: local_import("NEW").candles.as_ref().clone(),
    };

    app.finish_market_task(1, task, Ok(result));

    assert_eq!(app.tabs[0].applied.as_ref().unwrap().display_code, "OLD");
    assert!(app.tabs[0].market_request.is_none());
    assert_eq!(app.tapehub_status, TapeHubStatus::Online);
    assert!(
        app.toasts
            .iter()
            .any(|toast| toast.title == "行情数据未应用")
    );
}

#[test]
fn local_import_over_budget_restores_previous_draft() {
    let mut app = test_app();
    apply_local_chart(&mut app, 1, "OLD");
    apply_local_chart(&mut app, 2, "OTHER");
    app.ohlcv_budget_bytes = candle_buffer_bytes(&app.tabs[1].applied.as_ref().unwrap().data);
    app.tabs[0].local_import_request = Some(9);
    queue_local_import(&mut app, 1, 9, local_import("NEW"));

    app.process_dialogs();

    assert_eq!(app.tabs[0].applied.as_ref().unwrap().display_code, "OLD");
    assert_eq!(
        app.tabs[0].draft.local_import.as_ref().unwrap().filename,
        "OLD.csv"
    );
    assert!(app.tabs[0].local_import_request.is_none());
    assert!(app.toasts.iter().any(|toast| toast.title == "导入失败"));
}

#[test]
fn closing_tab_releases_data_budget() {
    let mut app = test_app();
    apply_local_chart(&mut app, 1, "OLD");
    apply_local_chart(&mut app, 2, "OTHER");
    app.ohlcv_budget_bytes = candle_buffer_bytes(&app.tabs[1].applied.as_ref().unwrap().data);
    let new_data = local_import("NEW").candles;
    assert!(app.would_exceed_data_budget(1, &new_data));

    app.close_tab(1);

    assert!(!app.would_exceed_data_budget(1, &new_data));
}
