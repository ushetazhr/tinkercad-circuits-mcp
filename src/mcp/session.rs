//! Session lifecycle: own the browser, own the CDP socket.
//!
//! One session at a time is intentional — Tinkercad is a single-editor app and
//! serialising tool calls removes a whole class of race conditions.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::browser::{self, ChromeProcess, LaunchConfig};
use crate::cdp::{mouse_event_params, CdpClient, Clip};
use crate::devtools_http;
use crate::error::{TkError, TkResult};
use crate::mcp::params::{InspectCanvasArgs, SessionAttachArgs};

/// Installed into the page before every bridge call; idempotent by design.
pub const BRIDGE_JS: &str = include_str!("../../js/bridge.js");

const DEFAULT_START_URL: &str = "https://www.tinkercad.com/dashboard";

/// CLI-provided defaults, applied to any field the model leaves unset.
#[derive(Debug, Default, Clone)]
pub struct Defaults {
    pub port: Option<u16>,
    pub chrome_path: Option<PathBuf>,
    pub user_data_dir: Option<PathBuf>,
    pub start_url: Option<String>,
    pub headless: Option<bool>,
}

pub struct Session {
    pub client: CdpClient,
    pub port: u16,
    pub target_id: String,
    pub url: String,
    pub mode: String,
    /// Present only when this process launched Chrome; attaching leaves the
    /// browser's lifecycle with the user.
    pub chrome: Option<ChromeProcess>,
}

pub struct SessionManager {
    inner: Mutex<Option<Session>>,
    defaults: Defaults,
}

/// Build the JS expression that installs the bridge and calls one function.
pub fn bridge_call(function: &str) -> String {
    format!(
        "(() => {{ try {{ ({bridge}) }} catch (e) {{ return JSON.stringify({{error: String(e)}}); }} \
         if (!window.__tkBridge) return JSON.stringify({{error: 'bridge install failed'}}); \
         return window.__tkBridge.{function}(); }})()",
        bridge = BRIDGE_JS,
        function = function
    )
}

/// Evaluate one bridge function, optionally with a JSON argument object.
pub(crate) async fn eval_bridge(
    session: &Session,
    function: &str,
    args_json: Option<&str>,
) -> TkResult<Value> {
    let expression = bridge_call_with_args(function, args_json);
    session.client.evaluate_json(&expression, false).await
}

/// Build the CDP expression for a bridge call that takes one JSON argument.
pub fn bridge_call_with_args(function: &str, args_json: Option<&str>) -> String {
    match args_json {
        Some(args) => format!(
            "(() => {{ try {{ ({bridge}) }} catch (e) {{ return JSON.stringify({{error: String(e)}}); }} \
             if (!window.__tkBridge) return JSON.stringify({{error: 'bridge install failed'}}); \
             return window.__tkBridge.{function}({args}); }})()",
            bridge = BRIDGE_JS,
            function = function,
            args = args
        ),
        None => bridge_call(function),
    }
}

/// Turn a bridge-level `{"error": ...}` payload into a typed tool error.
pub(crate) fn bridge_guard(value: &Value) -> TkResult<()> {
    match value.get("error").and_then(Value::as_str) {
        Some(error) => Err(TkError::Bridge(error.to_string())),
        None => Ok(()),
    }
}

/// Classify the compile/run evidence without treating a missing error as success.
fn compile_status(simulator_started: bool, has_compile_error: bool) -> (&'static str, bool) {
    if has_compile_error {
        ("error", false)
    } else if simulator_started {
        ("success", true)
    } else {
        ("unknown", false)
    }
}

/// Inject Arduino source through the code editor bridge and report the steps.
///
/// Tinkercad's editor is ShareJS-backed: a CodeMirror `setValue()` carries
/// origin `setValue`, is not marked dirty, and Start Simulation then re-runs the
/// previously compiled binary without any compiler diagnostic. The bridge's
/// `circuitSetCode` therefore prefers the editor's own `cel.setCode()`, which
/// resets the ShareJS dirty flag and syncs model + ShareJS + CodeMirror so Start
/// treats the source as a real edit and recompiles. Typing through CDP
/// `Input.insertText` is a second real-input path; it is tried first because a
/// genuine compile then stands on editor evidence alone. Only when typing
/// cannot be delivered does this fall back to the bridge path, and that fallback
/// is reported as such because its compile evidence is weaker.
async fn inject_code(session: &Session, code: &str) -> TkResult<Value> {
    let typed = type_code(session, code).await?;
    if typed.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(json!({
            "ok": true,
            "injected": true,
            "mode": "typing",
            "via": "Input.insertText",
            "stored_length": code.chars().count(),
            "steps": ["editor:focus+selectAll", "cdp:insertText", "editor:verified"],
        }));
    }
    let payload = json!({ "code": code }).to_string();
    let mut fallback = eval_bridge(session, "circuitSetCode", Some(&payload)).await?;
    if let Some(map) = fallback.as_object_mut() {
        // The bridge now reports `mode:cel.setCode` in its steps when the
        // editor's own setter wrote the source; only the weaker plain
        // setValue path still needs the explicit marker.
        let via_set_code = map
            .get("steps")
            .and_then(Value::as_array)
            .is_some_and(|steps| steps.iter().any(|s| s.as_str() == Some("mode:cel.setCode")));
        map.insert("mode".into(), json!(if via_set_code { "cel.setCode" } else { "setValue" }));
        map.insert("typing_attempt".into(), typed);
    }
    Ok(fallback)
}

