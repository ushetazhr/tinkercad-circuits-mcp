//! Watermark kepemilikan: binary wajib mencetak baris kredit ke `stderr`
//! saat start (tanpa mengotori JSON-RPC di `stdout`).

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn release_exe() -> String {
    // Cargo provides the built binary path to integration tests at compile time.
    if let Ok(p) = std::env::var("CARGO_BIN_EXE_tk-mcp") {
        return p;
    }
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    format!("{manifest}/target/release/tk-mcp.exe")
}

fn spawn_reader<R: Read + Send + 'static>(mut reader: R) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(n) if n > 0 => {
                    let _ = tx.send(String::from_utf8_lossy(&buf[..n]).into_owned());
                }
                Ok(_) => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => break,
            }
        }
    });
    rx
}

fn collect_until(rx: &mpsc::Receiver<String>, needle: &str, timeout: Duration) -> String {
    let mut acc = String::new();
    let deadline = Instant::now() + timeout;
    while !acc.contains(needle) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(chunk) => acc.push_str(&chunk),
            Err(_) => break,
        }
    }
    acc
}

#[test]
fn startup_prints_ownership_credit_to_stderr() {
    let exe = release_exe();
    let mut child = KillOnDrop(
        Command::new(exe)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn tk-mcp.exe"),
    );
    let out_rx = spawn_reader(child.0.stdout.take().expect("child stdout"));
    let err_rx = spawn_reader(child.0.stderr.take().expect("child stderr"));

    // Handshake MCP minimal supaya server benar-benar boot.
    let stdin = child.0.stdin.as_mut().expect("child stdin");
    writeln!(
        stdin,
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{{}},\"clientInfo\":{{\"name\":\"watermark-test\",\"version\":\"0\"}}}}}}"
    )
    .unwrap();
    writeln!(stdin, "{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}}").unwrap();
    stdin.flush().unwrap();

    // stdout wajib JSON-RPC murni (tidak boleh ada baris kredit di sini).
    let stdout = collect_until(&out_rx, "\"id\":1", Duration::from_secs(10));
    assert!(
        stdout.contains("\"id\":1"),
        "handshake initialize harus terlayani; stdout={stdout:.200}"
    );
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        assert!(
            serde_json::from_str::<serde_json::Value>(line).is_ok(),
            "stdout harus murni JSON-RPC, baris non-JSON ditemukan: {line:.120}"
        );
    }

    // stderr wajib memuat baris kredit kepemilikan.
    let stderr = collect_until(&err_rx, "tk-mcp by ushetazhr", Duration::from_secs(5));
    assert!(
        stderr.contains("tk-mcp by ushetazhr - https://github.com/ushetazhr/tinkercad-circuits-mcp"),
        "stderr harus memuat baris kredit watermark; stderr={:.300}",
        stderr.replace('\n', " | ")
    );
}
