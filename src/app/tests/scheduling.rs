//! 见 `tests.rs`。

use super::super::*;
use super::common::*;

#[test]
fn market_requests_use_each_tabs_own_feed() {
    let mut app = test_app();
    fill_network_slots(&mut app);
    app.tabs.push(Tab::new(9, tapehub_draft()));
    app.tabs.push(Tab::new(10, tapehub_draft()));

    app.tabs[8].draft.feed = "tqsdk".to_owned();
    app.active = 8;
    let draft = app.tabs[8].draft.clone();
    app.start_market_fetch(draft, Feedback::Quiet).unwrap();

    app.tabs[9].draft.feed = "tiingo".to_owned();
    app.active = 9;
    let draft = app.tabs[9].draft.clone();
    app.start_market_fetch(draft, Feedback::Quiet).unwrap();

    assert_eq!(queued_market_provider(&app, 9), Some("tqsdk"));
    assert_eq!(queued_market_provider(&app, 10), Some("tiingo"));
    assert_eq!(app.tabs[8].draft.feed, "tqsdk");
    assert_eq!(app.tabs[9].draft.feed, "tiingo");
}

#[test]
fn favorite_restore_only_changes_current_tab_feed() {
    let mut app = test_app();
    fill_network_slots(&mut app);
    app.tabs.push(Tab::new(9, DraftConfig::new()));
    app.tabs[1].draft.feed = "tiingo".to_owned();
    app.active = 8;
    let mut favorite = FavoriteStore::with_defaults().items.remove(0);
    favorite.feed = "tqsdk".to_owned();

    app.load_favorite(&favorite);

    assert_eq!(app.tabs[8].draft.feed, "tqsdk");
    assert_eq!(app.tabs[1].draft.feed, "tiingo");
    assert_eq!(queued_market_provider(&app, 9), Some("tqsdk"));
}

#[test]
fn network_queue_preserves_fifo_across_job_types() {
    let mut app = test_app();
    fill_network_slots(&mut app);
    app.tabs.push(Tab::new(9, DraftConfig::new()));
    app.tabs.push(Tab::new(10, DraftConfig::new()));
    app.tabs[8].market_request = Some(9);
    app.tabs[9].instrument_request = Some(10);

    app.dispatch_network_job(NetworkJob::Market {
        tab_id: 9,
        job: Box::new(market_job(9)),
    });
    app.dispatch_network_job(NetworkJob::Resolve {
        tab_id: 10,
        job: resolve_job(10),
    });

    assert_eq!(app.network_queue.len(), 2);
    assert_eq!(app.network_queue.pop_front().unwrap().tab_id(), 9);
    assert_eq!(app.network_queue.pop_front().unwrap().tab_id(), 10);
}

#[test]
fn queued_job_starts_only_after_a_slot_is_freed() {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut app = test_app();
    app.settings.tapehub_url = url;
    fill_network_slots(&mut app);
    app.tabs.push(Tab::new(9, DraftConfig::new()));
    app.tabs[8].market_request = Some(9);
    app.dispatch_network_job(NetworkJob::Market {
        tab_id: 9,
        job: Box::new(market_job(9)),
    });
    assert_eq!(app.network_queue.len(), 1);
    assert!(listener.accept().is_err());

    listener.set_nonblocking(false).unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0u8; 8192];
        let _ = stream.read(&mut buffer).unwrap();
        stream
            .write_all(b"HTTP/1.1 500 Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    });
    app.market_tasks.remove(&1);
    app.tabs[0].market_request = None;
    app.pump_network_tasks();

    assert!(app.network_queue.is_empty());
    assert!(app.market_tasks.contains_key(&9));
    assert_eq!(app.active_network_tasks(), MAX_NETWORK_TASKS);
    server.join().unwrap();
}

