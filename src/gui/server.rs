use crate::gui::{assets::static_handler, handlers, state::AppState, ws::ws_handler};
use crate::progress::ProgressEvent;
use axum::{
    Router,
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
};
use std::net::SocketAddr;
use std::sync::Arc;

/// A fresh per-launch session token: 128 random bits, lowercase hex.
pub fn new_token() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS random number generator unavailable");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Constant-time comparison, so response timing cannot leak the token.
fn token_matches(given: &[u8], expected: &[u8]) -> bool {
    given.len() == expected.len()
        && given
            .iter()
            .zip(expected)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

/// The token a request carries: the `X-Dirsync-Token` header (fetch), or a
/// `token` query parameter (the WebSocket, whose browser API cannot set
/// headers).
fn request_token(request: &Request) -> Option<&str> {
    if let Some(h) = request.headers().get("x-dirsync-token") {
        return h.to_str().ok();
    }
    request
        .uri()
        .query()?
        .split('&')
        .find_map(|kv| kv.strip_prefix("token="))
}

/// Gate every API and WebSocket request.
///
/// Three independent checks:
/// 1. `Host` must be one of the localhost addresses at `port`: closes DNS
///    rebinding, where an attacker's page sends `Host: evil.com`.
/// 2. When `Origin` is present it must be ours: closes browser CSRF.
/// 3. The per-launch session token must match. Headers are trivial to forge
///    for any local *process*, and loopback is shared by every user of the
///    machine (all Linux users, all Windows RDP / fast-user-switching
///    sessions): without the token another user could drive this server,
///    which runs as you, into deleting your files. Only the browser tab
///    opened with the token in its URL fragment knows it.
async fn require_session(
    port: u16,
    token: Arc<str>,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let valid_hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    let valid_origins = [
        format!("http://127.0.0.1:{port}"),
        format!("http://localhost:{port}"),
    ];

    let host = request
        .headers()
        .get("host")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    if !valid_hosts.iter().any(|v| v == host) {
        return Err(StatusCode::FORBIDDEN);
    }

    if let Some(origin) = request.headers().get("origin")
        && !valid_origins
            .iter()
            .any(|v| v == origin.to_str().unwrap_or(""))
    {
        return Err(StatusCode::FORBIDDEN);
    }

    match request_token(&request) {
        Some(given) if token_matches(given.as_bytes(), token.as_bytes()) => {
            Ok(next.run(request).await)
        }
        _ => Err(StatusCode::UNAUTHORIZED),
    }
}

/// The Content-Security-Policy of every response.
///
/// Any script running in the page's origin can read the session token, so
/// only the bundle's own script files may run: no inline script, no eval,
/// nothing from another origin. Should one run anyway, `connect-src` keeps
/// it from sending the token or a directory listing anywhere but this
/// instance. Styles allow `'unsafe-inline'`: Svelte writes `style`
/// attributes for layout (tree indentation, progress width), and a style
/// cannot read the token.
fn content_security_policy(port: u16) -> String {
    [
        "default-src 'none'".to_owned(),
        "script-src 'self'".to_owned(),
        "style-src 'self' 'unsafe-inline'".to_owned(),
        "img-src 'self'".to_owned(),
        // 'self' covers fetch; the WebSocket's ws:// origin is named
        // explicitly because older browsers do not count it as 'self'.
        format!("connect-src 'self' ws://127.0.0.1:{port} ws://localhost:{port}"),
        "object-src 'none'".to_owned(),
        "base-uri 'none'".to_owned(),
        "form-action 'none'".to_owned(),
        "frame-ancestors 'none'".to_owned(),
        // Trusted Types: HTML sinks (innerHTML and the like) accept only
        // values made by Svelte's template policy, so no file name can ever
        // be parsed as markup. Browsers without Trusted Types ignore both.
        "require-trusted-types-for 'script'".to_owned(),
        "trusted-types svelte-trusted-html".to_owned(),
    ]
    .join("; ")
}

/// The complete HTTP surface: API and WebSocket behind `require_session`,
/// static assets without it (the page must load before it can read the
/// token from its own URL; the assets contain no secrets and change nothing).
/// Every response, rejections included, carries the security headers.
pub fn router(state: Arc<AppState>, port: u16, token: String) -> Router {
    let token: Arc<str> = token.into();
    let csp = HeaderValue::from_str(&content_security_policy(port))
        .expect("the CSP is a valid header value");
    Router::new()
        .route(
            "/api/v1/config",
            get(handlers::get_config).put(handlers::put_config),
        )
        .route("/api/v1/preview", post(handlers::post_preview))
        .route("/api/v1/run", post(handlers::post_run))
        .route("/api/v1/pause", post(handlers::post_pause))
        .route("/api/v1/cancel", post(handlers::post_cancel))
        .route("/api/v1/browse", post(handlers::post_browse))
        .route("/api/v1/complete", post(handlers::post_complete))
        .route("/api/v1/stat", post(handlers::post_stat))
        .route("/api/v1/shutdown", post(handlers::post_shutdown))
        .route("/api/v1/plan", get(handlers::get_plan))
        .route("/api/v1/log", get(handlers::get_log))
        .route("/api/v1/system", get(handlers::get_system))
        .route("/ws", get(ws_handler))
        .layer(middleware::from_fn(move |req, next| {
            require_session(port, token.clone(), req, next)
        }))
        .with_state(state)
        .fallback(static_handler)
        // Added last so it wraps the fallback and the session gate as well.
        .layer(middleware::map_response(move |mut response: Response| {
            let csp = csp.clone();
            async move {
                let headers = response.headers_mut();
                headers.insert(header::CONTENT_SECURITY_POLICY, csp);
                headers.insert(
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                );
                response
            }
        }))
}

/// Buffer a log entry for `GET /log` (the single server-side writer).
fn record_log(state: &AppState, entry: crate::progress::LogEntry) {
    let mut buf = state.log_buffer.lock().unwrap();
    crate::gui::ws::push_log_entry(&mut buf, entry);
}

/// One line to the console, ignoring a failed write: after SIGHUP the
/// terminal is gone, and `println!` would panic on the error mid-shutdown.
fn console_line(to_stderr: bool, line: std::fmt::Arguments) {
    use std::io::Write;
    let _ = if to_stderr {
        writeln!(std::io::stderr(), "{line}")
    } else {
        writeln!(std::io::stdout(), "{line}")
    };
}

/// Record that the log consumer fell `missed` events behind the broadcast
/// channel, so the buffered log shows the gap instead of hiding it.
pub fn record_lag(state: &AppState, missed: u64) {
    let entry = crate::gui::ws::lag_notice(missed, state.progress.current_run());
    console_line(true, format_args!("[WARN ] {}", entry.message));
    record_log(state, entry);
}

/// How many ports above the configured one a further window may take.
const PORT_FALLBACKS: u16 = 20;

/// Bind `port`, or the next free one above it when another dirsync window
/// (or anything else) already holds it. The chosen port is used for this
/// run only and never saved.
pub async fn bind_free(port: u16) -> std::io::Result<tokio::net::TcpListener> {
    let last = port.saturating_add(PORT_FALLBACKS);
    let mut candidate = port;
    loop {
        match tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], candidate))).await {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && candidate < last => {
                candidate += 1;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                return Err(std::io::Error::new(
                    e.kind(),
                    format!("ports {port}-{last} are all in use; pass --port to choose another"),
                ));
            }
            other => return other,
        }
    }
}

