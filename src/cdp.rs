//! Lightweight Chrome DevTools Protocol client.
//!
//! A single background actor owns the WebSocket. Commands arrive over an mpsc
//! channel, responses are matched by `id` through oneshot senders, and events
//! are dropped (or kept in a small ring buffer for diagnostics). This keeps the
//! public API `&self`-friendly and avoids a per-call mutex around the socket.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use crate::error::{TkError, TkResult};

pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(30);
pub const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Clip {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

impl Clip {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
            scale: 1.0,
        }
    }
}

pub fn mouse_event_params(event_type: &str, x: f64, y: f64, buttons: u8) -> Value {
    json!({
        "type": event_type,
        "x": x,
        "y": y,
        "button": "left",
        "buttons": buttons,
        "clickCount": 1
    })
}

enum Command {
    Call {
        method: String,
        params: Value,
        resp: oneshot::Sender<TkResult<Value>>,
    },
    Close,
}

pub struct CdpClient {
    tx: mpsc::Sender<Command>,
    closed: Arc<AtomicBool>,
}

impl CdpClient {
    /// Open a WebSocket to a DevTools target or browser endpoint.
    pub async fn connect(ws_url: &str, timeout: Duration) -> TkResult<Self> {
        let connect_fut = tokio_tungstenite::connect_async(ws_url);
        let (stream, _response) = match tokio::time::timeout(timeout, connect_fut).await {
            Err(_) => {
                return Err(TkError::CdpConnect {
                    url: ws_url.to_string(),
                    source: "handshake timed out".into(),
                })
            }
            Ok(Err(err)) => {
                return Err(TkError::CdpConnect {
                    url: ws_url.to_string(),
                    source: Box::new(err),
                })
            }
            Ok(Ok(pair)) => pair,
        };

        let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(64);
        let closed = Arc::new(AtomicBool::new(false));
        let actor_closed = Arc::clone(&closed);
        tokio::spawn(async move {
            run_actor(stream, cmd_rx, actor_closed).await;
        });

        let client = CdpClient {
            tx: cmd_tx,
            closed,
        };
        // Best-effort domain enablement with a short deadline: a wedged tab must
        // not stall attach for the full 30s per call. Failures surface on the
        // first real call anyway.
        const ENABLE_TIMEOUT: Duration = Duration::from_secs(5);
        let _ = client
            .call_with_timeout("Runtime.enable", json!({}), ENABLE_TIMEOUT)
            .await;
        let _ = client
            .call_with_timeout("Page.enable", json!({}), ENABLE_TIMEOUT)
            .await;
        Ok(client)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    /// Send a CDP method call and wait for its result payload.
    pub async fn call(&self, method: &str, params: Value) -> TkResult<Value> {
        self.call_with_timeout(method, params, DEFAULT_CALL_TIMEOUT)
            .await
    }

    pub async fn call_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> TkResult<Value> {
        if self.is_closed() {
            return Err(TkError::CdpClosed(method.to_string()));
        }
        let (resp_tx, resp_rx) = oneshot::channel();
        self.tx
            .send(Command::Call {
                method: method.to_string(),
                params,
                resp: resp_tx,
            })
            .await
            .map_err(|_| TkError::CdpClosed(method.to_string()))?;

        match tokio::time::timeout(timeout, resp_rx).await {
            Err(_) => Err(TkError::CdpTimeout(timeout.as_millis() as u64)),
            Ok(Err(_)) => Err(TkError::CdpClosed(method.to_string())),
            Ok(Ok(result)) => result,
        }
    }

    /// Evaluate JS in the page and return the by-value result.
    ///
    /// `await_promise` must be true for bridge functions declared `async`.
    pub async fn evaluate(&self, expression: &str, await_promise: bool) -> TkResult<Value> {
        let params = json!({
            "expression": expression,
            "returnByValue": true,
            "awaitPromise": await_promise,
            "userGesture": true,
            "allowUnsafeEvalBlockedByCSP": false,
        });
        let result = self.call("Runtime.evaluate", params).await?;

        if let Some(exc) = result.get("exceptionDetails") {
            let text = exc
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(|d| d.as_str())
                .or_else(|| exc.get("text").and_then(|t| t.as_str()))
                .unwrap_or("unknown JS exception");
            return Err(TkError::Bridge(text.to_string()));
        }

        let remote = result.get("result").cloned().unwrap_or(Value::Null);
        if let Some(subtype) = remote.get("subtype").and_then(|s| s.as_str()) {
            if subtype == "error" {
                let desc = remote
                    .get("description")
                    .and_then(|d| d.as_str())
                    .unwrap_or("JS error object");
                return Err(TkError::Bridge(desc.to_string()));
            }
        }
        Ok(remote.get("value").cloned().unwrap_or(Value::Null))
    }

    /// Evaluate JS and parse the returned JSON string into a `Value`.
    ///
    /// Bridge snippets return `JSON.stringify(...)` so structured data survives
    /// the CDP boundary without deep-serialisation limits.
    pub async fn evaluate_json(&self, expression: &str, await_promise: bool) -> TkResult<Value> {
        let raw = self.evaluate(expression, await_promise).await?;
        match raw {
            Value::String(text) => serde_json::from_str(&text).map_err(TkError::Json),
            Value::Null => Ok(Value::Null),
            other => Ok(other),
        }
    }

    /// Capture a PNG screenshot, returning raw bytes.
    pub async fn screenshot_png(&self, clip: Option<Clip>) -> TkResult<Vec<u8>> {
        let mut params = json!({ "format": "png", "captureBeyondViewport": false });
        if let Some(clip) = clip {
            params["clip"] = serde_json::to_value(clip)?;
        }
        let result = self
            .call_with_timeout("Page.captureScreenshot", params, SCREENSHOT_TIMEOUT)
            .await?;
        let data = result
            .get("data")
            .and_then(|d| d.as_str())
            .ok_or_else(|| TkError::CdpProtocol {
                method: "Page.captureScreenshot".into(),
                message: "response has no data field".into(),
            })?;
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| TkError::CdpProtocol {
                method: "Page.captureScreenshot".into(),
                message: format!("invalid base64: {e}"),
            })
    }

