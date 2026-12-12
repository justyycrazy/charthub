//! 见 `tests.rs`。

use super::super::*;
use super::common::*;

#[test]
fn client_accepts_canonical_uppercase_response_for_verbatim_lowercase_request() {
    let mut request = test_request();
    request.instrument = "CN-SHFE-au".to_owned();
    let (url, requests, server) = serve(vec![(200, page(0, 1))]);
    let client = TapeHubHttpClient::new(url, "").unwrap();
    let result = client.fetch_candles(&request, 40).unwrap();
    assert_eq!(result.instrument, "CN-SHFE-AU");
    assert!(requests.recv().unwrap().contains("CN-SHFE-au"));
    server.join().unwrap();
}

#[test]
fn client_decodes_api_error_envelope() {
    let body = serde_json::json!({
        "error": {
            "code": "PROVIDER_DISABLED",
            "message": "Remote provider is disabled.",
            "request_id": "req_test",
            "details": {}
        }
    })
    .to_string();
    let (url, _requests, server) = serve(vec![(409, body)]);
    let client = TapeHubHttpClient::new(url, "").unwrap();
    let error = client.fetch_candles(&test_request(), 40).unwrap_err();
    assert!(matches!(
        error,
        TapeHubError::Api { ref code, ref request_id, .. }
            if code == "PROVIDER_DISABLED" && request_id == "req_test"
    ));
    server.join().unwrap();
}

#[test]
fn client_bounds_truncates_and_redacts_api_errors() {
    let secret = "request-secret";
    let body = serde_json::json!({
        "error": {
            "code": "REMOTE_ERROR",
            "message": format!("{secret}:{}", "x".repeat(2 * 1024 * 1024)),
            "request_id": "req_test"
        }
    })
    .to_string();
    let (url, _requests, server) = serve(vec![(500, body)]);
    let client = TapeHubHttpClient::new(url, secret).unwrap();
    let error = client.fetch_candles(&test_request(), 40).unwrap_err();
    let text = error.to_string();
    assert!(text.len() <= 2048, "错误长度：{}", text.len());
    assert!(!text.contains(secret));
    assert!(text.contains("[已脱敏]"));
    assert!(text.contains("已截断"));
    server.join().unwrap();
}

#[test]
fn short_api_keys_hide_secrets_while_whitespace_only_keys_preserve_errors() {
    let body = serde_json::json!({
        "error": {
            "code": "REMOTE_ERROR",
            "message": "prefixasuffix",
            "request_id": "req_test"
        }
    })
    .to_string();
    let (url, _requests, server) = serve(vec![(500, body)]);
    let client = TapeHubHttpClient::new(url, "a").unwrap();
    let error = client.fetch_candles(&test_request(), 40).unwrap_err();
    assert!(matches!(
        &error,
        TapeHubError::Api { message, .. } if message == crate::data::REDACTED_EXTERNAL_TEXT
    ));
    let text = error.to_string();
    assert!(!text.contains("prefix"));
    assert!(!text.contains("suffix"));
    server.join().unwrap();

    for secret in [" ", "\t"] {
        let body = serde_json::json!({
            "error": {
                "code": "REMOTE_ERROR",
                "message": "Invalid API key.",
                "request_id": "req_test"
            }
        })
        .to_string();
        let (url, _requests, server) = serve(vec![(500, body)]);
        let client = TapeHubHttpClient::new(url, secret).unwrap();
        let error = client.fetch_candles(&test_request(), 40).unwrap_err();
        assert!(matches!(
            &error,
            TapeHubError::Api { message, .. } if message == "Invalid API key."
        ));
        server.join().unwrap();
    }
}

#[test]
fn client_sanitizes_success_display_fields_with_request_key() {
    let (url, _requests, server) = serve(vec![(200, page(0, 1))]);
    let client = TapeHubHttpClient::new(url, "tqsdk").unwrap();
    let bars = client.fetch_candles(&test_request(), 40).unwrap();
    assert_eq!(bars.provider, crate::data::REDACTED_EXTERNAL_TEXT);
    assert_eq!(bars.variant, crate::data::REDACTED_EXTERNAL_TEXT);
    server.join().unwrap();
}