pub async fn start(state: Arc<AppState>, port: u16) -> anyhow::Result<()> {
    // Bind first and derive everything user-visible - printed URL, browser
    // open, Host/Origin allowlist - from the *actual* bound address, so a
    // port the OS reassigns can never produce an unreachable UI.
    let listener = bind_free(port).await?;
    let addr = listener.local_addr()?;
    let port = addr.port();

    let token = new_token();
    let app = router(state.clone(), port, token.clone());

    // The token travels in the fragment: browsers never send it to the
    // server in a request line or a Referer, and the page moves it into
    // sessionStorage and strips it from the address bar.
    let url = format!("http://{addr}/#t={token}");
    println!("dirsync GUI running at {url}");

    // Open the browser in the background. `that_detached` with open's
    // `shellexecute-on-windows` feature calls ShellExecuteExW directly:
    // `open::that` starts a hidden PowerShell and waits for it (about
    // 300 ms on a worker thread), and fails where PowerShell is blocked.
    let url2 = url.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let opened = tokio::task::spawn_blocking(move || open::that_detached(&url2)).await;
        if let Ok(Err(e)) = opened {
            eprintln!("Could not open browser: {e}");
        }
    });

    // Listen for OS signals and turn them into an orderly shutdown so the
    // frontend receives a WsEvent::Shutdown before the connection drops.
    let state_sig = state.clone();
    tokio::spawn(async move {
        shutdown_signal().await;
        state_sig.request_shutdown().await;
    });

    // Mirror log entries to the console so `--gui` runs are debuggable without
    // needing a browser open, and fill the ring buffer that GET /api/v1/log
    // serves. Both happen here, in one task, rather than per WebSocket
    // connection: otherwise two open tabs duplicated every entry and a
    // headless period buffered nothing.
    let mut console_rx = state.progress.subscribe();
    let mut console_shutdown_rx = state.shutdown_tx.subscribe();
    let log_state = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                ev = console_rx.recv() => {
                    match ev {
                        Ok(ProgressEvent::LogEntry(entry)) => {
                            record_log(&log_state, entry.clone());
                            let prefix = match entry.level {
                                crate::progress::LogLevel::Info    => "INFO ",
                                crate::progress::LogLevel::Warning => "WARN ",
                                crate::progress::LogLevel::Error   => "ERROR",
                            };
                            let to_stderr = matches!(entry.level, crate::progress::LogLevel::Error);
                            console_line(to_stderr, format_args!("[{prefix}] {}", entry.message));
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                            record_lag(&log_state, missed);
                        }
                        Err(_) | Ok(ProgressEvent::Shutdown) => break,
                        _ => {}
                    }
                }
                _ = console_shutdown_rx.changed() => break,
            }
        }
    });

    serve_until_shutdown(listener, app, state.shutdown_tx.subscribe(), SHUTDOWN_GRACE).await?;

    // request_shutdown set the cancel flag; give the executor the chance to
    // observe it and write its final status instead of dropping it mid-op.
    let run_task = state.run_task.lock().unwrap().take();
    if let Some(handle) = run_task {
        let _ = handle.await;
    }
    Ok(())
}