#[test]
fn cancelled_worker_keeps_slot_until_it_exits() {
    let mut app = test_app();
    fill_network_slots(&mut app);
    let (result_tx, result_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let worker = std::thread::spawn(move || {
        let _ = release_rx.recv_timeout(Duration::from_secs(2));
        drop(result_tx);
    });
    let mut task = market_task(7);
    task.rx = result_rx;
    task.worker = worker;
    app.market_tasks.insert(1, task);

    app.cancel_tab_network_jobs(1);
    assert!(!app.market_tasks.contains_key(&1));
    assert_eq!(app.retiring_network_workers.len(), 1);
    assert_eq!(app.active_network_tasks(), MAX_NETWORK_TASKS);

    app.tabs.push(Tab::new(9, DraftConfig::new()));
    app.tabs[8].market_request = Some(9);
    app.dispatch_network_job(NetworkJob::Market {
        tab_id: 9,
        job: Box::new(market_job(9)),
    });
    assert_eq!(app.network_queue.len(), 1);
    app.tabs[8].market_request = None;
    app.pump_network_tasks();
    assert_eq!(app.network_queue.len(), 1, "退出中的线程仍占槽位");

    release_tx.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !app.retiring_network_workers.is_empty() && Instant::now() < deadline {
        app.poll_retiring_network_workers();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.retiring_network_workers.is_empty());
    assert_eq!(app.active_network_tasks(), MAX_NETWORK_TASKS - 1);

    app.pump_network_tasks();
    assert!(app.network_queue.is_empty(), "线程退出后队列继续推进");
}

#[test]
fn close_tab_removes_queued_network_jobs() {
    let mut app = test_app();
    app.network_queue.push_back(NetworkJob::Market {
        tab_id: 1,
        job: Box::new(market_job(9)),
    });
    app.network_queue.push_back(NetworkJob::Resolve {
        tab_id: 2,
        job: resolve_job(10),
    });

    app.close_tab(0);

    assert_eq!(app.network_queue.len(), 1);
    assert_eq!(app.network_queue[0].tab_id(), 2);
}

#[test]
fn url_change_invalidates_all_old_data_tasks() {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0u8; 2048];
        let _ = stream.read(&mut buffer).unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    });

    let mut app = test_app();
    app.settings.tapehub_url = "http://127.0.0.1:1".to_owned();
    app.tapehub_url_draft = url;
    app.tabs[0].market_request = Some(7);
    app.market_tasks.insert(1, market_task(7));
    app.tabs[1].instrument_request = Some(9);
    let (_tx, rx) = mpsc::sync_channel(1);
    let mut resolve = running_resolve(9);
    resolve.rx = rx;
    app.instrument_tasks.insert(2, resolve);
    app.instrument_results.insert(2, Vec::new());
    app.network_queue.push_back(NetworkJob::Market {
        tab_id: 2,
        job: Box::new(market_job(11)),
    });

    app.commit_tapehub_url();

    assert!(app.market_tasks.is_empty());
    assert!(app.instrument_tasks.is_empty());
    assert!(app.network_queue.is_empty());
    assert!(app.instrument_results.is_empty());
    assert!(app.tabs.iter().all(|tab| tab.market_request.is_none()));
    assert!(app.tabs.iter().all(|tab| tab.instrument_request.is_none()));

    let stale = TapeHubBars {
        instrument: "CN-SSE-600519".to_owned(),
        provider: "akshare".to_owned(),
        variant: "akshare".to_owned(),
        received_at: "2026-01-01T00:00:00+08:00".to_owned(),
        partial: false,
        warnings: Vec::new(),
        candles: Vec::new(),
    };
    app.finish_market_task(1, market_task(7), Ok(stale));
    assert!(app.tabs[0].applied.is_none());
    server.join().unwrap();
}

#[test]
fn new_tab_inserts_left_and_preserves_task_identity() {
    let mut app = test_app();
    app.tabs[0].local_import_request = Some(9);
    app.tab_scroll_x = 50.0;
    queue_local_import(&mut app, 1, 9, local_import("OLD-TAB"));

    app.new_tab();

    assert_eq!(app.active, 0);
    assert_eq!(app.tab_scroll_x, 0.0);
    assert_eq!(
        app.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(),
        vec![3, 1, 2]
    );

    app.process_dialogs();
    assert!(app.tabs[0].applied.is_none());
    assert_eq!(
        app.tabs[1].applied.as_ref().unwrap().display_code,
        "OLD-TAB"
    );
}

#[test]
fn new_tab_allows_ninety_nine_and_enforces_limit() {
    let mut app = test_app();
    for expected in 3..=MAX_TABS {
        app.new_tab();
        assert_eq!(app.tabs.len(), expected);
    }
    assert_eq!(app.active, 0);
    assert_eq!(app.tabs[0].id, 99);

    app.new_tab();

    assert_eq!(app.tabs.len(), MAX_TABS);
    assert!(
        app.toasts
            .last()
            .is_some_and(|toast| toast.title.contains("99"))
    );
}

#[test]
fn new_tab_button_recovers_after_close() {
    let mut app = test_app();
    for _ in app.tabs.len()..MAX_TABS {
        app.new_tab();
    }
    assert!(!app.can_create_tab());

    app.close_tab(0);
    assert!(app.can_create_tab());

    app.new_tab();
    assert!(!app.can_create_tab());
    assert_eq!(app.tabs.len(), MAX_TABS);
}

#[test]
fn market_finish_uses_current_chart_type_on_originating_tab() {
    let mut app = test_app();
    let mut task = market_task(41);
    task.draft = tapehub_draft();
    task.draft.chart_type = ChartType::Candlestick;
    app.tabs[1].draft = task.draft.clone();
    app.tabs[1].market_request = Some(41);
    app.active = 1;
    app.set_chart_type(ChartType::VolumeNumber);
    app.active = 0;

    app.finish_market_task(
        2,
        task,
        Ok(TapeHubBars {
            instrument: "CN-SSE-600519".to_owned(),
            provider: "test".to_owned(),
            variant: "test".to_owned(),
            received_at: "2026-11-23T22:05:00+08:00".to_owned(),
            partial: false,
            warnings: Vec::new(),
            candles: vec![crate::model::market::Candle {
                time: 1_717_372_800,
                open: 10.0,
                high: 11.0,
                low: 9.0,
                close: 10.5,
                volume: Some(100.0),
            }],
        }),
    );

    assert_eq!(app.tabs[1].draft.chart_type, ChartType::VolumeNumber);
    assert_eq!(
        app.tabs[1].applied.as_ref().unwrap().chart_type,
        ChartType::VolumeNumber
    );
    assert!(app.tabs[0].applied.is_none());
    assert!(app.tabs[1].market_request.is_none());
}
