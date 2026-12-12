//! 见 `tests.rs`。

use super::super::*;
use super::common::*;

#[test]
fn normalize_base_url_adds_scheme_and_trims_slash() {
    assert_eq!(
        normalize_base_url("127.0.0.1:8000"),
        "http://127.0.0.1:8000"
    );
    assert_eq!(normalize_base_url(" http://x.y:8080/ "), "http://x.y:8080");
    assert_eq!(normalize_base_url("https://a.b//"), "https://a.b");
}

#[test]
fn api_key_is_sent_to_capabilities_but_never_to_health() {
    let capabilities = serde_json::json!({"data": {"providers": []}}).to_string();
    let (url, requests, server) = serve(vec![(200, capabilities), (200, String::new())]);
    let client = TapeHubHttpClient::new(url, "secret-key").unwrap();

    client.validate_api_key().unwrap();
    client.ping().unwrap();

    let capabilities_request = requests.recv().unwrap();
    assert!(capabilities_request.starts_with("GET /v1/capabilities "));
    assert_eq!(api_key_header(&capabilities_request), Some("secret-key"));
    let health_request = requests.recv().unwrap();
    assert!(health_request.starts_with("GET /health "));
    assert_eq!(api_key_header(&health_request), None);
    server.join().unwrap();
}

#[test]
fn api_key_is_not_forwarded_on_cross_origin_redirect() {
    use std::io::{Read, Write};
    use std::sync::mpsc;

    let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    target.set_nonblocking(true).unwrap();
    let target_url = format!("http://{}", target.local_addr().unwrap());
    let (stop_tx, stop_rx) = mpsc::channel();
    let target_thread = std::thread::spawn(move || {
        loop {
            if stop_rx.try_recv().is_ok() {
                return None;
            }
            let accepted = target.accept();
            match accepted {
                Ok((mut stream, _)) => {
                    let mut buffer = [0u8; 8192];
                    let size = stream.read(&mut buffer).unwrap();
                    let request = String::from_utf8_lossy(&buffer[..size]).into_owned();
                    let response = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                    stream.write_all(response.as_bytes()).unwrap();
                    return Some(request);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("目标服务接收失败：{error}"),
            }
        }
    });

    let redirector = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let redirect_url = format!("http://{}", redirector.local_addr().unwrap());
    let redirect_thread = std::thread::spawn(move || {
        let (mut stream, _) = redirector.accept().unwrap();
        let mut buffer = [0u8; 8192];
        let size = stream.read(&mut buffer).unwrap();
        let request = String::from_utf8_lossy(&buffer[..size]).into_owned();
        let response = format!(
            "HTTP/1.1 302 Found\r\nLocation: {target_url}/v1/capabilities\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(response.as_bytes()).unwrap();
        request
    });

    let client = TapeHubHttpClient::new(redirect_url, "secret-key").unwrap();
    let result = client.validate_api_key();
    let initial_request = redirect_thread.join().unwrap();
    let _ = stop_tx.send(());
    let forwarded_request = target_thread.join().unwrap();

    assert!(initial_request.contains("secret-key"));
    assert!(matches!(
        result,
        Err(TapeHubError::Status(reqwest::StatusCode::FOUND))
    ));
    assert!(forwarded_request.is_none());
}

#[test]
fn response_body_limit_is_enforced() {
    let (url, _requests, server) = serve(vec![(200, "123456789".to_owned())]);
    let client = TapeHubHttpClient::new(url, "").unwrap();
    let response = client
        .client
        .get(format!("{}/", client.base_url))
        .send()
        .unwrap();
    assert!(matches!(
        read_response_text(response, 8, RequestTimeout::FIXED),
        Err(TapeHubError::ResponseTooLarge { limit: 8 })
    ));
    server.join().unwrap();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        use std::io::{Read, Write};

        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0u8; 2048];
        let _ = stream.read(&mut buffer).unwrap();
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n1234567\xe6\xb1\x89",
            )
            .unwrap();
    });
    let response = client.client.get(url).send().unwrap();
    assert!(matches!(
        read_response_text(response, 8, RequestTimeout::FIXED),
        Err(TapeHubError::ResponseTooLarge { limit: 8 })
    ));
    server.join().unwrap();
}

#[test]
fn empty_api_key_omits_authentication_header() {
    let capabilities = serde_json::json!({"data": {}}).to_string();
    let (url, requests, server) = serve(vec![(200, capabilities)]);
    let client = TapeHubHttpClient::new(url, "").unwrap();

    client.validate_api_key().unwrap();

    let request = requests.recv().unwrap();
    assert_eq!(api_key_header(&request), None);
    server.join().unwrap();
}

