//! Parameter schemas for the MCP tools.
//!
//! Field docs matter: they are the model's only contract, so each one states
//! the unit, the default, and what happens on failure.

use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct SessionAttachArgs {
    /// Chrome DevTools port to attach to. Omit to launch a dedicated Chrome
    /// (or set env TK_CDP_PORT). Attaching never takes ownership of the browser.
    #[serde(default)]
    pub port: Option<u16>,

    /// Explicit path to chrome.exe / msedge.exe. Omit to auto-detect.
    #[serde(default)]
    pub chrome_path: Option<String>,

    /// User-data-dir for the dedicated profile.
    /// Default: `%LOCALAPPDATA%\tk-mcp\chrome-profile` (or `$TK_MCP_CHROME_PROFILE`).
    #[serde(default)]
    pub user_data_dir: Option<String>,

    /// Page to open when launching. Default: https://www.tinkercad.com/dashboard
    #[serde(default)]
    pub start_url: Option<String>,

    /// Launch without a window. Tinkercad needs WebGL, so default is false.
    #[serde(default)]
    pub headless: Option<bool>,

    /// Reuse an existing attached session instead of re-launching. Default true.
    #[serde(default)]
    pub reuse: Option<bool>,
}

#[derive(Debug, Deserialize, serde::Serialize, JsonSchema)]
pub struct CircuitSpawnAndSetArgs {
    /// Exact component label shown in the Circuits catalog, e.g. "Resistor".
    pub r#type: String,
    /// X CSS pixel on the visible circuit canvas, relative to its top-left.
    pub x: f64,
    /// Y CSS pixel on the visible circuit canvas, relative to its top-left.
    pub y: f64,
    /// Optional rotation angle in degrees; omitted leaves catalog default.
    #[serde(default)]
    pub rotation: Option<f64>,
    /// Optional component value; resistor values are interpreted as ohms.
    #[serde(default)]
    pub value: Option<serde_json::Value>,
    /// Optional LED/component color accepted by Tinkercad's property editor.
    #[serde(default)]
    pub color: Option<String>,
    /// Optional user-visible label/name.
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct CircuitAutoWireArgs {
    /// Requested endpoint pairs as "component.pin", such as "R1.1" and "U1.D13".
    pub connections: Vec<crate::domain::wireplan::ConnectionSpec>,
    /// Optional route grid spacing in CSS pixels. Default: 8.
    #[serde(default)]
    pub cell_px: Option<f64>,
    /// Clearance around component bodies in CSS pixels. Default: 4.
    #[serde(default)]
    pub clearance_px: Option<f64>,
    /// Optional colour override for all connections without a per-wire colour.
    #[serde(default)]
    pub color: Option<String>,
    /// Preview routes without mouse events. Default: false.
    #[serde(default)]
    pub dry_run: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct CircuitAuditArgs {
    /// Optional netlist JSON for fully offline auditing. When omitted, use the attached Tinkercad session.
    #[serde(default)]
    pub netlist: Option<serde_json::Value>,
    /// Supply voltage for LED estimates. Default: 5 V.
    #[serde(default)]
    pub supply_voltage: Option<f64>,
    /// Maximum LED current in milliamps. Default: 25 mA.
    #[serde(default)]
    pub max_current_ma: Option<f64>,
    /// Fallback LED forward voltage when colour is unknown. Default: 2 V.
    #[serde(default)]
    pub led_forward_voltage: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CodeSimAction {
    /// Report editor/simulation state without changing anything.
    Status,
    /// Open the Code panel in text mode and inject the Arduino source.
    SetCode,
    /// Compile and start the simulation; injects code first when provided.
    Start,
    /// Stop the running simulation.
    Stop,
    /// Return Serial Monitor output (and any AVR compile errors).
    SerialRead,
    /// Send a line to the Serial Monitor input.
    SerialWrite,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CircuitCodeAndSimArgs {
    /// Operation: status, set_code, start, stop, serial_read, or serial_write.
    #[serde(default = "default_code_action")]
    pub action: CodeSimAction,
    /// Arduino C++ source. Required for set_code; optional with start to inject then run.
    #[serde(default)]
    pub code: Option<String>,
    /// Text to send to the Serial Monitor input when action=serial_write.
    #[serde(default)]
    pub input: Option<String>,
}

fn default_code_action() -> CodeSimAction { CodeSimAction::Status }

#[derive(Debug, Deserialize, JsonSchema)]
pub struct InspectCanvasArgs {
    /// Capture only the circuit canvas instead of the whole viewport. Default false.
    #[serde(default)]
    pub canvas_only: Option<bool>,

    /// Include the probe payload (globals, editor chrome, errors) in the text
    /// summary. Default true.
    #[serde(default)]
    pub include_state: Option<bool>,

    /// Maximum width/height, in CSS pixels, of the captured region. Default 1600.
    #[serde(default)]
    pub max_px: Option<u32>,
}