/// How long open connections may keep the server up after shutdown.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Serve `app` until `shutdown` turns true, then let open connections finish
/// for at most `grace`.
///
/// axum 0.8's graceful shutdown waits for every connection, and it sets no
/// header-read timeout: a client that sends half a request, which any local
/// process can, kept the server and its folder-registry claim alive forever.
/// After `grace` the remaining connections are dropped with the server.
pub async fn serve_until_shutdown(
    listener: tokio::net::TcpListener,
    app: Router,
    shutdown: tokio::sync::watch::Receiver<bool>,
    grace: std::time::Duration,
) -> std::io::Result<()> {
    let mut serve_rx = shutdown.clone();
    let mut grace_rx = shutdown;
    let serve = axum::serve(listener, app).with_graceful_shutdown(async move {
        // Err: the sender is gone, which also means shut down.
        let _ = serve_rx.wait_for(|down| *down).await;
    });
    tokio::select! {
        result = serve => result,
        _ = async {
            let _ = grace_rx.wait_for(|down| *down).await;
            tokio::time::sleep(grace).await;
        } => {
            console_line(
                true,
                format_args!(
                    "[WARN ] connections still open {} s after shutdown: closing them",
                    grace.as_secs()
                ),
            );
            Ok(())
        }
    }
}

/// Resolves when SIGINT (Ctrl+C), SIGTERM or SIGHUP is received, or, on
/// Windows, when the console window is closed.
pub async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c().await.ok();
    };

    // SIGHUP: the terminal running `dirsync --gui` was closed, or its SSH
    // session dropped. Its default action killed the process mid-run,
    // skipping the orderly cancel, like a closed console window on Windows.
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        // A signal that cannot be registered simply never fires.
        async fn received(kind: SignalKind) {
            match signal(kind) {
                Ok(mut stream) => {
                    stream.recv().await;
                }
                Err(_) => std::future::pending::<()>().await,
            }
        }
        tokio::select! {
            _ = ctrl_c => {}
            _ = received(SignalKind::terminate()) => {}
            _ = received(SignalKind::hangup()) => {}
        }
    }

    // dirsync is a console program, so the GUI always has a console window:
    // closing it used to kill the process at once, skipping the orderly
    // cancel. Windows grants a few seconds after CTRL_CLOSE_EVENT while the
    // handler is registered, enough for request_shutdown and the executor.
    #[cfg(windows)]
    {
        let ctrl_close = async {
            match tokio::signal::windows::ctrl_close() {
                Ok(mut close) => {
                    close.recv().await;
                }
                Err(_) => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            _ = ctrl_c => {}
            _ = ctrl_close => {}
        }
    }

    #[cfg(not(any(unix, windows)))]
    ctrl_c.await;
}