#[test]
fn whitespace_api_key_is_preserved_in_request() {
    let capabilities = serde_json::json!({"data": {}}).to_string();
    let (url, requests, server) = serve(vec![(200, capabilities)]);
    let client = TapeHubHttpClient::new(url, " ").unwrap();

    client.validate_api_key().unwrap();

    let request = requests.recv().unwrap();
    let value = request.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("x-api-key").then_some(value)
    });
    assert_eq!(value, Some("  "));
    server.join().unwrap();
}

#[test]
fn capabilities_validation_checks_large_json_without_retaining_a_value_tree() {
    let large = format!("[{}]", vec!["0"; 100_000].join(","));
    let (url, _requests, server) = serve(vec![(200, large)]);
    let client = TapeHubHttpClient::new(url, "").unwrap();
    client.validate_api_key().unwrap();
    server.join().unwrap();

    let (url, _requests, server) = serve(vec![(200, "[".to_owned())]);
    let client = TapeHubHttpClient::new(url, "").unwrap();
    assert!(matches!(
        client.validate_api_key(),
        Err(TapeHubError::Json(_))
    ));
    server.join().unwrap();
}

#[test]
fn capabilities_validation_decodes_api_error() {
    let body = serde_json::json!({
        "error": {
            "code": "INVALID_API_KEY",
            "message": "Invalid API key.",
            "request_id": "req_capabilities"
        }
    })
    .to_string();
    let (url, _requests, server) = serve(vec![(401, body)]);
    let client = TapeHubHttpClient::new(url, "bad-key").unwrap();

    let error = client.validate_api_key().unwrap_err();
    assert!(matches!(
        error,
        TapeHubError::Api { ref code, ref request_id, .. }
            if code == "INVALID_API_KEY" && request_id == "req_capabilities"
    ));
    server.join().unwrap();
}

#[test]
fn client_decodes_instrument_candidates() {
    let body = serde_json::json!({
        "data": {
            "query": "000001",
            "ambiguous": true,
            "candidates": [
                {
                    "instrument": "CN-SSE-000001",
                    "market": "CN",
                    "exchange": "SSE",
                    "symbol": "000001",
                    "asset_type": "index"
                },
                {
                    "instrument": "CN-SZSE-000001",
                    "market": "CN",
                    "exchange": "SZSE",
                    "symbol": "000001",
                    "asset_type": "stock"
                }
            ]
        },
        "meta": {"request_id": "req_resolve"}
    })
    .to_string();
    let (url, requests, server) = serve(vec![(200, body)]);
    let client = TapeHubHttpClient::new(url, "secret-key").unwrap();
    let candidates = client.resolve_instruments("000001").unwrap();
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].asset_type.as_deref(), Some("index"));
    let request = requests.recv().unwrap();
    assert!(request.contains("q=000001"));
    assert_eq!(api_key_header(&request), Some("secret-key"));
    server.join().unwrap();
}

#[test]
fn candidate_validation_deduplicates_complete_rows() {
    let row = candidate("CN-SSE-600519", "CN", "SSE", Some("stock"));
    let validated = validate_candidates(vec![row.clone(), row]).unwrap();
    assert_eq!(validated.len(), 1);
    assert_eq!(validated[0].instrument, "CN-SSE-600519");
}

#[test]
fn candidate_validation_rejects_too_many_unique_rows() {
    let rows = (0..=MAX_INSTRUMENT_CANDIDATES)
        .map(|index| {
            let instrument = format!("CN-SSE-{index}");
            candidate(&instrument, "CN", "SSE", Some("stock"))
        })
        .collect();
    assert!(matches!(
        validate_candidates(rows),
        Err(TapeHubError::InvalidData(message)) if message.contains("200")
    ));
}

#[test]
fn candidate_validation_rejects_overlong_fields() {
    let instrument = format!("CN-SSE-{}", "A".repeat(MAX_INSTRUMENT_FIELD_BYTES + 1));
    let row = candidate(&instrument, "CN", "SSE", Some("stock"));
    assert!(matches!(
        validate_candidates(vec![row]),
        Err(TapeHubError::InvalidData(message)) if message.contains("256")
    ));
}