    /// Base64 PNG as returned by CDP, ready for `ImageContent`.
    pub async fn screenshot_base64(&self, clip: Option<Clip>) -> TkResult<String> {
        let mut params = json!({ "format": "png", "captureBeyondViewport": false });
        if let Some(clip) = clip {
            params["clip"] = serde_json::to_value(clip)?;
        }
        let result = self
            .call_with_timeout("Page.captureScreenshot", params, SCREENSHOT_TIMEOUT)
            .await?;
        result
            .get("data")
            .and_then(|d| d.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| TkError::CdpProtocol {
                method: "Page.captureScreenshot".into(),
                message: "response has no data field".into(),
            })
    }

    pub async fn navigate(&self, url: &str) -> TkResult<Value> {
        self.call("Page.navigate", json!({ "url": url })).await
    }

    /// Poll `document.readyState` until complete or the timeout elapses.
    pub async fn wait_for_load(&self, timeout: Duration) -> TkResult<()> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Ok(state) = self.evaluate("document.readyState", false).await {
                if state.as_str() == Some("complete") {
                    return Ok(());
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(TkError::CdpTimeout(timeout.as_millis() as u64));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    pub async fn close(&self) {
        let _ = self.tx.send(Command::Close).await;
    }
}

async fn run_actor(
    mut ws: tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    mut rx: mpsc::Receiver<Command>,
    closed: Arc<AtomicBool>,
) {
    let mut pending: HashMap<u64, oneshot::Sender<TkResult<Value>>> = HashMap::new();
    let mut next_id: u64 = 1;
    // FIFO: CDP commands must leave in the order the callers issued them.
    let mut outbox: VecDeque<Message> = VecDeque::new();

    loop {
        tokio::select! {
            cmd = rx.recv() => {
                match cmd {
                    None | Some(Command::Close) => break,
                    Some(Command::Call { method, params, resp }) => {
                        let id = next_id;
                        next_id += 1;
                        let frame = json!({ "id": id, "method": method, "params": params });
                        match serde_json::to_string(&frame) {
                            Ok(text) => {
                                pending.insert(id, resp);
                                outbox.push_back(Message::Text(text.into()));
                            }
                            Err(err) => { let _ = resp.send(Err(TkError::Json(err))); }
                        }
                    }
                }
            }
            incoming = ws.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        handle_frame(text.as_str(), &mut pending);
                    }
                    Some(Ok(Message::Binary(bytes))) => {
                        if let Ok(text) = std::str::from_utf8(&bytes) {
                            handle_frame(text, &mut pending);
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(err)) => {
                        fail_all(&mut pending, TkError::CdpClosed(format!("socket error: {err}")));
                        break;
                    }
                    Some(Ok(_)) => {}
                }
            }
        }

        while let Some(msg) = outbox.pop_front() {
            if let Err(err) = ws.send(msg).await {
                fail_all(&mut pending, TkError::CdpClosed(format!("write failed: {err}")));
                outbox.clear();
                closed.store(true, Ordering::Relaxed);
                return;
            }
        }
    }

    fail_all(&mut pending, TkError::CdpClosed("connection closed".into()));
    let _ = ws.close(None).await;
    closed.store(true, Ordering::Relaxed);
}

