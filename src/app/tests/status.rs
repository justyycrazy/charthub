//! 见 `tests.rs`。

use super::super::*;
use super::common::*;
use crate::data::tapehub_http::TimeoutSource;

fn stock_candidate() -> InstrumentCandidate {
    InstrumentCandidate {
        instrument: "CN-SSE-600519".to_owned(),
        market: "CN".to_owned(),
        exchange: "SSE".to_owned(),
        symbol: "600519".to_owned(),
        asset_type: Some("stock".to_owned()),
    }
}

/// 失效品种查询结果的共同断言：成功与失败两种回包都不得写入候选、改动状态点
/// （保持 Checking）或弹出提示。除 `arrange` 制造的失效前提外其余条件均有效
/// （标签存在、草稿代码与查询一致），`expected_request` 为回包处理后标签上
/// 应留下的请求号。
fn assert_instrument_result_dropped(
    arrange: impl Fn(&mut ChartHubApp),
    expected_request: Option<u64>,
) {
    for result in [
        Ok(vec![stock_candidate()]),
        Err(TapeHubError::Request("boom".to_owned())),
    ] {
        let mut app = test_app();
        app.tabs[0].draft.code = "600519".to_owned();
        arrange(&mut app);
        app.tapehub_status = TapeHubStatus::Checking;

        app.finish_instrument_task(1, running_resolve(9), result);

        assert_eq!(app.tabs[0].instrument_request, expected_request);
        assert!(app.instrument_results.is_empty(), "失效结果不得写入候选");
        assert!(app.toasts.is_empty(), "失效结果不得弹出提示");
        assert_eq!(
            app.tapehub_status,
            TapeHubStatus::Checking,
            "失效结果不得改动状态点"
        );
    }
}

#[test]
fn current_instrument_result_populates_candidates() {
    let mut app = test_app();
    app.tabs[0].draft.code = "600519".to_owned();
    app.tabs[0].instrument_request = Some(9);
    app.tapehub_status = TapeHubStatus::Checking;

    app.finish_instrument_task(1, running_resolve(9), Ok(vec![stock_candidate()]));

    assert_eq!(app.tabs[0].instrument_request, None);
    let candidates = app.instrument_results.get(&1).expect("应写入候选");
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].symbol(), Some("600519"));
    assert_eq!(app.tapehub_status, TapeHubStatus::Online);
    assert!(app.toasts.is_empty());
}

#[test]
fn stale_instrument_request_result_is_dropped() {
    // 标签上已是更新的请求 10：请求 9 的回包过期，不得清除请求 10。
    assert_instrument_result_dropped(|app| app.tabs[0].instrument_request = Some(10), Some(10));
}

#[test]
fn instrument_result_is_dropped_after_code_changes() {
    // 查询发出后代码已改：本次查询结束（请求号清空），结果丢弃。
    assert_instrument_result_dropped(
        |app| {
            app.tabs[0].instrument_request = Some(9);
            app.tabs[0].draft.code = "AU".to_owned();
        },
        None,
    );
}

#[test]
fn instrument_result_for_closed_tab_is_dropped() {
    assert_instrument_result_dropped(
        |app| {
            app.tabs[0].instrument_request = Some(9);
            app.tabs.remove(0);
        },
        None,
    );
}

#[test]
fn disconnected_instrument_channel_clears_request_and_marks_offline() {
    let mut app = test_app();
    app.tabs[0].instrument_request = Some(9);
    let (tx, rx) = mpsc::sync_channel(1);
    drop(tx);
    let mut resolve = running_resolve(9);
    resolve.rx = rx;
    app.instrument_tasks.insert(1, resolve);
    app.tapehub_status = TapeHubStatus::Online;

    app.poll_instrument_tasks();

    assert!(app.instrument_tasks.is_empty());
    assert_eq!(app.tabs[0].instrument_request, None);
    assert_eq!(app.tapehub_status, TapeHubStatus::Offline);
    assert!(app.instrument_results.is_empty());
    assert!(
        app.toasts
            .iter()
            .any(|toast| toast.title == "品种查询后台任务异常退出")
    );
}

/// 行情请求失败的共同断言：状态点应变为 `expected`（`None` 表示保持原值；在线与离线
/// 各验证一次），错误照常以 Toast 提示且不替换图表。返回最后一次断言后的应用。
fn assert_market_failure(
    make_error: impl Fn() -> TapeHubError,
    expected: Option<TapeHubStatus>,
) -> ChartHubApp {
    let mut last = None;
    for initial in [TapeHubStatus::Online, TapeHubStatus::Offline] {
        let mut app = test_app();
        app.tapehub_status = initial;
        app.tabs[0].market_request = Some(7);
        let mut task = market_task(7);
        task.feedback = Feedback::Toast;

        app.finish_market_task(1, task, Err(make_error()));

        assert_eq!(app.tabs[0].market_request, None);
        assert!(app.tabs[0].applied.is_none(), "失败不得替换图表");
        assert_eq!(
            app.tapehub_status,
            expected.unwrap_or(initial),
            "请求前状态点为 {initial:?}"
        );
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.title == "TapeHub 数据加载失败"),
            "失败应弹出提示"
        );
        last = Some(app);
    }
    last.expect("循环体至少执行一次")
}