#[test]
fn explicit_candidates_project_to_chart_selection_without_mutating_reference() {
    let index = candidate("CN-SSE-000001", "CN", "SSE", Some("index"))
        .instrument_ref()
        .unwrap();
    assert_eq!(index.symbol(), Some("000001"));
    let selection = index.chart_selection().unwrap();
    assert_eq!(selection.asset, AssetType::Stock);
    assert_eq!(selection.segment, Some(MarketSegment::CnIndex));
    assert_eq!(selection.exchange, Exchange::Sse);
    assert_eq!(index.asset_type.as_deref(), Some("index"));

    let main = candidate("CN-SHFE-AU", "CN", "SHFE", Some("continuous"))
        .instrument_ref()
        .unwrap();
    let selection = main.chart_selection().unwrap();
    assert_eq!(selection.asset, AssetType::Commodity);
    assert_eq!(selection.segment, Some(MarketSegment::CnMain));
    assert_eq!(selection.exchange, Exchange::Shfe);

    let forex = candidate("GLOBAL-OTC-EURUSD", "GLOBAL", "OTC", Some("forex"))
        .instrument_ref()
        .unwrap();
    let selection = forex.chart_selection().unwrap();
    assert_eq!(selection.asset, AssetType::Forex);
    assert_eq!(selection.segment, None);
    assert_eq!(selection.exchange, Exchange::Global);
}

#[test]
fn null_asset_type_is_not_rewritten_or_inferred() {
    for candidate in [
        candidate("HK-HKEX-00700", "HK", "HKEX", None),
        candidate("US-NASDAQ-AAPL", "US", "NASDAQ", None),
    ] {
        let reference = candidate.instrument_ref().unwrap();
        assert_eq!(reference.asset_type, None);
        assert!(matches!(
            reference.chart_selection(),
            Err(crate::model::market::InstrumentSelectionError::MissingAssetType)
        ));
    }
}

#[test]
fn resolved_candidate_rejects_unsupported_or_inconsistent_rows() {
    let option = candidate("CN-CZCE-MA2701", "CN", "CZCE", Some("commodity-option"))
        .instrument_ref()
        .unwrap();
    assert!(option.chart_selection().is_err());
    let mut inconsistent = candidate("CN-SSE-600519", "CN", "SSE", Some("stock"));
    inconsistent.symbol = "600000".to_owned();
    assert!(inconsistent.instrument_ref().is_none());
}

#[test]
fn bars_timeout_preserves_valid_values_and_defaults_out_of_range_values() {
    for input in [1, 10, 60] {
        let timeout = RequestTimeout::bars(input);
        assert_eq!(timeout.seconds, input);
        assert_eq!(timeout.duration(), Duration::from_secs(input));
    }
    for input in [0, 61, u64::MAX] {
        let timeout = RequestTimeout::bars(input);
        assert_eq!(timeout.seconds, 10);
        assert_eq!(timeout.duration(), Duration::from_secs(10));
    }
}

#[test]
fn out_of_range_bars_timeout_uses_bounded_default() {
    let (url, server) = serve_slow(Duration::from_millis(100), page(0, 1));
    let client = TapeHubHttpClient::new(url, "").unwrap();
    let result = client.fetch_candles(&test_request(), 61).unwrap();
    assert_eq!(result.candles.len(), 1);
    server.join().unwrap();
}

#[test]
fn finite_bars_timeout_rejects_slow_response() {
    let (url, server) = serve_slow(Duration::from_millis(1200), page(0, 1));
    let client = TapeHubHttpClient::new(url, "secret-key").unwrap();
    let error = client.fetch_candles(&test_request(), 1).unwrap_err();
    assert!(matches!(
        error,
        TapeHubError::Timeout {
            seconds: 1,
            origin: TimeoutSource::UserSetting
        }
    ));
    // 文案直说超时、带上配置秒数并指向设置项，且不含 API Key。
    let text = error.to_string();
    assert!(text.contains("请求超时"), "{text}");
    assert!(text.contains("1 秒"), "{text}");
    assert!(text.contains("数据查询超时"), "{text}");
    assert!(!text.contains("secret-key"), "{text}");
    server.join().unwrap();
}

#[test]
fn bars_timeout_while_reading_body_is_timeout() {
    // 响应头已到、响应体超时未完成：读取阶段的超时同样归为 Timeout，而不是 Request。
    let (url, server) = serve_slow_body(Duration::from_millis(1200), page(0, 1));
    let client = TapeHubHttpClient::new(url, "secret-key").unwrap();
    let error = client.fetch_candles(&test_request(), 1).unwrap_err();
    assert!(matches!(
        error,
        TapeHubError::Timeout {
            seconds: 1,
            origin: TimeoutSource::UserSetting
        }
    ));
    assert!(!error.to_string().contains("secret-key"));
    server.join().unwrap();
}

