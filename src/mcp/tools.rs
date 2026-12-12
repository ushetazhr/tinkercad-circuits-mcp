//! MCP surface: the tools the model can call.

use std::sync::Arc;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{tool, tool_handler, tool_router, ErrorData as McpError, ServerHandler};

use crate::mcp::params::{
    CircuitAuditArgs, CircuitAutoWireArgs, CircuitCodeAndSimArgs, CircuitSpawnAndSetArgs,
    InspectCanvasArgs, SessionAttachArgs,
};
use crate::mcp::session::{Defaults, SessionManager};

#[derive(Clone)]
pub struct TkServer {
    session: Arc<SessionManager>,
}

impl TkServer {
    pub fn new() -> Self {
        Self::with_defaults(Defaults::default())
    }

    pub fn with_defaults(defaults: Defaults) -> Self {
        Self {
            session: Arc::new(SessionManager::with_defaults(defaults)),
        }
    }

    pub fn session(&self) -> &SessionManager {
        &self.session
    }
}

impl Default for TkServer {
    fn default() -> Self {
        Self::new()
    }
}

#[tool_router]
impl TkServer {
    /// Attach to Chrome (or launch the dedicated profile), verify Circuits mode,
    /// and record the canvas geometry baseline.
    #[tool(
        description = "Attach to a Chrome instance driving Tinkercad (or launch a dedicated profile (default `%LOCALAPPDATA%\\tk-mcp\\chrome-profile`)), detect whether the editor is in Circuits mode, and capture the canvas geometry baseline so later coordinates are deterministic. Returns port, target id, mode, circuits_ready, and next_step. Call this first; every other tool needs an active session."
    )]
    async fn tk_session_attach(
        &self,
        Parameters(args): Parameters<SessionAttachArgs>,
    ) -> Result<CallToolResult, McpError> {
        match self.session.attach(&args).await {
            Ok(value) => Ok(CallToolResult::success(vec![ContentBlock::text(
                serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string()),
            )])),
            Err(err) => Err(err.to_mcp()),
        }
    }

    /// Read the active component model, terminal pixel coordinates, bounding boxes, and wires.
    #[tool(
        description = "Read the current Circuits model as structured JSON: all active components, values, rotations, CSS-pixel bounding boxes, pin names and screen coordinates, and connected wire endpoints. Coordinates are recomputed from current rendered geometry on every call, so pan/zoom is not cached. Requires tk_session_attach."
    )]
    async fn tk_circuit_read_netlist(&self) -> Result<CallToolResult, McpError> {
        match self.session.circuit_read_netlist().await {
            Ok(value) => Ok(CallToolResult::success(vec![ContentBlock::text(
                serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string()),
            )])),
            Err(err) => Err(err.to_mcp()),
        }
    }

    /// Spawn one component from the catalog and set optional properties.
    #[tool(
        description = "Search the Circuits catalog for one component, place it on an unoccupied canvas coordinate, optionally set rotation/value/color/label, and verify the model afterward. x/y are CSS pixels relative to the visible canvas. Requires stable geometry and tk_session_attach."
    )]
    async fn tk_circuit_spawn_and_set(
        &self,
        Parameters(args): Parameters<CircuitSpawnAndSetArgs>,
    ) -> Result<CallToolResult, McpError> {
        match self.session.circuit_spawn_and_set(&args).await {
            Ok(value) => Ok(CallToolResult::success(vec![ContentBlock::text(
                serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string()),
            )])),
            Err(err) => Err(err.to_mcp()),
        }
    }

    /// Route and draw wires between pin pairs with orthogonal A*.
    #[tool(
        description = "Plan and draw jumper wires between explicit pin pairs. Each connection is \"component.pin\" -> \"component.pin\". Pairs already joined by a breadboard bus or an existing electrical node are skipped as redundant. Routes use orthogonal A* on an 8 px grid (cell_px) with component bodies as obstacles plus clearance_px, and colours follow the role: red for supply, black for ground, blue/yellow/green for signals, unless color or a per-connection colour is given. Wires are drawn with calibrated CDP mouse drags and each one is verified against a fresh netlist read. Use dry_run=true to inspect the routes without touching the circuit. Requires tk_session_attach."
    )]
    async fn tk_circuit_auto_wire(
        &self,
        Parameters(args): Parameters<CircuitAutoWireArgs>,
    ) -> Result<CallToolResult, McpError> {
        match self.session.circuit_auto_wire(&args).await {
            Ok(value) => Ok(CallToolResult::success(vec![ContentBlock::text(
                serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string()),
            )])),
            Err(err) => Err(err.to_mcp()),
        }
    }

    /// Static electrical linter over the netlist graph.
    #[tool(
        description = "Run the offline electrical linter on the netlist graph. Detects supply-to-ground shorts, LEDs without a series resistor or above max_current_ma (default 25 mA) by Ohm's law, reversed LED/diode/electrolytic-capacitor polarity, floating board inputs, and 5 V vs 3.3 V logic-level mismatches. Findings are sorted and each carries severity (error/warning/info), rule, component_ids, message, and fix_hint. Pass netlist JSON to audit offline without a session; omit it to audit the attached circuit."
    )]
    async fn tk_circuit_audit_electrical(
        &self,
        Parameters(args): Parameters<CircuitAuditArgs>,
    ) -> Result<CallToolResult, McpError> {
        match self.session.circuit_audit_electrical(&args).await {
            Ok(value) => Ok(CallToolResult::success(vec![ContentBlock::text(
                serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string()),
            )])),
            Err(err) => Err(err.to_mcp()),
        }
    }

    /// Open the Code panel, inject Arduino source, and drive the simulator.
    #[tool(
        description = "Control Tinkercad's Code panel and the circuit simulator. action=status reports editor mode, simulation state, compile errors, Serial Monitor text, and a damage/overload heuristic. action=set_code switches the panel to Text mode and injects the Arduino C++ source directly into the CodeMirror instance, then verifies the device model's Code property (the value AVR-GCC actually compiles) and repairs it if the editor did not sync. action=start optionally injects code, clicks Start Simulation, then waits up to 30 s: it returns compiled=false plus the AVR-GCC error text when the build fails, or compiled=true, simulating=true and the Serial Monitor snapshot when the sketch runs. action=stop halts the simulation and waits for the stopped state. action=serial_read returns the Serial Monitor buffer; action=serial_write sends one line through the panel's own Send handler. Requires tk_session_attach on a circuit that contains a programmable component such as Arduino Uno R3."
    )]
    async fn tk_circuit_code_and_sim(
        &self,
        Parameters(args): Parameters<CircuitCodeAndSimArgs>,
    ) -> Result<CallToolResult, McpError> {
        match self.session.circuit_code_and_sim(&args).await {
            Ok(value) => Ok(CallToolResult::success(vec![ContentBlock::text(
                serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string()),
            )])),
            Err(err) => Err(err.to_mcp()),
        }
    }

    /// Screenshot the Circuits viewport plus a simulation/error summary.
    #[tool(
        description = "Return the Tinkercad Circuits viewport as a native PNG image (ImageContent) together with a text summary: editor mode, page title, simulation controls found, visible UI errors, and optionally the full runtime probe including candidate JS globals. Use canvas_only=true to crop to the circuit surface and max_px to bound the image size. Requires an active session from tk_session_attach."
    )]
    async fn tk_inspect_canvas(
        &self,
        Parameters(args): Parameters<InspectCanvasArgs>,
    ) -> Result<CallToolResult, McpError> {
        match self.session.inspect(&args).await {
            Ok((png_b64, summary)) => {
                let text = serde_json::to_string_pretty(&summary).unwrap_or_default();
                Ok(CallToolResult::success(vec![
                    ContentBlock::text(text),
                    ContentBlock::image(png_b64, "image/png"),
                ]))
            }
            Err(err) => Err(err.to_mcp()),
        }
    }
}

#[tool_handler]
impl ServerHandler for TkServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "tk-mcp",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "Tinkercad Circuits control server. Workflow: tk_session_attach -> tk_inspect_canvas \
                 -> (Phase 2) tk_circuit_read_netlist / tk_circuit_spawn_and_set / tk_circuit_auto_wire \
                 / tk_circuit_audit_electrical / tk_circuit_code_and_sim. \
                 Chrome runs with a dedicated profile so the Autodesk login persists; if the editor is \
                 not on a circuit, open one in the browser and re-attach with reuse=true."
                    .to_string(),
            )
    }
}
