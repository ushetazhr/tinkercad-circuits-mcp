//! End-to-end tests against a local mock.
//!
//! A real Chrome is not required: one mock speaks the DevTools HTTP endpoint and
//! another speaks the CDP WebSocket protocol, so the transport, the actor loop,
//! response correlation, and error mapping are all exercised for real.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

use tk_mcp::cdp::CdpClient;
use tk_mcp::devtools_http;

/// Serve one HTTP response on each accepted connection, then exit.
async fn mock_http(body: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buf = [0u8; 2048];
            let _ = socket.read(&mut buf).await;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    port
}

#[tokio::test]
async fn devtools_http_reads_version_payload() {
    const BODY: &str = r#"{"Browser":"Chrome/158.0.8127.108","webSocketDebuggerUrl":"ws://127.0.0.1:1/devtools/browser/x"}"#;
    let port = mock_http(BODY).await;
    let info = devtools_http::version(port, Duration::from_secs(3))
        .await
        .expect("version parsed");
    assert_eq!(info.browser, "Chrome/158.0.8127.108");
    assert_eq!(
        info.web_socket_debugger_url.as_deref(),
        Some("ws://127.0.0.1:1/devtools/browser/x")
    );
}

#[tokio::test]
async fn devtools_http_reports_unreachable_port() {
    // Port 1 is not listening; the error must be actionable, not a panic.
    let err = devtools_http::version(1, Duration::from_millis(500))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), "devtools_unreachable");
}

#[tokio::test]
async fn devtools_http_honours_content_length_on_keepalive() {
    // Chrome keeps the socket open; waiting for EOF would burn the timeout.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 2048];
        let _ = socket.read(&mut buf).await;
        let body = r#"{"Browser":"Chrome/158.0.8127.108"}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = socket.write_all(response.as_bytes()).await;
        // Deliberately never close: simulates Chrome's keep-alive behaviour.
        tokio::time::sleep(Duration::from_secs(30)).await;
    });

    let started = std::time::Instant::now();
    let info = devtools_http::version(port, Duration::from_secs(5))
        .await
        .expect("version parsed without waiting for EOF");
    assert_eq!(info.browser, "Chrome/158.0.8127.108");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "took {:?} — body length was not honoured",
        started.elapsed()
    );
}

/// CDP mock: answers each request according to its method.
async fn mock_cdp() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
            return;
        };
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Text(text) = msg else { continue };
            let Ok(request) = serde_json::from_str::<Value>(text.as_str()) else {
                continue;
            };
            let id = request.get("id").cloned().unwrap_or(Value::Null);
            let method = request
                .get("method")
                .and_then(|m| m.as_str())
                .unwrap_or_default()
                .to_string();
            let expression = request
                .get("params")
                .and_then(|p| p.get("expression"))
                .and_then(|e| e.as_str())
                .unwrap_or_default()
                .to_string();

            let reply = match method.as_str() {
                "Runtime.evaluate" => {
                    // An unsolicited event first: correlation must ignore it.
                    let _ = ws
                        .send(Message::Text(
                            json!({"method":"Runtime.executionContextCreated","params":{}})
                                .to_string()
                                .into(),
                        ))
                        .await;
                    if expression.contains("throw") {
                        json!({
                            "id": id,
                            "result": {
                                "result": {"type": "object", "subtype": "error", "description": "Error: kaboom"},
                                "exceptionDetails": {"text": "Uncaught", "exception": {"description": "Error: kaboom"}}
                            }
                        })
                    } else if expression.contains("JSON.stringify") {
                        json!({
                            "id": id,
                            "result": {"result": {"type": "string", "value": "{\"mode\":\"circuits\",\"n\":3}"}}
                        })
                    } else {
                        json!({
                            "id": id,
                            "result": {"result": {"type": "number", "value": 2}}
                        })
                    }
                }
                "Page.captureScreenshot" => json!({
                    "id": id,
                    "result": {"data": "UE5HREFUQQ=="} // base64("PNGDATA")
                }),
                "Boom" => json!({
                    "id": id,
                    "error": {"code": -32000, "message": "Target closed"}
                }),
                _ => json!({ "id": id, "result": {} }),
            };
            let _ = ws.send(Message::Text(reply.to_string().into())).await;
        }
    });
    port
}

#[tokio::test]
async fn cdp_call_round_trip_and_events_are_ignored() {
    let port = mock_cdp().await;
    let url = format!("ws://127.0.0.1:{port}/devtools/page/MOCK");
    let client = CdpClient::connect(&url, Duration::from_secs(5))
        .await
        .expect("connect");

    let value = client.evaluate("1+1", false).await.expect("evaluate");
    assert_eq!(value, json!(2));

    let parsed = client
        .evaluate_json("JSON.stringify(state)", false)
        .await
        .expect("evaluate_json");
    assert_eq!(parsed["mode"], "circuits");
    assert_eq!(parsed["n"], 3);
}