/// 品种解析失败的共同断言，约定同 [`assert_market_failure`]。
fn assert_instrument_failure(
    make_error: impl Fn() -> TapeHubError,
    expected: Option<TapeHubStatus>,
) -> ChartHubApp {
    let mut last = None;
    for initial in [TapeHubStatus::Online, TapeHubStatus::Offline] {
        let mut app = test_app();
        app.tapehub_status = initial;
        app.tabs[0].draft.code = "600519".to_owned();
        app.tabs[0].instrument_request = Some(9);

        app.finish_instrument_task(1, running_resolve(9), Err(make_error()));

        assert_eq!(app.tabs[0].instrument_request, None);
        assert_eq!(
            app.tapehub_status,
            expected.unwrap_or(initial),
            "请求前状态点为 {initial:?}"
        );
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.title == "TapeHub 品种查询失败"),
            "失败应弹出提示"
        );
        last = Some(app);
    }
    last.expect("循环体至少执行一次")
}

fn failure_body(app: &ChartHubApp) -> &str {
    app.toasts[0].body.as_deref().expect("失败提示应有正文")
}

#[test]
fn bars_timeout_keeps_status_dot_and_reports_timeout() {
    let app = assert_market_failure(
        || TapeHubError::Timeout {
            seconds: 10,
            origin: TimeoutSource::UserSetting,
        },
        None,
    );
    // 提示直说超时，并指向可调整的设置项。
    let body = failure_body(&app);
    assert!(body.contains("超时"), "{body}");
    assert!(body.contains("数据查询超时"), "{body}");
}

#[test]
fn instrument_timeout_keeps_status_dot() {
    let app = assert_instrument_failure(
        || TapeHubError::Timeout {
            seconds: 3,
            origin: TimeoutSource::Fixed,
        },
        None,
    );
    assert!(
        failure_body(&app).contains("超时"),
        "{}",
        failure_body(&app)
    );
}

#[test]
fn client_errors_keep_status_dot() {
    let client = || TapeHubError::Client("X-Api-Key 不是有效的 HTTP 请求头".to_owned());
    assert_market_failure(client, None);
    assert_instrument_failure(client, None);
}

#[test]
fn connection_failure_marks_offline_and_server_errors_mark_online() {
    let unreachable = || TapeHubError::Request("error sending request".to_owned());
    assert_market_failure(unreachable, Some(TapeHubStatus::Offline));
    assert_instrument_failure(unreachable, Some(TapeHubStatus::Offline));

    let api_error = || TapeHubError::Api {
        code: "PROVIDER_DISABLED".to_owned(),
        message: "Remote provider is disabled.".to_owned(),
        request_id: "req_test".to_owned(),
    };
    assert_market_failure(api_error, Some(TapeHubStatus::Online));
    assert_instrument_failure(api_error, Some(TapeHubStatus::Online));

    // 数据错误同样说明服务可达。
    assert_market_failure(
        || TapeHubError::InvalidData("响应身份与请求不一致".to_owned()),
        Some(TapeHubStatus::Online),
    );
}

#[test]
fn successful_requests_mark_online() {
    let mut app = test_app();
    app.tapehub_status = TapeHubStatus::Offline;
    app.tabs[0].market_request = Some(7);
    let mut task = market_task(7);
    task.draft = tapehub_draft();
    app.finish_market_task(
        1,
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
    assert_eq!(app.tapehub_status, TapeHubStatus::Online);

    let mut app = test_app();
    app.tapehub_status = TapeHubStatus::Offline;
    app.tabs[0].draft.code = "600519".to_owned();
    app.tabs[0].instrument_request = Some(9);
    app.finish_instrument_task(1, running_resolve(9), Ok(vec![stock_candidate()]));
    assert_eq!(app.tapehub_status, TapeHubStatus::Online);
}

#[test]
fn health_probe_timeout_marks_offline() {
    use std::io::{Read, Write};

    // /health 探针固定 3 秒：服务端迟迟不响应时探针自身失败，状态点置红，
    // 与 bars / 品种解析超时保持原值的规则不同。
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0u8; 2048];
        let _ = stream.read(&mut buffer).unwrap();
        std::thread::sleep(Duration::from_millis(3500));
        let _ =
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    });
    let mut app = test_app();
    app.settings.tapehub_url = url;
    app.tapehub_status = TapeHubStatus::Online;

    app.start_tapehub_probe(Probe::Manual);
    assert_eq!(app.tapehub_status, TapeHubStatus::Checking);
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.tapehub_test.is_some() && Instant::now() < deadline {
        app.poll_tapehub_test();
        std::thread::sleep(Duration::from_millis(10));
    }
    server.join().unwrap();

    assert!(app.tapehub_test.is_none(), "探针应在超时后返回结果");
    assert_eq!(app.tapehub_status, TapeHubStatus::Offline);
    let toast = app
        .toasts
        .iter()
        .find(|toast| toast.title == "TapeHub 测试失败")
        .expect("应提示测试失败");
    let body = toast.body.as_deref().expect("测试失败提示应有正文");
    assert!(body.contains("请求超时"), "{body}");
}

