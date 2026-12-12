//! Chrome discovery + launch with a dedicated user-data-dir.
//!
//! Chrome 158 ignores `--remote-debugging-port` when the default profile is in
//! use, so we always launch with an explicit `--user-data-dir`. The resulting
//! process is assigned to a kill-on-close Job Object, and the port is read
//! back from `DevToolsActivePort` so nothing is hardcoded.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::error::{TkError, TkResult};
use crate::job::JobHandle;

#[derive(Debug, Clone)]
pub struct LaunchConfig {
    pub chrome_path: Option<PathBuf>,
    pub user_data_dir: PathBuf,
    /// `0` asks Chrome to pick a free port (written to DevToolsActivePort).
    pub port: u16,
    pub headless: bool,
    pub start_url: String,
    pub window_size: (u32, u32),
}

/// Resolve the default dedicated Chrome profile directory.
///
/// 1. `TK_MCP_CHROME_PROFILE` env var wins verbatim (non-empty values only).
/// 2. Otherwise `<LOCALAPPDATA>/tk-mcp/chrome-profile` on Windows, falling
///    back to the OS temp dir under `tk-mcp/chrome-profile`.
pub fn default_chrome_profile_with(env_override: Option<String>) -> PathBuf {
    if let Some(v) = env_override {
        let v = v.trim();
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("tk-mcp").join("chrome-profile")
}

/// Default dedicated Chrome profile (see [`default_chrome_profile_with`]).
pub fn default_chrome_profile() -> PathBuf {
    default_chrome_profile_with(std::env::var("TK_MCP_CHROME_PROFILE").ok())
}

impl Default for LaunchConfig {
    fn default() -> Self {
        Self {
            chrome_path: None,
            user_data_dir: default_chrome_profile(),
            port: 9222,
            headless: false,
            start_url: "https://www.tinkercad.com/dashboard".to_string(),
            window_size: (1680, 1050),
        }
    }
}

/// A launched Chrome plus its Job Object. Dropping `ChromeProcess` closes the
/// job handle, which kills every Chrome process in the tree.
pub struct ChromeProcess {
    pub child: Child,
    pub pid: u32,
    pub port: u16,
    pub user_data_dir: PathBuf,
    _job: JobHandle,
}

impl ChromeProcess {
    /// Stop Chrome by closing the job handle, then reap the child.
    pub fn shutdown(mut self) {
        drop(self._job);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                Err(_) => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Block until Chrome writes `DevToolsActivePort`, then return the port.
fn wait_for_port(user_data_dir: &Path, timeout: Duration) -> TkResult<u16> {
    let marker = user_data_dir.join("DevToolsActivePort");
    let deadline = Instant::now() + timeout;
    let mut last_err: Option<String> = None;
    while Instant::now() < deadline {
        match std::fs::read_to_string(&marker) {
            Ok(contents) => {
                if let Some(first) = contents.lines().next() {
                    if let Ok(port) = first.trim().parse::<u16>() {
                        return Ok(port);
                    }
                    last_err = Some(format!("unparsable DevToolsActivePort: {first:?}"));
                }
            }
            Err(err) => last_err = Some(err.to_string()),
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    Err(TkError::DevToolsUnreachable(format!(
        "{} (waited {:?}, last: {})",
        marker.display(),
        timeout,
        last_err.unwrap_or_else(|| "no error".into())
    )))
}

/// Standard Chrome install locations on Windows.
fn chrome_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for env in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
        if let Ok(root) = std::env::var(env) {
            out.push(PathBuf::from(&root).join("Google/Chrome/Application/chrome.exe"));
            out.push(PathBuf::from(&root).join("Microsoft/Edge/Application/msedge.exe"));
        }
    }
    out
}

/// Resolve the browser executable: explicit path wins, else first existing candidate.
pub fn find_browser(explicit: Option<&Path>) -> TkResult<PathBuf> {
    if let Some(path) = explicit {
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        return Err(TkError::ChromeNotFound(format!(
            "explicit path does not exist: {}",
            path.display()
        )));
    }
    let candidates = chrome_candidates();
    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }
    Err(TkError::ChromeNotFound(
        candidates
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", "),
    ))
}

/// Build the argument vector for the dedicated debugging profile.
pub fn build_args(cfg: &LaunchConfig) -> Vec<String> {
    let mut args = vec![
        format!("--user-data-dir={}", cfg.user_data_dir.display()),
        format!("--remote-debugging-port={}", cfg.port),
        "--remote-allow-origins=*".to_string(),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--disable-features=Translate,MediaRouter".to_string(),
        format!(
            "--window-size={},{}",
            cfg.window_size.0, cfg.window_size.1
        ),
        cfg.start_url.clone(),
    ];
    if cfg.headless {
        args.insert(0, "--headless=new".to_string());
        args.insert(1, "--disable-gpu".to_string());
    }
    args
}

/// Ask the OS for a free loopback port, then release it for Chrome to bind.
///
/// `--remote-debugging-port=0` was unreliable on a cold profile (Chrome wrote
/// DevToolsActivePort for a browser process that then relaunched), so the port
/// is chosen here and passed explicitly.
fn pick_free_port() -> TkResult<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|source| TkError::Io {
        path: "127.0.0.1:0".into(),
        source,
    })?;
    let port = listener
        .local_addr()
        .map(|addr| addr.port())
        .map_err(|source| TkError::Io {
            path: "127.0.0.1:0".into(),
            source,
        })?;
    drop(listener);
    Ok(port)
}