#[test]
fn resolve_timeout_reports_fixed_limit() {
    // 品种解析固定 3 秒，不受「数据查询超时」影响：文案不应指向该设置。
    let (url, server) = serve_slow(Duration::from_millis(3500), page(0, 1));
    let client = TapeHubHttpClient::new(url, "").unwrap();
    let error = client.resolve_instruments("600519").unwrap_err();
    server.join().unwrap();
    assert!(matches!(
        error,
        TapeHubError::Timeout {
            seconds: FIXED_TIMEOUT_SECONDS,
            origin: TimeoutSource::Fixed
        }
    ));
    let text = error.to_string();
    assert!(text.contains("请求超时"), "{text}");
    assert!(text.contains("3 秒"), "{text}");
    assert!(!text.contains("数据查询超时"), "{text}");
}

#[test]
fn dropped_connection_is_request_error_not_timeout() {
    let (url, server) = serve_disconnect();
    let client = TapeHubHttpClient::new(url, "").unwrap();
    let error = client.fetch_candles(&test_request(), 40).unwrap_err();
    server.join().unwrap();
    assert!(matches!(error, TapeHubError::Request(_)), "{error}");
}

#[test]
fn bars_timeout_message_uses_normalized_seconds() {
    let message = |timeout: RequestTimeout| {
        TapeHubError::Timeout {
            seconds: timeout.seconds,
            origin: timeout.source,
        }
        .to_string()
    };
    let bars = message(RequestTimeout::bars(10));
    assert!(bars.starts_with("请求超时"), "{bars}");
    assert!(bars.contains("10 秒"), "{bars}");
    assert!(bars.contains("数据查询超时"), "{bars}");

    let out_of_range = message(RequestTimeout::bars(u64::MAX));
    assert!(out_of_range.contains("10 秒"), "{out_of_range}");
    assert!(out_of_range.contains("数据查询超时"), "{out_of_range}");
}

/// 子进程标记：存在时本测试只做「带代理环境变量发请求」这一半。
const PROXY_CHILD_ENV: &str = "CHARTHUB_TEST_PROXY_CHILD";
/// 本测试在测试二进制里的完整名字，父进程用它精确地重跑自己。
const PROXY_CHILD_TEST: &str = "data::tapehub_http::tests::client::environment_proxies_are_ignored";
/// reqwest 会读取的全部代理环境变量。
const PROXY_ENV_VARS: [&str; 6] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

#[test]
fn environment_proxies_are_ignored() {
    // 改环境变量在 2024 edition 是 `unsafe`，而本项目不允许 `unsafe`：
    // 改用子进程提供带代理变量的环境，子进程只跑本测试的后半段。
    if std::env::var_os(PROXY_CHILD_ENV).is_some() {
        request_reaches_server_despite_proxy_environment();
        return;
    }

    // 「代理」只监听、不应答：请求若被送来这里，就会挂到超时。
    let dummy_proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    dummy_proxy.set_nonblocking(true).unwrap();
    let proxy_url = format!("http://{}", dummy_proxy.local_addr().unwrap());

    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", PROXY_CHILD_TEST])
        .env(PROXY_CHILD_ENV, "1");
    for var in PROXY_ENV_VARS {
        command.env(var, &proxy_url);
    }
    // NO_PROXY 会让回环地址绕过代理，从而掩盖回归：子进程里不能保留它。
    command.env_remove("NO_PROXY");
    command.env_remove("no_proxy");
    let output = command.output().unwrap();

    // libtest 把测试内的 panic 捕获后输出到 stdout，两路都要带上。
    assert!(
        output.status.success(),
        "子进程测试失败：\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let contacted = match dummy_proxy.accept() {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => false,
        Err(error) => panic!("检查哑代理失败：{error}"),
    };
    assert!(!contacted, "请求被送到了环境变量指定的代理");
}

fn request_reaches_server_despite_proxy_environment() {
    let (url, requests, server) = serve(vec![(200, String::new())]);
    let client = TapeHubHttpClient::new(url, "").unwrap();
    client.ping().unwrap();
    assert!(requests.recv().unwrap().starts_with("GET /health "));
    server.join().unwrap();
}