#[test]
fn url_change_discards_in_flight_health_and_api_key_results() {
    use std::io::{Read, Write};

    // 对照：地址不变时，在飞的健康检查与 Key 验证结果照常回传并提示。
    let mut app = test_app();
    let (health_tx, health_rx) = mpsc::channel();
    let (api_tx, api_rx) = mpsc::channel();
    app.tapehub_test = Some(health_rx);
    app.tapehub_test_notify = true;
    app.tapehub_api_test = Some(api_rx);
    health_tx.send(Err("旧地址失败".to_owned())).unwrap();
    api_tx.send(Ok(())).unwrap();
    app.poll_tapehub_test();
    app.poll_tapehub_api_test();
    assert_eq!(app.tapehub_status, TapeHubStatus::Offline);
    assert!(
        app.toasts
            .iter()
            .any(|toast| toast.title == "TapeHub 测试失败")
    );
    assert!(
        app.toasts
            .iter()
            .any(|toast| toast.title == "X-Api-Key 验证通过")
    );

    // 地址变化：旧地址的接收端被同步丢弃，旧线程稍后回传的结果无人接收。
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
    let (health_tx, health_rx) = mpsc::channel();
    let (api_tx, api_rx) = mpsc::channel();
    app.tapehub_test = Some(health_rx);
    app.tapehub_test_notify = true;
    app.tapehub_api_test = Some(api_rx);

    app.commit_tapehub_url();

    assert_eq!(app.settings.tapehub_url, app.tapehub_url_draft);
    assert!(
        health_tx.send(Err("旧地址失败".to_owned())).is_err(),
        "旧健康检查的接收端应已丢弃"
    );
    assert!(api_tx.send(Ok(())).is_err(), "旧 Key 验证的接收端应已丢弃");
    assert!(!app.tapehub_test_notify, "旧检查的提示标记应清除");
    assert!(app.tapehub_api_test.is_none());
    assert_eq!(
        app.tapehub_status,
        TapeHubStatus::Checking,
        "应立即转入新地址的检查"
    );
    app.poll_tapehub_test();
    app.poll_tapehub_api_test();
    for stale in [
        "TapeHub 测试失败",
        "TapeHub 连接正常",
        "X-Api-Key 验证通过",
        "X-Api-Key 验证失败",
    ] {
        assert!(
            app.toasts.iter().all(|toast| toast.title != stale),
            "旧结果不得弹出提示：{stale}"
        );
    }
    server.join().unwrap();
}

#[test]
fn silent_health_poll_keeps_status_dot_color() {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 2048];
            let _ = stream.read(&mut buffer).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
        }
    });
    let mut app = test_app();
    app.settings.tapehub_url = url.clone();
    app.tapehub_status = TapeHubStatus::Online;
    app.schedule_health_poll();

    // 未到点不发起检查。
    app.poll_health_poll();
    assert!(app.tapehub_test.is_none(), "未到轮询时刻不应发起检查");
    assert_eq!(app.tapehub_status, TapeHubStatus::Online);

    // 到点：后台静默检查，状态点保持原色，不切入黄色，也不产生提示。
    app.next_health_poll = Some(Instant::now());
    app.poll_health_poll();

    assert!(app.next_health_poll.is_none());
    assert!(app.tapehub_test.is_some(), "到点应发起后台检查");
    assert!(!app.tapehub_test_notify, "静默轮询不弹提示");
    assert_eq!(
        app.tapehub_status,
        TapeHubStatus::Online,
        "静默轮询不得把状态点切成黄色"
    );
    assert!(app.toasts.is_empty());

    // 对照：手动测试在结果返回前切入黄色并开启提示。
    let mut manual = test_app();
    manual.settings.tapehub_url = url;
    manual.tapehub_status = TapeHubStatus::Online;
    manual.start_tapehub_test();
    assert_eq!(manual.tapehub_status, TapeHubStatus::Checking);
    assert!(manual.tapehub_test_notify);
    server.join().unwrap();
}

#[test]
fn health_poll_is_not_scheduled_when_interval_is_zero_or_url_is_empty() {
    let mut app = test_app();
    app.next_health_poll = Some(Instant::now());
    app.settings.tapehub_health_poll_seconds = 0;

    app.on_settings_preview();

    assert!(app.next_health_poll.is_none(), "轮询间隔为 0 时不调度");

    // 对照：间隔非零且地址非空时按间隔调度。
    app.settings.tapehub_health_poll_seconds = 60;
    app.on_settings_preview();
    let next = app.next_health_poll.expect("间隔 60 秒应调度轮询");
    assert!(next > Instant::now());

    app.next_health_poll = Some(Instant::now());
    app.settings.tapehub_url = String::new();
    app.on_settings_preview();
    assert!(app.next_health_poll.is_none(), "地址为空时不调度");
}