fn handle_frame(text: &str, pending: &mut HashMap<u64, oneshot::Sender<TkResult<Value>>>) {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return;
    };
    // Events carry no id and are ignored for now.
    let Some(id) = value.get("id").and_then(|v| v.as_u64()) else {
        return;
    };
    let Some(sender) = pending.remove(&id) else {
        return;
    };

    if let Some(err) = value.get("error") {
        let message = err
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("unknown protocol error")
            .to_string();
        let _ = sender.send(Err(TkError::CdpProtocol {
            method: format!("id {id}"),
            message,
        }));
        return;
    }
    let _ = sender.send(Ok(value.get("result").cloned().unwrap_or(Value::Null)));
}

fn fail_all(pending: &mut HashMap<u64, oneshot::Sender<TkResult<Value>>>, err: TkError) {
    let kind = err.kind();
    let detail = err.to_string();
    for (_, sender) in pending.drain() {
        let err = match kind {
            "cdp_closed" => TkError::CdpClosed(detail.clone()),
            _ => TkError::CdpClosed(detail.clone()),
        };
        let _ = sender.send(Err(err));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Refreshing or closing the Tinkercad tab tears the WebSocket. Pending
    /// calls must come back as `CdpClosed` right away — never wait out the
    /// 30s default timeout, and never panic.
    #[tokio::test]
    async fn abrupt_socket_close_fails_inflight_calls_fast() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            // Answer the handshake-time domain calls, then hang up while the
            // measured call is still in flight.
            while let Some(Ok(msg)) = ws.next().await {
                let data = msg.into_data();
                let text = String::from_utf8_lossy(&data).to_string();
                if text.contains("Runtime.evaluate") {
                    break;
                }
                let id = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|value| value.get("id").and_then(Value::as_u64));
                if let Some(id) = id {
                    let reply = json!({ "id": id, "result": {} }).to_string();
                    let _ = ws.send(Message::Text(reply.into())).await;
                }
            }
            let _ = ws.close(None).await;
        });

        let client = CdpClient::connect(
            &format!("ws://{addr}/devtools/page/ABRUPT"),
            Duration::from_secs(5),
        )
        .await
        .unwrap();

        let start = std::time::Instant::now();
        let err = client
            .call_with_timeout("Runtime.evaluate", json!({}), Duration::from_secs(30))
            .await
            .unwrap_err();
        let elapsed = start.elapsed();

        assert!(
            matches!(err, TkError::CdpClosed(_)),
            "expected CdpClosed, got {err:?}"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "dead socket took {elapsed:?}; it must fail fast instead of hitting the 30s timeout"
        );
        assert!(client.is_closed(), "client must be marked closed");
        let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
    }

    fn channel() -> (oneshot::Receiver<TkResult<Value>>, oneshot::Sender<TkResult<Value>>) {
        let (tx, rx) = oneshot::channel();
        (rx, tx)
    }

    #[test]
    fn mouse_press_payload_uses_cdp_event_type_and_css_coordinates() {
        let params = mouse_event_params("mousePressed", 12.5, 30.25, 1);
        assert_eq!(params["type"], "mousePressed");
        assert_eq!(params["x"], 12.5);
        assert_eq!(params["y"], 30.25);
        assert_eq!(params["button"], "left");
        assert_eq!(params["buttons"], 1);
    }

    #[tokio::test]
    async fn handle_frame_resolves_matching_id() {
        let (rx, tx) = channel();
        let mut pending = HashMap::new();
        pending.insert(7u64, tx);
        handle_frame(r#"{"id":7,"result":{"value":42}}"#, &mut pending);
        assert!(pending.is_empty());
        let out = rx.await.unwrap().unwrap();
        assert_eq!(out["value"], 42);
    }

    #[tokio::test]
    async fn handle_frame_reports_protocol_error() {
        let (rx, tx) = channel();
        let mut pending = HashMap::new();
        pending.insert(3u64, tx);
        handle_frame(
            r#"{"id":3,"error":{"code":-32000,"message":"Target closed"}}"#,
            &mut pending,
        );
        let err = rx.await.unwrap().unwrap_err();
        assert_eq!(err.kind(), "cdp_protocol");
        assert!(err.to_string().contains("Target closed"));
    }

    #[tokio::test]
    async fn handle_frame_ignores_events_and_unknown_ids() {
        let (rx, tx) = channel();
        let mut pending = HashMap::new();
        pending.insert(1u64, tx);
        handle_frame(r#"{"method":"Page.loadEventFired","params":{}}"#, &mut pending);
        handle_frame(r#"{"id":99,"result":{}}"#, &mut pending);
        assert_eq!(pending.len(), 1, "entry must stay pending");
        drop(pending);
        assert!(rx.await.is_err(), "sender dropped without a response");
    }

    #[tokio::test]
    async fn fail_all_flushes_pending_as_closed() {
        let (rx, tx) = channel();
        let mut pending = HashMap::new();
        pending.insert(5u64, tx);
        fail_all(&mut pending, TkError::CdpClosed("gone".into()));
        assert!(pending.is_empty());
        let err = rx.await.unwrap().unwrap_err();
        assert_eq!(err.kind(), "cdp_closed");
    }
}