#[test]
fn client_rejects_overlong_api_error_fields() {
    let body = serde_json::json!({
        "error": {
            "code": "x".repeat(MAX_API_FIELD_BYTES + 1),
            "message": "bad",
            "request_id": "req_test"
        }
    })
    .to_string();
    let (url, _requests, server) = serve(vec![(500, body)]);
    let client = TapeHubHttpClient::new(url, "").unwrap();
    assert!(matches!(
        client.fetch_candles(&test_request(), 40),
        Err(TapeHubError::InvalidData(message)) if message.contains("256")
    ));
    server.join().unwrap();
}

#[test]
fn client_rejects_overlong_provider_and_variant() {
    for field in ["provider", "variant"] {
        let mut value = serde_json::from_str::<serde_json::Value>(&page(0, 1)).unwrap();
        value["meta"][field] = serde_json::Value::String("x".repeat(100 * 1024));
        let (url, _requests, server) = serve(vec![(200, value.to_string())]);
        let client = TapeHubHttpClient::new(url, "").unwrap();
        assert!(matches!(
            client.fetch_candles(&test_request(), 40),
            Err(TapeHubError::InvalidData(message)) if message.contains(field)
        ));
        server.join().unwrap();
    }
}

#[test]
fn json_errors_omit_overlong_input_values() {
    let raw = "x".repeat(1024 * 1024);
    let mut value = serde_json::from_str::<serde_json::Value>(&page(0, 1)).unwrap();
    value["data"]["bars"][0]["open"] = serde_json::Value::String(raw.clone());
    let (url, _requests, server) = serve(vec![(200, value.to_string())]);
    let client = TapeHubHttpClient::new(url, "").unwrap();
    let error = client.fetch_candles(&test_request(), 40).unwrap_err();
    let text = error.to_string();
    assert!(matches!(error, TapeHubError::Json(_)));
    assert!(text.len() < 256, "错误长度：{}", text.len());
    assert!(!text.contains(&raw));
    server.join().unwrap();
}

#[test]
fn client_reports_empty_market_result() {
    let (url, _requests, server) = serve(vec![(200, page(0, 0))]);
    let client = TapeHubHttpClient::new(url, "").unwrap();
    assert!(matches!(
        client.fetch_candles(&test_request(), 40),
        Err(TapeHubError::Empty)
    ));
    server.join().unwrap();
}

#[test]
fn instrument_mapping_covers_market_segments() {
    let stock = build_instrument(
        AssetType::Stock,
        Some(MarketSegment::CnStock),
        Some(Exchange::Sse),
        "600519",
    )
    .unwrap();
    assert_eq!(stock, "CN-SSE-600519");
    let hk = build_instrument(
        AssetType::Stock,
        Some(MarketSegment::HkStock),
        Some(Exchange::Hkex),
        "700",
    )
    .unwrap();
    assert_eq!(hk, "HK-HKEX-700");
    let main = build_instrument(
        AssetType::Commodity,
        Some(MarketSegment::CnMain),
        Some(Exchange::Shfe),
        "AU",
    )
    .unwrap();
    assert_eq!(main, "CN-SHFE-AU");
    let weighted = build_instrument(
        AssetType::Commodity,
        Some(MarketSegment::CnWeighted),
        Some(Exchange::Dce),
        "M",
    )
    .unwrap();
    assert_eq!(weighted, "CN-DCE-M");
    let contract = build_instrument(
        AssetType::Commodity,
        Some(MarketSegment::CnContract),
        Some(Exchange::Czce),
        "MA2701",
    )
    .unwrap();
    assert_eq!(contract, "CN-CZCE-MA2701");
    assert_eq!(
        build_instrument(AssetType::Forex, None, Some(Exchange::Global), "EURUSD").unwrap(),
        "GLOBAL-OTC-EURUSD"
    );
    assert_eq!(
        build_instrument(AssetType::Crypto, None, Some(Exchange::Global), "BTCUSD").unwrap(),
        "GLOBAL-CRYPTO-BTCUSD"
    );
}

