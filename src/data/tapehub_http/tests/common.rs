//! `tapehub_http` 测试共用的夹具：请求样例、响应页构造与本地 HTTP 服务。

use super::super::*;
use crate::model::timestamp::date_from_ymd;

pub(super) fn date(y: i32, m: u32, d: u32) -> Date {
    date_from_ymd(y, m, d).unwrap()
}

pub(super) fn candidate(
    instrument: &str,
    market: &str,
    exchange: &str,
    asset_type: Option<&str>,
) -> InstrumentCandidate {
    InstrumentCandidate {
        instrument: instrument.to_owned(),
        market: market.to_owned(),
        exchange: exchange.to_owned(),
        symbol: instrument.splitn(3, '-').nth(2).unwrap().to_owned(),
        asset_type: asset_type.map(str::to_owned),
    }
}

pub(super) fn test_request() -> BarsRequest {
    BarsRequest {
        provider: "tqsdk".to_owned(),
        asset_type: "continuous".to_owned(),
        instrument: "CN-SHFE-AU".to_owned(),
        interval: "PT5M".to_owned(),
        start: "2026-01-01T00:00:00+08:00".to_owned(),
        end: "2026-11-23T23:59:59+08:00".to_owned(),
    }
}

pub(super) fn api_key_header(request: &str) -> Option<&str> {
    request.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("x-api-key").then(|| value.trim())
    })
}

/// 响应页的完整性：上游是否对这一页做了截断。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PageCompleteness {
    Complete,
    Truncated,
}

/// 一页完整的 bars 响应：从 `offset` 起 `count` 根 K 线。
pub(super) fn page(offset: usize, count: usize) -> String {
    build_page(offset, count, PageCompleteness::Complete)
}

/// 一页被上游截断的 bars 响应：`meta.partial` 为真并带一条 warning。
pub(super) fn partial_page(offset: usize, count: usize) -> String {
    build_page(offset, count, PageCompleteness::Truncated)
}

pub(super) fn build_page(offset: usize, count: usize, completeness: PageCompleteness) -> String {
    let truncated = completeness == PageCompleteness::Truncated;
    let base = OffsetDateTime::parse("2026-01-01T00:00:00+08:00", &Rfc3339).unwrap();
    let bars: Vec<serde_json::Value> = (0..count)
        .map(|index| {
            let timestamp = base + time::SignedDuration::minutes((offset + index) as i64 * 5);
            serde_json::json!({
                "timestamp": timestamp.format(&Rfc3339).unwrap(),
                "open": 10.0,
                "high": 11.0,
                "low": 9.0,
                "close": 10.5,
                "volume": 100.0,
                "amount": null,
                "extensions": null
            })
        })
        .collect();
    serde_json::json!({
        "data": {
            "instrument": "CN-SHFE-AU",
            "asset_type": "continuous",
            "interval": "PT5M",
            "bars": bars
        },
        "meta": {
            "provider": "tqsdk",
            "variant": "tqsdk",
            "received_at": "2026-11-23T22:05:00+08:00",
            "count": count,
            "partial": truncated
        },
        "warnings": if truncated { vec!["truncated"] } else { Vec::<&str>::new() }
    })
    .to_string()
}

pub(super) fn serve(
    responses: Vec<(u16, String)>,
) -> (
    String,
    std::sync::mpsc::Receiver<String>,
    std::thread::JoinHandle<()>,
) {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        for (status, body) in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 8192];
            let size = stream.read(&mut buffer).unwrap();
            let request = String::from_utf8_lossy(&buffer[..size]).to_string();
            tx.send(request).unwrap();
            let reason = if status == 200 { "OK" } else { "Error" };
            let header = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(body.as_bytes()).unwrap();
        }
    });
    (address, rx, handle)
}

pub(super) fn serve_slow(delay: Duration, body: String) -> (String, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0u8; 8192];
        let _ = stream.read(&mut buffer).unwrap();
        std::thread::sleep(delay);
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(body.as_bytes());
    });
    (address, handle)
}

/// 响应头立即返回、响应体延迟发送：用于验证读取响应体阶段触发的总超时。
pub(super) fn serve_slow_body(
    delay: Duration,
    body: String,
) -> (String, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0u8; 8192];
        let _ = stream.read(&mut buffer).unwrap();
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.flush();
        std::thread::sleep(delay);
        let _ = stream.write_all(body.as_bytes());
    });
    (address, handle)
}

/// 收到请求后不作任何响应直接断开：属于连接失败，不是超时。
pub(super) fn serve_disconnect() -> (String, std::thread::JoinHandle<()>) {
    use std::io::Read;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0u8; 8192];
        let _ = stream.read(&mut buffer).unwrap();
        drop(stream);
    });
    (address, handle)
}