/// Launch Chrome with the dedicated profile, bind it to a Job Object, and
/// return the process plus the debugging port Chrome actually reports.
pub fn launch(cfg: &LaunchConfig) -> TkResult<ChromeProcess> {
    let exe = find_browser(cfg.chrome_path.as_deref())?;
    std::fs::create_dir_all(&cfg.user_data_dir).map_err(|source| TkError::Io {
        path: cfg.user_data_dir.display().to_string(),
        source,
    })?;

    let mut effective = cfg.clone();
    if effective.port == 0 {
        effective.port = pick_free_port()?;
    }

    // A stale marker would make us read the previous port; remove first.
    let marker = cfg.user_data_dir.join("DevToolsActivePort");
    let _ = std::fs::remove_file(&marker);

    let job = JobHandle::new_kill_on_close().map_err(|e| {
        TkError::Internal(format!("cannot create job object: {e}"))
    })?;

    let child = Command::new(&exe)
        .args(build_args(&effective))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|source| TkError::Io {
            path: exe.display().to_string(),
            source,
        })?;

    job.assign_process(&child).map_err(|source| TkError::Io {
        path: format!("job assign pid {}", child.id()),
        source,
    })?;

    // Chrome is authoritative about the port it bound; fall back to the one we
    // asked for when the marker is late or missing.
    let pid = child.id();
    let port = wait_for_port(&cfg.user_data_dir, Duration::from_secs(10))
        .unwrap_or(effective.port);

    Ok(ChromeProcess {
        child,
        pid,
        port,
        user_data_dir: cfg.user_data_dir.clone(),
        _job: job,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_targets_dedicated_profile() {
        // Env may be set by the host; assert shape, not an exact personal path.
        let cfg = LaunchConfig::default();
        assert!(
            !cfg.user_data_dir.to_string_lossy().contains("HERMES"),
            "default profile must not embed personal paths: {:?}",
            cfg.user_data_dir
        );
        assert_eq!(cfg.port, 9222, "fixed port keeps attach predictable");
        assert!(!cfg.headless, "Tinkercad needs GPU/WebGL -> headed");
    }

    #[test]
    fn default_profile_resolver_honours_env_override_without_drive_literals() {
        // Env override wins verbatim.
        let dir = default_chrome_profile_with(Some("C:/tmp/tk-profile-env".to_string()));
        assert_eq!(dir, PathBuf::from("C:/tmp/tk-profile-env"));

        // Fallback never hardcodes a personal drive path, and is a dedicated
        // profile subdir named `chrome-profile` under a generic base.
        let dir = default_chrome_profile_with(None);
        assert!(
            !dir.to_string_lossy().contains("HERMES"),
            "fallback must not embed personal paths: {dir:?}"
        );
        assert_eq!(
            dir.file_name().map(|n| n.to_string_lossy().into_owned()),
            Some("chrome-profile".to_string())
        );
        assert!(dir.is_absolute(), "fallback must be absolute: {dir:?}");
    }

    #[test]
    fn pick_free_port_returns_a_bindable_port() {
        let port = pick_free_port().expect("free port");
        assert!(port > 1024, "got {port}");
    }

    #[test]
    fn build_args_always_isolates_the_profile() {
        let cfg = LaunchConfig {
            port: 9333,
            user_data_dir: PathBuf::from("C:/tmp/tk-profile-test"),
            ..LaunchConfig::default()
        };
        let args = build_args(&cfg);
        assert!(args.iter().any(|a| a == "--user-data-dir=C:/tmp/tk-profile-test"));
        assert!(args.iter().any(|a| a == "--remote-debugging-port=9333"));
        assert!(args.iter().any(|a| a == "--remote-allow-origins=*"));
        assert!(args.iter().any(|a| a.starts_with("--window-size=1680,")));
        assert!(args.iter().any(|a| a == "https://www.tinkercad.com/dashboard"));
        assert!(!args.iter().any(|a| a.contains("headless")));
    }

    #[test]
    fn headless_adds_flags_at_front() {
        let cfg = LaunchConfig { headless: true, ..LaunchConfig::default() };
        let args = build_args(&cfg);
        assert_eq!(args[0], "--headless=new");
        assert_eq!(args[1], "--disable-gpu");
    }

    #[test]
    fn explicit_missing_path_is_reported() {
        let err = find_browser(Some(Path::new("D:/definitely/not/here.exe"))).unwrap_err();
        assert_eq!(err.kind(), "chrome_not_found");
        assert!(err.to_string().contains("explicit path does not exist"));
    }

    #[test]
    fn missing_marker_times_out_with_actionable_error() {
        let dir = std::env::temp_dir().join("tk-mcp-job-test-empty");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let err = wait_for_port(&dir, Duration::from_millis(250)).unwrap_err();
        assert_eq!(err.kind(), "devtools_unreachable");
        assert!(err.to_string().contains("DevToolsActivePort"));
    }

    #[test]
    fn marker_is_parsed_into_a_port() {
        let dir = std::env::temp_dir().join("tk-mcp-job-test-marker");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("DevToolsActivePort"), "54321\n/devtools/browser/abc\n").unwrap();
        assert_eq!(wait_for_port(&dir, Duration::from_secs(1)).unwrap(), 54321);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
