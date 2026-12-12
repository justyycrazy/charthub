//! 见 `tests.rs`。

use super::super::*;
use super::common::*;

#[test]
fn client_merges_pages_and_preserves_partial_warning() {
    let (url, requests, server) = serve(vec![
        (200, partial_page(0, PAGE_LIMIT)),
        (200, partial_page(PAGE_LIMIT, 1)),
    ]);
    let client = TapeHubHttpClient::new(url, "secret-key").unwrap();
    let result = client.fetch_candles(&test_request(), 40).unwrap();
    assert_eq!(result.candles.len(), PAGE_LIMIT + 1);
    assert_eq!(result.provider, "tqsdk");
    assert!(result.partial);
    assert_eq!(result.warnings, vec!["truncated"]);
    let first = requests.recv().unwrap();
    let second = requests.recv().unwrap();
    assert!(first.contains("offset=0"));
    assert!(first.contains("limit=5000"));
    assert!(second.contains("offset=5000"));
    assert_eq!(api_key_header(&first), Some("secret-key"));
    assert_eq!(api_key_header(&second), Some("secret-key"));
    server.join().unwrap();
}

#[test]
fn client_bounds_warning_elements_before_aggregation() {
    let mut value = serde_json::from_str::<serde_json::Value>(&page(0, 1)).unwrap();
    value["warnings"] = serde_json::json!(
        (0..MAX_WARNINGS + 50)
            .map(|index| format!("warning-{index}"))
            .collect::<Vec<_>>()
    );
    let (url, _requests, server) = serve(vec![(200, value.to_string())]);
    let client = TapeHubHttpClient::new(url, "").unwrap();

    let bars = client.fetch_candles(&test_request(), 40).unwrap();
    assert_eq!(bars.warnings.len(), MAX_WARNINGS);
    assert!(bars.warnings[0] == "warning-0");
    assert!(
        bars.warnings
            .last()
            .is_some_and(|warning| warning.ends_with(WARNING_OMISSION_SUFFIX))
    );
    server.join().unwrap();
}

#[test]
fn bounded_warnings_still_validate_elements_beyond_retention_limit() {
    let mut value = serde_json::from_str::<serde_json::Value>(&page(0, 1)).unwrap();
    let mut warnings = vec!["warning".to_owned(); MAX_WARNINGS + 1];
    warnings.push("last-string".to_owned());
    value["warnings"] = serde_json::json!(warnings);
    value["warnings"][MAX_WARNINGS + 1] = serde_json::json!(42);

    assert!(serde_json::from_value::<BarsEnvelope>(value).is_err());
}

#[test]
fn warning_collection_deduplicates_and_bounds_output() {
    let mut warnings = ResponseWarnings::default();
    let mut seen = std::collections::HashSet::new();
    warnings.push("重复".to_owned(), &mut seen);
    warnings.push("重复".to_owned(), &mut seen);
    assert_eq!(warnings.items, vec!["重复"]);
    assert!(!warnings.omitted);

    for index in 0..MAX_WARNINGS {
        warnings.push(format!("warning-{index}"), &mut seen);
    }
    assert!(warnings.omitted);
    assert_eq!(warnings.items.len(), MAX_WARNINGS);

    let bounded = warnings.into_bounded_text();
    assert!(bounded.len() <= MAX_WARNINGS);
    assert!(bounded.join("；").len() <= MAX_WARNING_TEXT_BYTES);
    assert!(bounded.last().is_some_and(|text| text.contains("已省略")));
}

#[test]
fn warning_redaction_happens_before_truncation() {
    let secret = "s".repeat(32);
    let warning = format!(
        "{}{secret}",
        "x".repeat(MAX_WARNING_TEXT_BYTES - secret.len() / 2)
    );
    let mut value = serde_json::from_str::<serde_json::Value>(&page(0, 1)).unwrap();
    value["warnings"] = serde_json::json!([warning]);
    let (url, _requests, server) = serve(vec![(200, value.to_string())]);
    let client = TapeHubHttpClient::new(url, &secret).unwrap();
    let bars = client.fetch_candles(&test_request(), 40).unwrap();
    let text = bars.warnings.join("；");
    assert!(!text.contains(&secret[..16]));
    server.join().unwrap();
}

#[test]
fn warning_text_limit_preserves_utf8_boundaries() {
    let mut warnings = ResponseWarnings::default();
    let mut seen = std::collections::HashSet::new();
    warnings.push("汉".repeat(MAX_WARNING_TEXT_BYTES), &mut seen);
    let bounded = warnings.into_bounded_text();
    assert_eq!(bounded.len(), 1);
    assert!(bounded[0].len() <= MAX_WARNING_TEXT_BYTES);
    assert!(bounded[0].ends_with(WARNING_OMISSION_SUFFIX));
}

#[test]
fn client_rejects_variant_change_between_pages() {
    let mut second = serde_json::from_str::<serde_json::Value>(&page(PAGE_LIMIT, 1))
        .expect("第二页响应应可解析");
    second["meta"]["variant"] = serde_json::json!("different-variant");
    let (url, _requests, server) =
        serve(vec![(200, page(0, PAGE_LIMIT)), (200, second.to_string())]);
    let client = TapeHubHttpClient::new(url, "").unwrap();

    assert!(matches!(
        client.fetch_candles(&test_request(), 40),
        Err(TapeHubError::InvalidData(message)) if message.contains("variant")
    ));
    server.join().unwrap();
}