#[tokio::test]
async fn cdp_screenshot_decodes_base64() {
    let port = mock_cdp().await;
    let client = CdpClient::connect(
        &format!("ws://127.0.0.1:{port}/devtools/page/MOCK"),
        Duration::from_secs(5),
    )
    .await
    .expect("connect");

    let bytes = client.screenshot_png(None).await.expect("screenshot");
    assert_eq!(bytes, b"PNGDATA");
    let b64 = client.screenshot_base64(None).await.expect("base64");
    assert_eq!(b64, "UE5HREFUQQ==");
}

#[tokio::test]
async fn cdp_protocol_error_is_surfaced_with_message() {
    let port = mock_cdp().await;
    let client = CdpClient::connect(
        &format!("ws://127.0.0.1:{port}/devtools/page/MOCK"),
        Duration::from_secs(5),
    )
    .await
    .expect("connect");

    let err = client.call("Boom", json!({})).await.unwrap_err();
    assert_eq!(err.kind(), "cdp_protocol");
    assert!(err.to_string().contains("Target closed"));
}

#[tokio::test]
async fn cdp_js_exception_is_reported_as_bridge_error() {
    let port = mock_cdp().await;
    let client = CdpClient::connect(
        &format!("ws://127.0.0.1:{port}/devtools/page/MOCK"),
        Duration::from_secs(5),
    )
    .await
    .expect("connect");

    let err = client
        .evaluate("(() => { throw new Error('kaboom') })()", false)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), "bridge_failed");
    assert!(err.to_string().contains("kaboom"));
}

#[tokio::test]
async fn cdp_closed_socket_fails_pending_calls() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
            return;
        };
        // Close immediately after the handshake.
        let _ = ws.close(None).await;
    });

    let client = CdpClient::connect(
        &format!("ws://127.0.0.1:{port}/devtools/page/MOCK"),
        Duration::from_secs(5),
    )
    .await
    .expect("connect");

    // The actor marks itself closed; calls must fail fast rather than hang.
    let mut closed = false;
    for _ in 0..20 {
        if client.is_closed() {
            closed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(closed, "client should observe the closed socket");
    let err = client.call("Runtime.evaluate", json!({})).await.unwrap_err();
    assert_eq!(err.kind(), "cdp_closed");
}

// --- Phase 3A: tool wiring without a browser -------------------------------
//
// The electrical audit is offline by design, so it can be driven end to end
// through the same SessionManager the MCP tool uses. The auto-wire path needs a
// live editor, so only its guard is asserted here.

#[tokio::test]
async fn audit_tool_runs_offline_on_a_supplied_netlist() {
    let manager = tk_mcp::mcp::session::SessionManager::new();
    let args = tk_mcp::mcp::params::CircuitAuditArgs {
        netlist: Some(json!({
            "components": [
                {"id": "bat1", "type": "Battery", "pins": [{"name": "+"}, {"name": "-"}]},
                {"id": "led1", "type": "LED", "pins": [{"name": "a"}, {"name": "k"}]}
            ],
            "wires": [
                {"from": "bat1.+", "to": "led1.a"},
                {"from": "led1.k", "to": "bat1.-"}
            ]
        })),
        supply_voltage: None,
        max_current_ma: None,
        led_forward_voltage: None,
    };

    let value = manager
        .circuit_audit_electrical(&args)
        .await
        .expect("audit runs offline");

    assert_eq!(value["source"], "argument");
    assert_eq!(value["ok"], false, "a bare LED is an error: {value}");
    assert_eq!(value["summary"]["errors"], 1, "{value}");
    let rules: Vec<&str> = value["findings"]
        .as_array()
        .expect("findings array")
        .iter()
        .filter_map(|finding| finding["rule"].as_str())
        .collect();
    assert!(rules.contains(&"led_without_resistor"), "{value}");
}

#[tokio::test]
async fn auto_wire_refuses_to_run_without_a_session() {
    let manager = tk_mcp::mcp::session::SessionManager::new();
    let args = tk_mcp::mcp::params::CircuitAutoWireArgs {
        connections: Vec::new(),
        cell_px: None,
        clearance_px: None,
        color: None,
        dry_run: Some(true),
    };

    let error = manager
        .circuit_auto_wire(&args)
        .await
        .expect_err("auto_wire needs a live session");
    assert!(
        error.to_string().contains("tk_session_attach"),
        "guard message should point at the attach tool, got: {error}"
    );
}
