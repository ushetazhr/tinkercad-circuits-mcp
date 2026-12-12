//! Minimal DevTools HTTP client over raw TCP.
//!
//! Chrome's DevTools endpoint is plain HTTP on localhost, so a full HTTP stack
//! (and its TLS + compression dependencies) would be dead weight in a
//! `opt-level="z"` binary. This module speaks just enough HTTP/1.1 to read
//! `/json/version` and `/json/list`.

use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::error::{TkError, TkResult};

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Deserialize, Clone)]
pub struct VersionInfo {
    #[serde(rename = "Browser")]
    pub browser: String,
    #[serde(rename = "webSocketDebuggerUrl", default)]
    pub web_socket_debugger_url: Option<String>,
    #[serde(rename = "User-Agent", default)]
    pub user_agent: Option<String>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct TargetInfo {
    #[serde(default)]
    pub id: String,
    #[serde(rename = "type", default)]
    pub target_type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(rename = "webSocketDebuggerUrl", default)]
    pub web_socket_debugger_url: Option<String>,
}

impl TargetInfo {
    pub fn is_page(&self) -> bool {
        self.target_type == "page"
    }
}

/// Locate the `\r\n\r\n` header terminator.
fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Parse `Content-Length` from an HTTP/1.1 head block.
fn parse_content_length(head: &str) -> Option<usize> {
    head.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("content-length") {
                value.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
}

/// GET `path` from the DevTools HTTP endpoint and return the body.
///
/// Chrome answers with `Content-Length` but keeps the socket open, so the body
/// length must be honoured — waiting for EOF would hang until the timeout.
pub async fn get_json(port: u16, path: &str, timeout: Duration) -> TkResult<String> {
    let addr = format!("127.0.0.1:{port}");
    let fut = async {
        let mut stream = TcpStream::connect(&addr).await.map_err(|e| {
            TkError::DevToolsUnreachable(format!("connect {addr}: {e}"))
        })?;
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|e| TkError::DevToolsUnreachable(format!("write {addr}: {e}")))?;

        let mut buf = Vec::with_capacity(8 * 1024);
        let mut chunk = [0u8; 8192];

        let header_end = loop {
            if let Some(pos) = find_header_end(&buf) {
                break pos;
            }
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| TkError::DevToolsUnreachable(format!("read {addr}: {e}")))?;
            if n == 0 {
                return Err(TkError::DevToolsUnreachable(format!(
                    "{path}: connection closed before HTTP headers"
                )));
            }
            buf.extend_from_slice(&chunk[..n]);
        };

        let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let status_line = head.lines().next().unwrap_or_default().to_string();
        if !status_line.contains(" 200") {
            return Err(TkError::DevToolsUnreachable(format!("{path}: {status_line}")));
        }

        let body_start = header_end + 4;
        match parse_content_length(&head) {
            Some(len) => {
                while buf.len() - body_start < len {
                    if buf.len() > MAX_BODY_BYTES {
                        break;
                    }
                    let n = stream
                        .read(&mut chunk)
                        .await
                        .map_err(|e| TkError::DevToolsUnreachable(format!("read {addr}: {e}")))?;
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
            }
            None => loop {
                if buf.len() > MAX_BODY_BYTES {
                    return Err(TkError::DevToolsUnreachable(format!(
                        "{path} exceeded {MAX_BODY_BYTES} bytes"
                    )));
                }
                let n = stream
                    .read(&mut chunk)
                    .await
                    .map_err(|e| TkError::DevToolsUnreachable(format!("read {addr}: {e}")))?;
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            },
        }

        let body = &buf[body_start..];
        if body.len() > MAX_BODY_BYTES {
            return Err(TkError::DevToolsUnreachable(format!(
                "{path} exceeded {MAX_BODY_BYTES} bytes"
            )));
        }
        Ok(String::from_utf8_lossy(body).to_string())
    };

    match tokio::time::timeout(timeout, fut).await {
        Ok(result) => result,
        Err(_) => Err(TkError::DevToolsUnreachable(format!(
            "127.0.0.1:{port}{path} timed out after {:?}",
            timeout
        ))),
    }
}

pub async fn version(port: u16, timeout: Duration) -> TkResult<VersionInfo> {
    let body = get_json(port, "/json/version", timeout).await?;
    serde_json::from_str(&body)
        .map_err(|e| TkError::CdpProtocol { method: "/json/version".into(), message: format!("{e}: {body}") })
}

pub async fn list_targets(port: u16, timeout: Duration) -> TkResult<Vec<TargetInfo>> {
    let body = get_json(port, "/json/list", timeout).await?;
    serde_json::from_str(&body)
        .map_err(|e| TkError::CdpProtocol { method: "/json/list".into(), message: format!("{e}: {body}") })
}

/// Wait until the DevTools endpoint answers, polling every 150 ms.
pub async fn wait_ready(port: u16, timeout: Duration) -> TkResult<VersionInfo> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        match version(port, Duration::from_millis(1500)).await {
            Ok(v) => return Ok(v),
            Err(err) => {
                if tokio::time::Instant::now() >= deadline {
                    return Err(err);
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// Parse the HTTP body out of a raw response (used by tests).
pub fn extract_body(raw: &[u8]) -> Option<&[u8]> {
    raw.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|idx| &raw[idx + 4..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_body_splits_headers() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(extract_body(raw), Some(&b"{}"[..]));
    }

    #[test]
    fn extract_body_none_without_terminator() {
        assert_eq!(extract_body(b"HTTP/1.1 200 OK"), None);
    }

    #[test]
    fn parses_content_length_case_insensitively() {
        let head = "HTTP/1.1 200 OK\r\nContent-Length: 457\r\ncontent-type: application/json";
        assert_eq!(parse_content_length(head), Some(457));
        assert_eq!(parse_content_length("HTTP/1.1 200 OK"), None);
        assert_eq!(parse_content_length("Content-Length: not-a-number"), None);
    }

    #[test]
    fn finds_header_terminator_position() {
        let raw = b"HTTP/1.1 200 OK\r\nA: b\r\n\r\n{}";
        assert_eq!(find_header_end(raw), Some(21));
        assert_eq!(find_header_end(b"HTTP/1.1 200 OK"), None);
    }

    #[test]
    fn parses_version_payload() {
        let json = r#"{
          "Browser": "Chrome/158.0.8127.108",
          "Protocol-Version": "1.3",
          "User-Agent": "Mozilla/5.0",
          "webSocketDebuggerUrl": "ws://127.0.0.1:9222/devtools/browser/abc"
        }"#;
        let v: VersionInfo = serde_json::from_str(json).unwrap();
        assert_eq!(v.browser, "Chrome/158.0.8127.108");
        assert!(v.web_socket_debugger_url.unwrap().ends_with("/abc"));
    }

    #[test]
    fn parses_target_list_and_filters_pages() {
        let json = r#"[
          {"id":"A","type":"page","title":"Tinkercad","url":"https://www.tinkercad.com/circuits/design","webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/page/A"},
          {"id":"B","type":"background_page","title":"ext","url":"chrome-extension://x"}
        ]"#;
        let targets: Vec<TargetInfo> = serde_json::from_str(json).unwrap();
        assert_eq!(targets.len(), 2);
        let pages: Vec<_> = targets.iter().filter(|t| t.is_page()).collect();
        assert_eq!(pages.len(), 1);
        assert!(pages[0].url.contains("/circuits/design"));
    }
}