/// 修改 [`page`] 生成的响应后序列化，用于构造越界的分页响应。
fn edited_page(offset: usize, count: usize, edit: impl FnOnce(&mut serde_json::Value)) -> String {
    let mut value =
        serde_json::from_str::<serde_json::Value>(&page(offset, count)).expect("分页响应应可解析");
    edit(&mut value);
    value.to_string()
}

#[test]
fn client_marks_partial_when_page_limit_is_reached() {
    // 每页都满且自身不声明 partial：用尽 8 页仍未到末尾时由客户端标记不完整。
    let pages: Vec<(u16, String)> = (0..MAX_PAGES)
        .map(|index| (200, page(index * PAGE_LIMIT, PAGE_LIMIT)))
        .collect();
    let (url, requests, server) = serve(pages);
    let client = TapeHubHttpClient::new(url, "").unwrap();

    let result = client.fetch_candles(&test_request(), 40).unwrap();

    assert_eq!(result.candles.len(), MAX_PAGES * PAGE_LIMIT);
    assert!(result.partial, "页数用尽仍未到末尾应标记为不完整");
    assert_eq!(
        result.warnings,
        vec![format!("已达到客户端 {MAX_PAGES} 页分页保护上限")]
    );
    for index in 0..MAX_PAGES {
        assert!(
            requests
                .recv()
                .unwrap()
                .contains(&format!("offset={}", index * PAGE_LIMIT))
        );
    }
    assert!(requests.try_recv().is_err(), "达到页数上限后不再请求下一页");
    server.join().unwrap();
}

#[test]
fn client_stops_at_short_last_page_without_page_limit_warning() {
    // 第 8 页未满：已到末尾，不属于页数用尽，不标记不完整也不产生 warning。
    let mut pages: Vec<(u16, String)> = (0..MAX_PAGES - 1)
        .map(|index| (200, page(index * PAGE_LIMIT, PAGE_LIMIT)))
        .collect();
    pages.push((200, page((MAX_PAGES - 1) * PAGE_LIMIT, 1)));
    let (url, _requests, server) = serve(pages);
    let client = TapeHubHttpClient::new(url, "").unwrap();

    let result = client.fetch_candles(&test_request(), 40).unwrap();

    assert_eq!(result.candles.len(), (MAX_PAGES - 1) * PAGE_LIMIT + 1);
    assert!(!result.partial);
    assert!(result.warnings.is_empty());
    server.join().unwrap();
}

#[test]
fn client_rejects_count_mismatch() {
    for count in [0, 2] {
        let body = edited_page(0, 1, |value| {
            value["meta"]["count"] = serde_json::json!(count);
        });
        let (url, _requests, server) = serve(vec![(200, body)]);
        let client = TapeHubHttpClient::new(url, "").unwrap();
        assert!(
            matches!(
                client.fetch_candles(&test_request(), 40),
                Err(TapeHubError::InvalidData(message)) if message.contains("meta.count")
            ),
            "meta.count = {count} 与实际 1 根不符时应被拒绝"
        );
        server.join().unwrap();
    }
}

#[test]
fn client_rejects_cross_page_duplicate_or_unordered_timestamps() {
    let base = parse_rfc3339("2026-01-01T00:00:00+08:00").unwrap();
    // 第二页首根：与第一页最后一根相同 → 重复；早于第一页最后一根 → 乱序。
    let timestamps = [
        base + time::SignedDuration::minutes((PAGE_LIMIT - 1) as i64 * 5),
        base + time::SignedDuration::minutes(5),
    ];
    for timestamp in timestamps {
        let second = edited_page(PAGE_LIMIT, 1, |value| {
            value["data"]["bars"][0]["timestamp"] =
                serde_json::json!(timestamp.format(&Rfc3339).unwrap());
        });
        let (url, _requests, server) = serve(vec![(200, page(0, PAGE_LIMIT)), (200, second)]);
        let client = TapeHubHttpClient::new(url, "").unwrap();
        assert!(
            matches!(
                client.fetch_candles(&test_request(), 40),
                Err(TapeHubError::InvalidData(message))
                    if message.contains("第 5001 根") && message.contains("时间戳重复或乱序")
            ),
            "第二页首根时间 {} 应被拒绝",
            timestamp.format(&Rfc3339).unwrap()
        );
        server.join().unwrap();
    }
}

#[test]
fn client_rejects_provider_change_between_pages() {
    let second = edited_page(PAGE_LIMIT, 1, |value| {
        value["meta"]["provider"] = serde_json::json!("different-provider");
    });
    let (url, _requests, server) = serve(vec![(200, page(0, PAGE_LIMIT)), (200, second)]);
    let client = TapeHubHttpClient::new(url, "").unwrap();

    assert!(matches!(
        client.fetch_candles(&test_request(), 40),
        Err(TapeHubError::InvalidData(message)) if message.contains("Provider/variant")
    ));
    server.join().unwrap();
}

#[test]
fn invalid_utf8_response_is_invalid_data_not_request_failure() {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0u8; 2048];
        let _ = stream.read(&mut buffer).unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\n\xff")
            .unwrap();
    });
    let client = TapeHubHttpClient::new(url, "").unwrap();

    assert!(matches!(
        client.resolve_instruments("600519"),
        Err(TapeHubError::InvalidData(message)) if message.contains("UTF-8")
    ));
    server.join().unwrap();
}
