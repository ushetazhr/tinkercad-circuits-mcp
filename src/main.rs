// Copyright (c) 2026 ushetazhr — MIT License (see LICENSE).
//! Binary entry point: parse minimal CLI flags, configure logging to stderr,
//! and serve MCP over stdio (stdout is reserved for JSON-RPC).

use std::path::PathBuf;
use std::process::ExitCode;

use rmcp::transport::stdio;
use rmcp::ServiceExt;
use tk_mcp::mcp::session::Defaults;
use tk_mcp::mcp::TkServer;

const HELP: &str = "\
tk-mcp — Tinkercad Circuits MCP server (stdio)

USAGE:
    tk-mcp [OPTIONS]

OPTIONS:
    --port <u16>            Attach to an existing Chrome DevTools port
    --chrome-path <PATH>    chrome.exe / msedge.exe to launch
    --user-data-dir <PATH>  Dedicated profile (default: %LOCALAPPDATA%/tk-mcp/chrome-profile; override: TK_MCP_CHROME_PROFILE env)
    --start-url <URL>       Page to open on launch (default: https://www.tinkercad.com/dashboard)
    --headless              Launch Chrome without a window (WebGL may break)
    --log-level <LEVEL>     error|warn|info|debug|trace (default: info)
    -h, --help              Print this help
    -V, --version           Print version

ENVIRONMENT:
    TK_CDP_PORT             Same as --port
    RUST_LOG                Overrides --log-level
";

#[derive(Debug, Default)]
struct Cli {
    defaults: Defaults,
    log_level: Option<String>,
}

fn parse_cli() -> Result<Option<Cli>, String> {
    let mut cli = Cli::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut take = |flag: &str| -> Result<String, String> {
            args.next()
                .ok_or_else(|| format!("{flag} requires a value"))
        };
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("tk-mcp {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--port" | "TK_CDP_PORT" => {
                let value = take("--port")?;
                cli.defaults.port = Some(
                    value
                        .parse::<u16>()
                        .map_err(|e| format!("--port: {e}"))?,
                );
            }
            "--chrome-path" => {
                cli.defaults.chrome_path = Some(PathBuf::from(take("--chrome-path")?));
            }
            "--user-data-dir" => {
                cli.defaults.user_data_dir = Some(PathBuf::from(take("--user-data-dir")?));
            }
            "--start-url" => {
                cli.defaults.start_url = Some(take("--start-url")?);
            }
            "--headless" => cli.defaults.headless = Some(true),
            "--log-level" => cli.log_level = Some(take("--log-level")?),
            other => return Err(format!("unknown argument: {other}\n\n{HELP}")),
        }
    }
    Ok(Some(cli))
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> ExitCode {
    let cli = match parse_cli() {
        Ok(Some(cli)) => cli,
        Ok(None) => return ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(2);
        }
    };

    let level = std::env::var("RUST_LOG")
        .ok()
        .or(cli.log_level)
        .unwrap_or_else(|| "info".to_string());
    let filter = match level.to_ascii_lowercase().as_str() {
        "error" => tracing::Level::ERROR,
        "warn" => tracing::Level::WARN,
        "debug" => tracing::Level::DEBUG,
        "trace" => tracing::Level::TRACE,
        _ => tracing::Level::INFO,
    };
    eprintln!("tk-mcp by ushetazhr - https://github.com/ushetazhr/tinkercad-circuits-mcp");

    tracing_subscriber::fmt()
        .with_max_level(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_target(false)
        .init();

    tracing::info!(version = env!("CARGO_PKG_VERSION"), "tk-mcp starting (stdio)");

    let server = TkServer::with_defaults(cli.defaults);
    match server.serve(stdio()).await {
        Ok(service) => {
            if let Err(err) = service.waiting().await {
                tracing::error!(%err, "session ended with error");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            tracing::error!(%err, "failed to start MCP server");
            ExitCode::FAILURE
        }
    }
}