/// Focus the code editor, select everything and type the source as real input.
async fn type_code(session: &Session, code: &str) -> TkResult<Value> {
    let prep = eval_bridge(session, "codeEditorFocusSelect", None).await?;
    if prep.get("ok").and_then(Value::as_bool) != Some(true) {
        return Ok(json!({"ok": false, "error": "editor focus failed", "prep": prep}));
    }
    // A real click inside the editor gives the page a genuine focus target
    // before text input; synthetic focus alone is not always honoured.
    if let Some(rect) = prep.get("rect") {
        let left = rect.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let top = rect.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        let width = rect.get("width").and_then(Value::as_f64).unwrap_or(0.0);
        let height = rect.get("height").and_then(Value::as_f64).unwrap_or(0.0);
        if width > 8.0 && height > 8.0 {
            let x = left + (width / 2.0).min(120.0);
            let y = top + 12.0;
            for (event, buttons) in [("mouseMoved", 0u8), ("mousePressed", 1u8), ("mouseReleased", 0u8)] {
                let _ = session
                    .client
                    .call("Input.dispatchMouseEvent", mouse_event_params(event, x, y, buttons))
                    .await;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
            let _ = eval_bridge(session, "codeEditorFocusSelect", None).await?;
        }
    }
    session
        .client
        .call("Input.insertText", json!({ "text": code }))
        .await?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let value = eval_bridge(session, "codeEditorValue", None).await?;
    let got = value.get("value").and_then(Value::as_str).unwrap_or_default();
    Ok(json!({
        "ok": got == code,
        "expected_length": code.chars().count(),
        "actual_length": got.chars().count(),
        "head": got.chars().take(120).collect::<String>(),
    }))
}

/// Fresh screen coordinates for one endpoint, re-read from the live netlist.
async fn endpoint_point(session: &Session, endpoint: &str) -> TkResult<Value> {
    let args = json!({ "endpoint": endpoint }).to_string();
    eval_bridge(session, "endpointPoint", Some(&args)).await
}

/// Best-effort Escape key press to exit half-started wire placement mode.
async fn cancel_wire_mode(session: &Session) {
    for event_type in ["keyDown", "keyUp"] {
        let _ = session
            .client
            .call(
                "Input.dispatchKeyEvent",
                json!({
                    "type": event_type,
                    "key": "Escape",
                    "code": "Escape",
                    "windowsVirtualKeyCode": 27,
                    "nativeVirtualKeyCode": 27
                }),
            )
            .await;
    }
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionManager {
    pub fn new() -> Self {
        Self::with_defaults(Defaults::default())
    }

    pub fn with_defaults(defaults: Defaults) -> Self {
        Self {
            inner: Mutex::new(None),
            defaults,
        }
    }

    /// Fill unset fields from CLI defaults.
    fn merged(&self, args: &SessionAttachArgs) -> SessionAttachArgs {
        let mut out = args.clone();
        out.port = out.port.or(self.defaults.port);
        out.chrome_path = out
            .chrome_path
            .clone()
            .or_else(|| self.defaults.chrome_path.as_ref().map(|p| p.display().to_string()));
        out.user_data_dir = out
            .user_data_dir
            .clone()
            .or_else(|| self.defaults.user_data_dir.as_ref().map(|p| p.display().to_string()));
        out.start_url = out.start_url.clone().or_else(|| self.defaults.start_url.clone());
        out.headless = out.headless.or(self.defaults.headless);
        out
    }

    /// Attach to (or launch) Chrome and confirm the editor mode.
    pub async fn attach(&self, input: &SessionAttachArgs) -> TkResult<Value> {
        let args = self.merged(input);
        let mut guard = self.inner.lock().await;

        let reuse = args.reuse.unwrap_or(true);
        if reuse {
            if let Some(session) = guard.as_ref() {
                if !session.client.is_closed() {
                    let snapshot = self.snapshot(session, "reused").await?;
                    return Ok(snapshot);
                }
            }
        }
        // A dead session must not hold a stale job handle.
        *guard = None;

        let explicit_port = args
            .port
            .or_else(|| std::env::var("TK_CDP_PORT").ok().and_then(|v| v.parse().ok()));

        let (port, chrome, target) = match explicit_port {
            Some(port) => {
                devtools_http::wait_ready(port, Duration::from_secs(5)).await?;
                let target = pick_target(port).await?;
                (port, None, target)
            }
            None => {
                let cfg = LaunchConfig {
                    chrome_path: args.chrome_path.as_ref().map(PathBuf::from),
                    user_data_dir: args
                        .user_data_dir
                        .as_ref()
                        .map(PathBuf::from)
                        .unwrap_or_else(|| LaunchConfig::default().user_data_dir),
                    port: 0,
                    headless: args.headless.unwrap_or(false),
                    start_url: args
                        .start_url
                        .clone()
                        .unwrap_or_else(|| DEFAULT_START_URL.to_string()),
                    window_size: LaunchConfig::default().window_size,
                };
                let chrome = browser::launch(&cfg)?;
                let port = chrome.port;
                devtools_http::wait_ready(port, Duration::from_secs(30)).await?;
                let target = pick_target(port).await?;
                (port, Some(chrome), target)
            }
        };

        let ws_url = target.web_socket_debugger_url.clone().ok_or_else(|| {
            TkError::CdpProtocol {
                method: "/json/list".into(),
                message: format!("target {} has no webSocketDebuggerUrl", target.id),
            }
        })?;

        let client = CdpClient::connect(&ws_url, Duration::from_secs(15)).await?;

        // Land on Tinkercad if the attached tab is elsewhere.
        if !target.url.contains("tinkercad.com") {
            let url = args
                .start_url
                .clone()
                .unwrap_or_else(|| DEFAULT_START_URL.to_string());
            client.navigate(&url).await?;
            client.wait_for_load(Duration::from_secs(30)).await?;
        }

        let probe = client.evaluate_json(&bridge_call("probe"), false).await?;
        let mode = probe
            .get("mode")
            .and_then(|m| m.as_str())
            .unwrap_or("unknown")
            .to_string();
        let url = probe
            .get("url")
            .and_then(|u| u.as_str())
            .unwrap_or_default()
            .to_string();

        let session = Session {
            client,
            port,
            target_id: target.id.clone(),
            url: url.clone(),
            mode: mode.clone(),
            chrome,
        };
        let snapshot = self.snapshot(&session, "attached").await?;
        *guard = Some(session);
        Ok(snapshot)
    }

    /// Screenshot + state summary for the current session.
    pub async fn inspect(&self, args: &InspectCanvasArgs) -> TkResult<(String, Value)> {
        let guard = self.inner.lock().await;
        let session = guard.as_ref().ok_or_else(|| {
            TkError::InvalidArg("no active session — call tk_session_attach first".into())
        })?;

        let probe = session
            .client
            .evaluate_json(&bridge_call("probe"), false)
            .await?;
        let include_state = args.include_state.unwrap_or(true);

        let clip = if args.canvas_only.unwrap_or(false) {
            let max_px = args.max_px.unwrap_or(1600).max(200) as f64;
            let surface = probe.get("surface").cloned().unwrap_or(Value::Null);
            let rect = surface.get("rect").cloned().unwrap_or(Value::Null);
            let (x, y, w, h) = (
                rect.get("x").and_then(|v| v.as_f64()),
                rect.get("y").and_then(|v| v.as_f64()),
                rect.get("width").and_then(|v| v.as_f64()),
                rect.get("height").and_then(|v| v.as_f64()),
            );
            match (x, y, w, h) {
                (Some(x), Some(y), Some(w), Some(h)) if w > 4.0 && h > 4.0 => {
                    let longest = w.max(h);
                    let scale = if longest > max_px { max_px / longest } else { 1.0 };
                    let mut clip = Clip::new(x, y, w, h);
                    clip.scale = (scale * 1000.0).round() / 1000.0;
                    Some(clip)
                }
                _ => None,
            }
        } else {
            None
        };

        let png_b64 = session.client.screenshot_base64(clip).await?;

        let mut summary = json!({
            "mode": probe.get("mode").cloned().unwrap_or(Value::Null),
            "url": probe.get("url").cloned().unwrap_or(Value::Null),
            "title": probe.get("title").cloned().unwrap_or(Value::Null),
            "circuits_ready": probe.get("mode").and_then(|m| m.as_str()) == Some("circuits"),
            "clip": clip.map(|c| json!({"x": c.x, "y": c.y, "width": c.width, "height": c.height, "scale": c.scale})),
            "captured_bytes": base64::Engine::decode(
                &base64::engine::general_purpose::STANDARD,
                &png_b64,
            ).map(|v| v.len()).unwrap_or(0),
        });
        if include_state {
            summary["state"] = probe.clone();
            let geometry = session
                .client
                .evaluate_json(&bridge_call("geometryBaseline"), false)
                .await
                .unwrap_or(Value::Null);
            summary["geometry"] = geometry;
        }
        Ok((png_b64, summary))
    }

    /// Read structured circuit model and screen-space pin coordinates.
    pub async fn circuit_read_netlist(&self) -> TkResult<Value> {
        let guard = self.inner.lock().await;
        let session = guard.as_ref().ok_or_else(|| {
            TkError::InvalidArg("no active session — call tk_session_attach first".into())
        })?;
        let probe = session.client.evaluate_json(&bridge_call("probe"), false).await?;
        if probe.get("mode").and_then(Value::as_str) != Some("circuits") {
            return Err(TkError::NotCircuitsEditor("open a Circuits editor and attach again".into()));
        }
        let raw = session.client.evaluate_json(&bridge_call("circuitReadNetlist"), false).await?;
        if let Some(error) = raw.get("error").and_then(Value::as_str) {
            return Err(TkError::Bridge(error.to_string()));
        }
        let text = serde_json::to_string(&raw).map_err(TkError::Json)?;
        let parsed = crate::domain::circuit::parse_netlist(&text).map_err(TkError::Json)?;
        serde_json::to_value(parsed).map_err(TkError::Json)
    }

    /// Audit a netlist offline: either the supplied JSON or the live session.
    pub async fn circuit_audit_electrical(
        &self,
        args: &crate::mcp::params::CircuitAuditArgs,
    ) -> TkResult<Value> {
        let netlist = match &args.netlist {
            Some(value) => {
                let text = serde_json::to_string(value).map_err(TkError::Json)?;
                crate::domain::circuit::parse_netlist(&text).map_err(TkError::Json)?
            }
            None => {
                let guard = self.inner.lock().await;
                let session = guard.as_ref().ok_or_else(|| {
                    TkError::InvalidArg(
                        "no active session — pass netlist JSON or call tk_session_attach first"
                            .into(),
                    )
                })?;
                let probe = session.client.evaluate_json(&bridge_call("probe"), false).await?;
                if probe.get("mode").and_then(Value::as_str) != Some("circuits") {
                    return Err(TkError::NotCircuitsEditor(
                        "open a Circuits editor and attach again".into(),
                    ));
                }
                let raw = session
                    .client
                    .evaluate_json(&bridge_call("circuitReadNetlist"), false)
                    .await?;
                if let Some(error) = raw.get("error").and_then(Value::as_str) {
                    return Err(TkError::Bridge(error.to_string()));
                }
                let text = serde_json::to_string(&raw).map_err(TkError::Json)?;
                crate::domain::circuit::parse_netlist(&text).map_err(TkError::Json)?
            }
        };

        let options = crate::domain::audit::AuditOptions {
            supply_voltage: args.supply_voltage.unwrap_or(5.0),
            max_current_ma: args.max_current_ma.unwrap_or(25.0),
            led_forward_voltage: args.led_forward_voltage.unwrap_or(2.0),
        };
        let findings = crate::domain::audit::audit(&netlist, &options);
        let count = |severity: crate::domain::audit::Severity| {
            findings.iter().filter(|finding| finding.severity == severity).count()
        };
        let errors = count(crate::domain::audit::Severity::Error);
        let warnings = count(crate::domain::audit::Severity::Warning);
        let info = count(crate::domain::audit::Severity::Info);
        Ok(json!({
            "ok": errors == 0,
            "source": if args.netlist.is_some() { "argument" } else { "live-session" },
            "summary": {
                "components": netlist.components.len(),
                "wires": netlist.wires.len(),
                "errors": errors,
                "warnings": warnings,
                "info": info,
            },
            "options": {
                "supply_voltage": options.supply_voltage,
                "max_current_ma": options.max_current_ma,
                "led_forward_voltage": options.led_forward_voltage,
            },
            "findings": findings,
        }))
    }

    /// Compute orthogonal wire routes, execute CDP drags, and verify each net.
    pub async fn circuit_auto_wire(
        &self,
        args: &crate::mcp::params::CircuitAutoWireArgs,
    ) -> TkResult<Value> {
        let guard = self.inner.lock().await;
        let session = guard.as_ref().ok_or_else(|| {
            TkError::InvalidArg("no active session — call tk_session_attach first".into())
        })?;
        let probe = session.client.evaluate_json(&bridge_call("probe"), false).await?;
        if probe.get("mode").and_then(Value::as_str) != Some("circuits") {
            return Err(TkError::NotCircuitsEditor("open a Circuits editor and attach again".into()));
        }
        let baseline = session.client.evaluate_json(&bridge_call("geometryBaseline"), false).await?;
        if baseline.get("stable").and_then(Value::as_bool) != Some(true) {
            return Err(TkError::InvalidArg("canvas geometry is not stable; re-attach before writing".into()));
        }
        let raw = session.client.evaluate_json(&bridge_call("circuitReadNetlist"), false).await?;
        if let Some(error) = raw.get("error").and_then(Value::as_str) {
            return Err(TkError::Bridge(error.to_string()));
        }
        let netlist_text = serde_json::to_string(&raw).map_err(TkError::Json)?;
        let netlist = crate::domain::circuit::parse_netlist(&netlist_text).map_err(TkError::Json)?;
        let mut requests = args.connections.clone();
        if let Some(global_color) = args.color.as_deref() {
            for request in &mut requests {
                if request.color.as_deref().is_none_or(|color| color.trim().is_empty() || color.eq_ignore_ascii_case("auto")) {
                    request.color = Some(global_color.to_string());
                }
            }
        }
        let planned = crate::domain::wireplan::plan(
            &netlist,
            &requests,
            args.cell_px.unwrap_or(crate::domain::router::DEFAULT_CELL_PX),
            args.clearance_px.unwrap_or(crate::domain::router::DEFAULT_CLEARANCE_PX),
        );
        let dry_run = args.dry_run.unwrap_or(false);
        if dry_run || planned.wires.is_empty() {
            return Ok(serde_json::json!({
                "ok": dry_run || planned.problems.is_empty(),
                "dry_run": dry_run,
                "planned": planned.wires,
                "skipped": planned.skipped,
                "problems": planned.problems,
                "cell_px": planned.cell_px,
                "clearance_px": planned.clearance_px,
                "note": "wire colors are selected in the plan; Tinkercad's visible color selection is not yet driven by this tool",
            }));
        }

        let mut completed = Vec::new();
        let mut failures = Vec::new();
        for wire in &planned.wires {
            // Tinkercad auto-fits/pans its own viewport (spawn, zoom-to-fit,
            // layout recompute), which silently invalidates every coordinate
            // captured during planning. Re-resolve both terminals right before
            // dispatch and validate the preflight against the fresh positions.
            let from_point = endpoint_point(session, &wire.from).await.unwrap_or_else(|error| {
                serde_json::json!({"error": error.to_string()})
            });
            if let Some(error) = from_point.get("error").and_then(Value::as_str) {
                failures.push(serde_json::json!({"from":wire.from,"to":wire.to,"error":error}));
                break;
            }
            let to_point = endpoint_point(session, &wire.to).await.unwrap_or_else(|error| {
                serde_json::json!({"error": error.to_string()})
            });
            if let Some(error) = to_point.get("error").and_then(Value::as_str) {
                failures.push(serde_json::json!({"from":wire.from,"to":wire.to,"error":error}));
                break;
            }
            let fresh_start = (
                from_point.get("x").and_then(Value::as_f64).unwrap_or(0.0),
                from_point.get("y").and_then(Value::as_f64).unwrap_or(0.0),
            );
            let fresh_end = (
                to_point.get("x").and_then(Value::as_f64).unwrap_or(0.0),
                to_point.get("y").and_then(Value::as_f64).unwrap_or(0.0),
            );
            let prep = serde_json::json!({
                "from": wire.from,
                "to": wire.to,
                "color": wire.color,
                "points": [
                    {"x": fresh_start.0, "y": fresh_start.1},
                    {"x": fresh_end.0, "y": fresh_end.1},
                ],
            });
            let prep_json = serde_json::to_string(&prep).map_err(TkError::Json)?;
            let prep_expression = format!(
                "(() => {{ try {{ ({bridge}) }} catch (e) {{ return JSON.stringify({{error:String(e)}}); }} \
                 if (!window.__tkBridge) return JSON.stringify({{error:'bridge install failed'}}); \
                 return window.__tkBridge.circuitDragWire({args}); }})()",
                bridge = BRIDGE_JS,
                args = prep_json,
            );
            let preflight = session.client.evaluate_json(&prep_expression, false).await?;
            if let Some(error) = preflight.get("error").and_then(Value::as_str) {
                failures.push(serde_json::json!({"from":wire.from,"to":wire.to,"error":error}));
                break;
            }
            let wire_count_before = preflight.get("wireCountBefore").and_then(Value::as_u64).unwrap_or(0);
            let mut click_result = Ok(());
            // Tinkercad's live breadboard editor creates a Wire by clicking
            // the first terminal and then clicking the destination terminal.
            // A continuous mouse-drag is accepted as pointer input but does
            // not create a netlist Wire in the current editor build.
            //
            // Live E2E (2026-12-10) showed the click sequence alone is not
            // reliable:
            //  * the first click only ARMS wire placement after a hover
            //    settle (~300 ms); with 140 ms the press lands before the
            //    terminal hit-test is active and the wire never starts;
            //  * once an earlier wire covers a later pin's hole (e.g. the
            //    LED Cathode under the Resistor->Anode wire), the editor
            //    hit-tests the wire ABOVE the hole; clicking the pin centre
            //    then selects that wire instead of arming placement. The
            //    effective landing point is a few CSS px above the centre
            //    (Cathode centre y=317.16 vs effective y=313), where the
            //    leg's hit line is topmost.
            // probePinClickPoints() searches a small grid around the pin
            // for the topmost element at each candidate and picks the one
            // whose stack has no wire-segment above the pin element, then
            // the click uses a 300 ms hover dwell before press. If no
            // candidate qualifies, fall back to the pin centre.
            let mut wire_points: Vec<(f64, f64)> = Vec::new();
            for endpoint in [&wire.from, &wire.to] {
                let args = json!({ "endpoint": endpoint }).to_string();
                match eval_bridge(session, "probePinClickPoints", Some(&args)).await {
                    Ok(probe) if probe.get("points").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) => {
                        let mut best: Option<(f64, f64)> = None;
                        if let Some(arr) = probe.get("points").and_then(Value::as_array) {
                            for p in arr {
                                if let (Some(x), Some(y)) = (
                                    p.get("x").and_then(Value::as_f64),
                                    p.get("y").and_then(Value::as_f64),
                                ) {
                                    best = Some((x, y));
                                    break;
                                }
                            }
                        }
                        if let Some(pt) = best {
                            wire_points.push(pt);
                        } else {
                            let fb = endpoint_point(session, endpoint).await.unwrap_or(serde_json::json!({}));
                            wire_points.push((
                                fb.get("x").and_then(Value::as_f64).unwrap_or(0.0),
                                fb.get("y").and_then(Value::as_f64).unwrap_or(0.0),
                            ));
                        }
                    }
                    _ => {
                        let fb = endpoint_point(session, endpoint).await.unwrap_or(serde_json::json!({}));
                        wire_points.push((
                            fb.get("x").and_then(Value::as_f64).unwrap_or(0.0),
                            fb.get("y").and_then(Value::as_f64).unwrap_or(0.0),
                        ));
                    }
                }
            }
            // Deterministic fallback order: fresh_start, fresh_end (already
            // refreshed above); probed points override them when available.
            let click_points: Vec<(f64, f64)> = if wire_points.len() == 2 {
                wire_points
            } else {
                vec![fresh_start, fresh_end]
            };
            for (x, y) in click_points {
                if let Err(error) = session.client.call(
                    "Input.dispatchMouseEvent",
                    mouse_event_params("mouseMoved", x, y, 0),
                ).await {
                    click_result = Err(error);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
                if let Err(error) = session.client.call(
                    "Input.dispatchMouseEvent",
                    mouse_event_params("mousePressed", x, y, 1),
                ).await {
                    click_result = Err(error);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
                if let Err(error) = session.client.call(
                    "Input.dispatchMouseEvent",
                    mouse_event_params("mouseReleased", x, y, 0),
                ).await {
                    click_result = Err(error);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(350)).await;
            }
            if let Err(error) = click_result {
                // Best effort mouse-up and Escape prevents a stuck button or half-started wire.
                let _ = session.client.call(
                    "Input.dispatchMouseEvent",
                    mouse_event_params("mouseReleased", fresh_end.0, fresh_end.1, 0),
                ).await;
                cancel_wire_mode(session).await;
                failures.push(serde_json::json!({"from":wire.from,"to":wire.to,"error":error.to_string()}));
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            let verify_args = serde_json::json!({"from":wire.from,"to":wire.to,"wireCountBefore":wire_count_before});
            let verify_json = serde_json::to_string(&verify_args).map_err(TkError::Json)?;
            let verify_expression = format!(
                "(() => {{ try {{ ({bridge}) }} catch (e) {{ return JSON.stringify({{error:String(e)}}); }} \
                 if (!window.__tkBridge) return JSON.stringify({{error:'bridge install failed'}}); \
                 return window.__tkBridge.circuitVerifyWire({args}); }})()",
                bridge = BRIDGE_JS,
                args = verify_json,
            );
            let verified = session.client.evaluate_json(&verify_expression, false).await?;
            if let Some(error) = verified.get("error").and_then(Value::as_str) {
                cancel_wire_mode(session).await;
                failures.push(serde_json::json!({"from":wire.from,"to":wire.to,"error":error}));
                break;
            }
            // Confirm graph connectivity from a fresh read, not merely that a
            // wire count changed (an unrelated wire is not success).
            let after_raw = session.client.evaluate_json(&bridge_call("circuitReadNetlist"), false).await?;
            let after_text = serde_json::to_string(&after_raw).map_err(TkError::Json)?;
            let after = crate::domain::circuit::parse_netlist(&after_text).map_err(TkError::Json)?;
            let graph = crate::domain::netgraph::NetGraph::build(&after);
            let from = crate::domain::netgraph::resolve_endpoint(&after, &wire.from);
            let to = crate::domain::netgraph::resolve_endpoint(&after, &wire.to);
            let connected = match (from, to) {
                (Ok(from), Ok(to)) => match (
                    graph.find_key(&from.component, &from.pin),
                    graph.find_key(&to.component, &to.pin),
                ) {
                    (Some(a), Some(b)) => graph.same(a, b),
                    _ => false,
                },
                _ => false,
            };
            if !connected {
                cancel_wire_mode(session).await;
                failures.push(serde_json::json!({"from":wire.from,"to":wire.to,"error":"netlist did not confirm the endpoints share a node"}));
                break;
            }
            completed.push(serde_json::json!({
                "from":wire.from,
                "to":wire.to,
                "color":wire.color,
                "length_px":wire.length_px,
                "bends":wire.bends,
                "verified":true,
                "wire":verified.get("wire").cloned().unwrap_or(Value::Null),
            }));
        }
        Ok(serde_json::json!({
            "ok": failures.is_empty(),
            "dry_run": false,
            "completed": completed,
            "planned_count": planned.wires.len(),
            "skipped": planned.skipped,
            "problems": planned.problems,
            "failures": failures,
            "cell_px": planned.cell_px,
            "clearance_px": planned.clearance_px,
            "note": "wire colors are selected in the plan; Tinkercad's visible color selection is not yet driven by this tool",
        }))
    }

    /// Spawn a catalog item, then verify the resulting mode,
    pub async fn circuit_spawn_and_set(&self, args: &crate::mcp::params::CircuitSpawnAndSetArgs) -> TkResult<Value> {
        let guard = self.inner.lock().await;
        let session = guard.as_ref().ok_or_else(|| {
            TkError::InvalidArg("no active session — call tk_session_attach first".into())
        })?;
        let probe = session.client.evaluate_json(&bridge_call("probe"), false).await?;
        if probe.get("mode").and_then(Value::as_str) != Some("circuits") {
            return Err(TkError::NotCircuitsEditor("open a Circuits editor and attach again".into()));
        }
        let baseline = session.client.evaluate_json(&bridge_call("geometryBaseline"), false).await?;
        if baseline.get("stable").and_then(Value::as_bool) != Some(true) {
            return Err(TkError::InvalidArg("canvas geometry is not stable; re-attach before writing".into()));
        }
        let params = serde_json::to_string(args).map_err(TkError::Json)?;
        let expression = format!(
            "(() => {{ try {{ ({bridge}) }} catch (e) {{ return JSON.stringify({{error: String(e)}}); }} \
             if (!window.__tkBridge) return JSON.stringify({{error:'bridge install failed'}}); \
             return window.__tkBridge.circuitSpawnAndSet({params}); }})()",
            bridge = BRIDGE_JS,
            params = params
        );
        let before = session.client.evaluate_json(&bridge_call("circuitReadNetlist"), false).await?;
        let result = session.client.evaluate_json(&expression, true).await?;
        if let Some(error) = result.get("error").and_then(Value::as_str) {
            return Err(TkError::Bridge(error.to_string()));
        }
        let after = session.client.evaluate_json(&bridge_call("circuitReadNetlist"), false).await?;
        Ok(json!({"action": result, "before": before, "after": after}))
    }

    /// Code panel + simulation control: inject Arduino source, run/stop the
    /// simulator, exchange Serial Monitor text, and surface AVR-GCC errors.
    ///
    /// Injection writes the CodeMirror instance first and then verifies the
    /// device model's `Code` property, which is what actually gets compiled.
    pub async fn circuit_code_and_sim(
        &self,
        args: &crate::mcp::params::CircuitCodeAndSimArgs,
    ) -> TkResult<Value> {
        use crate::mcp::params::CodeSimAction;

        let guard = self.inner.lock().await;
        let session = guard.as_ref().ok_or_else(|| {
            TkError::InvalidArg("no active session — call tk_session_attach first".into())
        })?;
        let probe = session.client.evaluate_json(&bridge_call("probe"), false).await?;
        if probe.get("mode").and_then(Value::as_str) != Some("circuits") {
            return Err(TkError::NotCircuitsEditor(
                "open a Circuits editor with a programmable component and attach again".into(),
            ));
        }

        let needs_code = matches!(args.action, CodeSimAction::SetCode);
        if needs_code && args.code.as_deref().is_none_or(|code| code.trim().is_empty()) {
            return Err(TkError::InvalidArg(
                "action=set_code requires the code field (Arduino C++ source)".into(),
            ));
        }
        if matches!(args.action, CodeSimAction::SerialWrite)
            && args.input.as_deref().is_none_or(|text| text.is_empty())
        {
            return Err(TkError::InvalidArg(
                "action=serial_write requires the input field".into(),
            ));
        }

        match args.action {
            CodeSimAction::Status => {
                let status = eval_bridge(session, "codeSimStatus", None).await?;
                bridge_guard(&status)?;
                Ok(json!({"ok": true, "action": "status", "status": status}))
            }
            CodeSimAction::SetCode => {
                let injection = inject_code(session, args.code.as_deref().unwrap_or_default()).await?;
                let status = eval_bridge(session, "codeSimStatus", None).await?;
                Ok(json!({"ok": injection.get("ok").and_then(Value::as_bool).unwrap_or(false),
                          "action": "set_code", "injection": injection, "status": status}))
            }
            CodeSimAction::Start => {
                // Stale Serial Monitor text from an earlier run is not evidence
                // that this sketch ran; clear it so any output after Start is new.
                let serial_reset = eval_bridge(session, "serialClear", None).await.unwrap_or(Value::Null);
                let injection = match args.code.as_deref() {
                    Some(code) if !code.trim().is_empty() => Some(inject_code(session, code).await?),
                    _ => None,
                };
                if let Some(injection) = injection.as_ref() {
                    if injection.get("ok").and_then(Value::as_bool) != Some(true) {
                        return Ok(json!({"ok": false, "action": "start", "injection": injection,
                            "serial_reset": serial_reset,
                            "error": "code injection did not reach the editor; simulation not started"}));
                    }
                }
                let injection_mode = injection
                    .as_ref()
                    .and_then(|value| value.get("mode"))
                    .and_then(Value::as_str)
                    .unwrap_or("none")
                    .to_string();
                let click = eval_bridge(session, "circuitSimStart", None).await?;
                bridge_guard(&click)?;

                // Compile + boot: AVR-GCC time shows up here as either a
                // visible error box or simulatorGui.running flipping true.
                // cp.isSimulating is optimistic (set on click), so the real
                // signal is simulator_running.
                let started_ts = std::time::Instant::now();
                let mut status = Value::Null;
                let mut compile_error: Option<String> = None;
                let mut running = false;
                let mut simulator_started = false;
                while started_ts.elapsed() < Duration::from_secs(12) {
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    status = eval_bridge(session, "codeSimStatus", None).await?;
                    if status.get("error_visible").and_then(Value::as_bool) == Some(true) {
                        if let Some(text) = status.get("compile_error").and_then(Value::as_str) {
                            if !text.trim().is_empty() {
                                compile_error = Some(text.trim().to_string());
                                break;
                            }
                        }
                    }
                    if status.get("simulator_running").and_then(Value::as_bool) == Some(true) {
                        running = true;
                        simulator_started = true;
                        // Let setup() print, but stop polling once it is running.
                        tokio::time::sleep(Duration::from_millis(1200)).await;
                        status = eval_bridge(session, "codeSimStatus", None).await?;
                        break;
                    }
                    if status.get("simulating").and_then(Value::as_bool) == Some(true) {
                        // The UI enters its compile state synchronously; allow AVR-GCC
                        // a short compile window, but do not mistake this for success.
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                }
                let has_compile_error = compile_error.is_some();
                let (mut compile_status, mut compiled) = compile_status(simulator_started, has_compile_error);
                let serial_after = status
                    .get("serial_text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .len();
                let serial_fresh = serial_after > 0;
                // A programmatic setValue() is not a user-origin edit, so
                // Tinkercad may silently re-run the previous build. Running is
                // then not evidence of a successful compile of this source.
                let mut compile_note: Option<&str> = None;
                if compile_status == "success" && injection_mode == "setValue" {
                    compile_status = "unknown";
                    compiled = false;
                    compile_note = Some("code was written programmatically (editor typing unavailable); Tinkercad may have re-run the previous build, so compilation is unverified");
                }
                let serial = if compile_status == "success" || serial_fresh {
                    eval_bridge(session, "circuitSerialRead", None).await?
                } else {
                    Value::Null
                };
                Ok(json!({
                    "ok": compile_status == "success",
                    "action": "start",
                    "injection": injection,
                    "injection_mode": injection_mode,
                    "serial_reset": serial_reset,
                    "serial_fresh": serial_fresh,
                    "click": click,
                    "compile_status": compile_status,
                    "compiled": compiled,
                    "compile_note": compile_note,
                    "compile_error": compile_error,
                    "simulating": status.get("simulating").cloned().unwrap_or(Value::Bool(false)),
                    "simulator_running": running,
                    "simulator_started": simulator_started,
                    "status": status,
                    "serial": serial,
                    "waited_ms": started_ts.elapsed().as_millis() as u64,
                }))
            }
            CodeSimAction::Stop => {
                let click = eval_bridge(session, "circuitSimStop", None).await?;
                bridge_guard(&click)?;
                let started = std::time::Instant::now();
                let mut status = click.clone();
                while started.elapsed() < Duration::from_secs(10) {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    status = eval_bridge(session, "codeSimStatus", None).await?;
                    if status.get("simulating").and_then(Value::as_bool) != Some(true) {
                        break;
                    }
                }
                let stopped = status.get("simulating").and_then(Value::as_bool) != Some(true);
                Ok(json!({"ok": stopped, "action": "stop", "stopped": stopped, "status": status}))
            }
            CodeSimAction::SerialRead => {
                let serial = eval_bridge(session, "circuitSerialRead", None).await?;
                bridge_guard(&serial)?;
                Ok(json!({"ok": true, "action": "serial_read", "serial": serial}))
            }
            CodeSimAction::SerialWrite => {
                let payload = json!({"input": args.input.clone().unwrap_or_default()}).to_string();
                let result = eval_bridge(session, "circuitSerialWrite", Some(&payload)).await?;
                bridge_guard(&result)?;
                Ok(json!({"ok": true, "action": "serial_write", "result": result}))
            }
        }
    }

    /// Read-only probe of the current page, used by diagnostics and Phase 2.
    pub async fn probe(&self) -> TkResult<Value> {
        let guard = self.inner.lock().await;
        let session = guard.as_ref().ok_or_else(|| {
            TkError::InvalidArg("no active session — call tk_session_attach first".into())
        })?;
        session.client.evaluate_json(&bridge_call("probe"), false).await
    }

    async fn snapshot(&self, session: &Session, status: &str) -> TkResult<Value> {
        let probe = session
            .client
            .evaluate_json(&bridge_call("probe"), false)
            .await
            .unwrap_or(Value::Null);
        let geometry = session
            .client
            .evaluate_json(&bridge_call("geometryBaseline"), false)
            .await
            .unwrap_or(Value::Null);

        let mode = probe
            .get("mode")
            .and_then(|m| m.as_str())
            .unwrap_or(session.mode.as_str())
            .to_string();
        let circuits_ready = mode == "circuits";

        let next_step = if circuits_ready {
            "Editor is in Circuits mode. Call tk_inspect_canvas to see the canvas."
        } else {
            "Open a circuit: Tinkercad dashboard -> Circuits -> Create new Circuit, then call tk_session_attach again with reuse=true."
        };

        Ok(json!({
            "status": status,
            "port": session.port,
            "target_id": session.target_id,
            "url": probe.get("url").cloned().unwrap_or(json!(session.url)),
            "title": probe.get("title").cloned().unwrap_or(Value::Null),
            "mode": mode,
            "circuits_ready": circuits_ready,
            "owns_browser": session.chrome.is_some(),
            "chrome_pid": session.chrome.as_ref().map(|c| c.pid),
            "user_data_dir": session.chrome.as_ref().map(|c| c.user_data_dir.display().to_string()),
            "geometry": geometry,
            "simulation_controls": probe.get("simulationControls").cloned().unwrap_or(Value::Null),
            "errors": probe.get("errors").cloned().unwrap_or(Value::Null),
            "next_step": next_step,
        }))
    }

    /// Kill a launched browser and drop the session (used by shutdown paths).
    pub async fn shutdown(&self) {
        let mut guard = self.inner.lock().await;
        if let Some(session) = guard.take() {
            session.client.close().await;
            if let Some(chrome) = session.chrome {
                chrome.shutdown();
            }
        }
    }
}

/// Pick the best page target: a Circuits editor wins, then any Tinkercad tab.
async fn pick_target(port: u16) -> TkResult<devtools_http::TargetInfo> {
    let targets = devtools_http::list_targets(port, Duration::from_secs(5)).await?;
    let pages: Vec<_> = targets.into_iter().filter(|t| t.is_page()).collect();
    if pages.is_empty() {
        return Err(TkError::NoPageTarget);
    }
    let circuits_editor = pages.iter().find(|t| {
        t.url.contains("tinkercad.com")
            && (t.title.starts_with("Circuit design")
                || t.url.contains("/circuits/design")
                || t.url.contains("/circuits/editor")
                || (t.url.contains("/things/")
                    && t.url.contains("/editel")))
    }).cloned();
    if let Some(target) = circuits_editor {
        return Ok(target);
    }
    let tinkercad = pages.iter().find(|t| t.url.contains("tinkercad.com")).cloned();
    tinkercad
        .or_else(|| pages.first().cloned())
        .ok_or(TkError::NoPageTarget)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_call_installs_then_invokes() {
        let expr = bridge_call("probe");
        assert!(expr.contains("window.__tkBridge"));
        assert!(expr.contains("return window.__tkBridge.probe();"));
        assert!(expr.contains("__tkBridge.v ==="), "install must be idempotent");
        // The guard must compare against the version the script installs, so
        // bumping bridge.js can never leave a stale guard behind.
        let version_line = BRIDGE_JS
            .lines()
            .find(|line| line.trim_start().starts_with("const VERSION ="))
            .expect("bridge declares VERSION");
        let version = version_line
            .split('=')
            .nth(1)
            .expect("version assignment")
            .trim()
            .trim_end_matches(';')
            .to_string();
        assert!(
            expr.contains(&format!("__tkBridge.v === {version}")),
            "install guard must match VERSION {version}"
        );
        // Balanced braces keep the expression a single statement for CDP.
        let opens = expr.matches('{').count();
        let closes = expr.matches('}').count();
        assert_eq!(opens, closes, "unbalanced braces in bridge expression");
    }

    #[test]
    fn compile_status_requires_positive_run_or_error_evidence() {
        assert_eq!(compile_status(true, false), ("success", true));
        assert_eq!(compile_status(false, true), ("error", false));
        assert_eq!(compile_status(false, false), ("unknown", false));
    }

    #[test]
    fn bridge_js_is_embedded_in_the_binary() {
        assert!(BRIDGE_JS.contains("function probe()"));
        assert!(BRIDGE_JS.len() > 2000);
    }

    #[test]
    fn bridge_exports_every_code_and_sim_entrypoint() {
        for function in [
            "codeSimStatus",
            "circuitSetCode",
            "circuitSimStart",
            "circuitSimStop",
            "circuitSerialRead",
            "circuitSerialWrite",
        ] {
            assert!(
                BRIDGE_JS.contains(&format!("    {function},")),
                "bridge must export {function}"
            );
            assert!(
                BRIDGE_JS.contains(&format!("function {function}(")),
                "bridge must define {function}"
            );
        }
    }

    #[test]
    fn wire_reader_calls_versioned_accessors_and_matches_composite_terminal_ids() {
        assert!(BRIDGE_JS.contains("const begin = wireData.begin || wire.start || wire.from"));
        assert!(BRIDGE_JS.contains("const finish = wireData.end || wire.to"));
        assert!(BRIDGE_JS.contains("data[field] == null ? 'null' : String(data[field])"));
        assert!(BRIDGE_JS.contains("component.pins.find((entry) => entry.id === composite)"));
    }

    #[test]
    fn frame_waits_survive_occluded_tabs() {
        // Chrome pauses requestAnimationFrame while the window is occluded, so a
        // bare rAF await hangs the whole bridge call and the CDP request times out
        // with a half-applied mutation still on the canvas.
        assert!(
            BRIDGE_JS.contains("const nextFrame ="),
            "bridge must wait through nextFrame()"
        );
        assert!(
            !BRIDGE_JS.contains("new Promise((resolve) => requestAnimationFrame"),
            "bridge must never await requestAnimationFrame alone"
        );
        assert!(
            BRIDGE_JS.contains("setTimeout(finish, timeoutMs)"),
            "nextFrame must fall back to a timer when frames are paused"
        );
    }

    #[test]
    fn code_sim_status_exposes_the_actual_simulator_running_state() {
        assert!(BRIDGE_JS.contains("simulator_running: rt.sim ? !!rt.sim.running : null"));
        assert!(BRIDGE_JS.contains("compile_error: cp.errorVisible ?"));
    }

    #[test]
    fn bridge_call_with_args_embeds_the_payload_and_guards_errors() {
        let expr = bridge_call_with_args("circuitSetCode", Some(r#"{"code":"void setup(){}"}"#));
        assert!(expr.contains(r#"window.__tkBridge.circuitSetCode({"code":"void setup(){}"})"#));
        assert!(expr.contains("bridge install failed"));
        assert!(expr.contains("JSON.stringify({error: String(e)})"));
        // Without args it is the plain zero-argument call.
        let plain = bridge_call_with_args("codeSimStatus", None);
        assert!(plain.contains("return window.__tkBridge.codeSimStatus();"));
    }

    #[test]
    fn spawn_avoids_occluding_sidebars() {
        assert!(
            BRIDGE_JS.contains("function occludingOverlays("),
            "bridge must measure visible UI sidebars/overlays over the SVG canvas"
        );
        assert!(
            BRIDGE_JS.contains("occludingOverlays(surface.el)")
                && BRIDGE_JS.contains("...overlays"),
            "circuitSpawnAndSet must treat occluding sidebars as occupied"
        );
        assert!(
            BRIDGE_JS.contains("-1"),
            "candidate placement search must step left/up when requested coords sit near a sidebar"
        );
    }

    #[test]
    fn wire_preflight_rejects_occluded_endpoints() {
        assert!(
            BRIDGE_JS.contains("function isPointOccluded("),
            "bridge must check document.elementFromPoint for UI occlusion"
        );
        assert!(
            BRIDGE_JS.contains("isPointOccluded(start.x, start.y")
                && BRIDGE_JS.contains("isPointOccluded(end.x, end.y"),
            "circuitDragWire preflight must reject endpoints covered by sidebars before clicking"
        );
    }

    #[test]
    fn auto_wire_cancels_dangling_wire_with_escape() {
        let src = include_str!("session.rs");
        assert!(
            src.contains("cancel_wire_mode") && src.contains("\"Escape\""),
            "circuit_auto_wire must dispatch Escape on failed wire attempts so endpoint 1 is not left latched"
        );
    }

    #[test]
    fn auto_wire_refreshes_endpoints_before_dispatch() {
        let src = include_str!("session.rs");
        assert!(
            src.contains("endpoint_point(session, &wire.from)") && src.contains("endpoint_point(session, &wire.to)"),
            "auto_wire must re-resolve both terminals right before dispatching mouse events"
        );
        assert!(
            BRIDGE_JS.contains("function endpointPoint("),
            "bridge must expose endpointPoint for a fresh coordinate read"
        );
        assert!(
            src.contains("for (x, y) in [fresh_start, fresh_end]"),
            "auto_wire must click the refreshed coordinates, not the planned ones"
        );
    }

    #[test]
    fn spawn_and_wire_settle_the_stuck_loading_veil() {
        assert!(
            BRIDGE_JS.contains("function settleLoadingOverlay("),
            "bridge must be able to finish a loading veil whose animation was paused"
        );
        assert!(
            BRIDGE_JS.matches("settleLoadingOverlay();").count() >= 4,
            "probe, spawn, wire and sim-start paths must settle the veil before measuring the canvas"
        );
        assert!(
            BRIDGE_JS.contains("!runtimeReady()"),
            "a loading veil must only count as occlusion while the runtime is absent"
        );
    }

    #[test]
    fn code_injection_prefers_sharejs_user_typing() {
        let src = include_str!("session.rs");
        assert!(
            src.contains("async fn type_code(") && src.contains("Input.insertText"),
            "code injection must type through CDP so Tinkercad marks the sketch dirty"
        );
        assert!(
            src.contains("codeEditorFocusSelect") && src.contains("codeEditorValue"),
            "typing path must focus/select and verify the editor value"
        );
        assert!(
            BRIDGE_JS.contains("function codeEditorFocusSelect(") && BRIDGE_JS.contains("function codeEditorValue("),
            "bridge must expose the editor handshake used for typing"
        );
    }

    #[test]
    fn start_clears_stale_serial_and_flags_programmatic_injection() {
        let src = include_str!("session.rs");
        assert!(
            src.contains("serialClear") && src.contains("\"serial_fresh\""),
            "start must clear stale Serial Monitor text and report freshness"
        );
        assert!(
            src.contains("injection_mode == \"setValue\""),
            "a programmatic injection must not be reported as a verified compile"
        );
        assert!(
            BRIDGE_JS.contains("function serialClear("),
            "bridge must expose serialClear"
        );
    }
}