#[test]
fn instrument_mapping_preserves_symbol_verbatim() {
    assert_eq!(
        build_instrument(
            AssetType::Stock,
            Some(MarketSegment::CnStock),
            Some(Exchange::Sse),
            "600519.SH",
        )
        .unwrap(),
        "CN-SSE-600519.SH"
    );
    assert_eq!(
        build_instrument(
            AssetType::Stock,
            Some(MarketSegment::CnStock),
            Some(Exchange::Sse),
            " sh600519 ",
        )
        .unwrap(),
        "CN-SSE- sh600519 "
    );
    assert_eq!(
        build_instrument(
            AssetType::Commodity,
            Some(MarketSegment::CnMain),
            Some(Exchange::Shfe),
            "Au9999",
        )
        .unwrap(),
        "CN-SHFE-Au9999"
    );
    assert_eq!(
        build_instrument(AssetType::Forex, None, Some(Exchange::Global), "eur/usd").unwrap(),
        "GLOBAL-OTC-eur/usd"
    );
    assert_eq!(
        build_instrument(AssetType::Crypto, None, Some(Exchange::Global), "BTCUSDT").unwrap(),
        "GLOBAL-CRYPTO-BTCUSDT"
    );
}

#[test]
fn request_mapping_requires_explicit_market_levels() {
    assert!(matches!(
        build_bars_request(
            "auto",
            AssetType::Stock,
            None,
            None,
            "600519",
            IntervalId::D1,
            (None, None),
        ),
        Err(TapeHubError::MissingSegment)
    ));
    assert!(matches!(
        build_bars_request(
            "auto",
            AssetType::Stock,
            Some(MarketSegment::CnStock),
            None,
            "600519",
            IntervalId::D1,
            (None, None),
        ),
        Err(TapeHubError::MissingExchange)
    ));
    assert!(matches!(
        build_instrument(AssetType::Forex, None, None, "EURUSD"),
        Err(TapeHubError::MissingExchange)
    ));
}

#[test]
fn request_mapping_includes_full_end_date() {
    let request = build_bars_request(
        "TQSDK",
        AssetType::Commodity,
        Some(MarketSegment::CnMain),
        Some(Exchange::Shfe),
        "au",
        IntervalId::M5,
        (Some(date(2026, 11, 16)), Some(date(2026, 11, 23))),
    )
    .unwrap();
    assert_eq!(request.provider, "tqsdk");
    assert_eq!(request.asset_type, "continuous");
    assert_eq!(request.instrument, "CN-SHFE-au");
    assert_eq!(request.interval, "PT5M");
    assert_eq!(request.start, "2026-11-16T00:00:00+08:00");
    assert_eq!(request.end, "2026-11-23T23:59:59.999999999+08:00");
}

#[test]
fn response_conversion_preserves_missing_volume() {
    let bars = vec![TapeHubBar {
        timestamp: "2026-11-23T22:00:00+08:00".to_owned(),
        open: Some(785.82),
        high: Some(788.36),
        low: Some(783.98),
        close: Some(787.24),
        volume: None,
    }];
    let converted = convert_bars(bars, 0).unwrap();
    assert_eq!(converted[0].volume, None);
    assert_eq!(converted[0].time, 1_795_442_400);
}

#[test]
fn response_conversion_rejects_missing_price_and_bad_ohlc() {
    let missing = TapeHubBar {
        timestamp: "2026-11-23T22:00:00+08:00".to_owned(),
        open: None,
        high: Some(10.0),
        low: Some(9.0),
        close: Some(9.5),
        volume: Some(100.0),
    };
    assert!(convert_bars(vec![missing], 0).is_err());
    let bad = TapeHubBar {
        timestamp: "2026-11-23T22:00:00+08:00".to_owned(),
        open: Some(9.5),
        high: Some(9.0),
        low: Some(8.0),
        close: Some(9.5),
        volume: Some(100.0),
    };
    assert!(convert_bars(vec![bad], 0).is_err());
}

#[test]
fn interval_mapping_distinguishes_minutes_and_months() {
    assert_eq!(IntervalId::M60.tapehub_code(), Some("PT1H"));
    assert_eq!(IntervalId::M120.tapehub_code(), Some("PT2H"));
    assert_eq!(IntervalId::MO1.tapehub_code(), Some("P1M"));
    assert_eq!(IntervalId::Custom.tapehub_code(), None);
}
