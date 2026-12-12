//! Typed errors for the Tinkercad Circuits MCP server.
//!
//! Every variant maps to an actionable message so the LLM can correct course
//! (e.g. "Chrome not found -> pass chrome_path in config").

use rmcp::ErrorData as McpError;
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum TkError {
    #[error("Chrome executable not found. Install Chrome or pass --chrome-path. Searched: {0}")]
    ChromeNotFound(String),

    #[error("CDP connect failed at {url}: {source}")]
    CdpConnect {
        url: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },

    #[error("CDP protocol error ({method}): {message}")]
    CdpProtocol { method: String, message: String },

    #[error("CDP request timeout after {0} ms")]
    CdpTimeout(u64),

    #[error("CDP connection closed while waiting for {0}")]
    CdpClosed(String),

    #[error("DevTools endpoint {0} is not reachable (is Chrome running with --remote-debugging-port?)")]
    DevToolsUnreachable(String),

    #[error("No page target found in Chrome (open a Tinkercad tab first)")]
    NoPageTarget,

    #[error("Target URL is not a Tinkercad page: {0}")]
    NotTinkercad(String),

    #[error("Not the Circuits editor (detected: {0}). Open /circuits/design first.")]
    NotCircuitsEditor(String),

    #[error("JavaScript bridge failed: {0}")]
    Bridge(String),

    #[error("Invalid argument: {0}")]
    InvalidArg(String),

    #[error("I/O error on {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("{0}")]
    Internal(String),
}

pub type TkResult<T> = Result<T, TkError>;

impl TkError {
    /// Convert to an MCP error the model can act on. `code` stays
    /// `internal_error` except for bad arguments, which map to invalid params.
    pub fn to_mcp(&self) -> McpError {
        let data = json!({
            "kind": self.kind(),
            "detail": self.to_string(),
        });
        match self {
            TkError::InvalidArg(_) => McpError::invalid_params(self.to_string(), Some(data)),
            _ => McpError::internal_error(self.to_string(), Some(data)),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            TkError::ChromeNotFound(_) => "chrome_not_found",
            TkError::CdpConnect { .. } => "cdp_connect",
            TkError::CdpProtocol { .. } => "cdp_protocol",
            TkError::CdpTimeout(_) => "cdp_timeout",
            TkError::CdpClosed(_) => "cdp_closed",
            TkError::DevToolsUnreachable(_) => "devtools_unreachable",
            TkError::NoPageTarget => "no_page_target",
            TkError::NotTinkercad(_) => "not_tinkercad",
            TkError::NotCircuitsEditor(_) => "not_circuits_editor",
            TkError::Bridge(_) => "bridge_failed",
            TkError::InvalidArg(_) => "invalid_argument",
            TkError::Io { .. } => "io_error",
            TkError::Json(_) => "json_error",
            TkError::Internal(_) => "internal",
        }
    }
}

impl From<std::io::Error> for TkError {
    fn from(source: std::io::Error) -> Self {
        TkError::Io {
            path: "<unspecified>".to_string(),
            source,
        }
    }
}

impl From<TkError> for McpError {
    fn from(err: TkError) -> Self {
        err.to_mcp()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_arg_maps_to_invalid_params() {
        let err = TkError::InvalidArg("zoom must be > 0".into());
        let mcp = err.to_mcp();
        assert_eq!(mcp.code, rmcp::model::ErrorCode::INVALID_PARAMS);
    }

    #[test]
    fn chrome_not_found_maps_to_internal_error_with_kind() {
        let err = TkError::ChromeNotFound("C:/Program Files/Google/Chrome".into());
        let mcp = err.to_mcp();
        assert_eq!(mcp.code, rmcp::model::ErrorCode::INTERNAL_ERROR);
        let data = mcp.data.expect("data present");
        assert_eq!(data["kind"], "chrome_not_found");
    }

    #[test]
    fn io_error_carries_path_and_source() {
        let err = TkError::Io {
            path: "C:/tmp/x.png".into(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "missing"),
        };
        assert!(err.to_string().contains("C:/tmp/x.png"));
        assert_eq!(err.kind(), "io_error");
    }
}
