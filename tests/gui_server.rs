//! The HTTP boundary: the token and same-origin middleware in front of every
//! API route. This is the whole security perimeter of a server that can
//! delete files, so it is tested on the real router.
#![cfg(feature = "gui")]

use axum::body::Body;
use axum::http::{Request, StatusCode};
use dirsync::config::AppConfig;
use dirsync::gui::server::router;
use dirsync::gui::state::AppState;
use tempfile::TempDir;
use tower::ServiceExt;

const PORT: u16 = 7373;
const TOKEN: &str = "0123456789abcdef0123456789abcdef";

fn app(dir: &TempDir) -> axum::Router {
    let config = AppConfig {
        path: Some(dir.path().join("config.toml")),
        ..AppConfig::default()
    };
    let (state, _rx) = AppState::new(config, true, false);
    router(state, PORT, TOKEN.to_owned())
}

fn get(uri: &str) -> axum::http::request::Builder {
    Request::builder()
        .uri(uri)
        .header("host", format!("127.0.0.1:{PORT}"))
}

async fn status(app: axum::Router, req: Request<Body>) -> StatusCode {
    app.oneshot(req).await.unwrap().status()
}

#[tokio::test]
async fn an_api_call_without_the_token_is_unauthorized() {
    let dir = TempDir::new().unwrap();
    // Another local user can forge Host and Origin, but cannot know the token.
    let req = get("/api/v1/config").body(Body::empty()).unwrap();
    assert_eq!(status(app(&dir), req).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn an_api_call_with_a_wrong_token_is_unauthorized() {
    let dir = TempDir::new().unwrap();
    let req = get("/api/v1/config")
        .header("x-dirsync-token", "ffffffffffffffffffffffffffffffff")
        .body(Body::empty())
        .unwrap();
    assert_eq!(status(app(&dir), req).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn an_api_call_with_the_token_succeeds() {
    let dir = TempDir::new().unwrap();
    let req = get("/api/v1/config")
        .header("x-dirsync-token", TOKEN)
        .body(Body::empty())
        .unwrap();
    assert_eq!(status(app(&dir), req).await, StatusCode::OK);
}

#[tokio::test]
async fn the_websocket_route_requires_the_token_too() {
    let dir = TempDir::new().unwrap();
    let req = get("/ws").body(Body::empty()).unwrap();
    assert_eq!(status(app(&dir), req).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_foreign_host_is_rejected_even_with_the_token() {
    let dir = TempDir::new().unwrap();
    // DNS rebinding: the page is served from evil.example under our IP.
    let req = Request::builder()
        .uri("/api/v1/config")
        .header("host", "evil.example")
        .header("x-dirsync-token", TOKEN)
        .body(Body::empty())
        .unwrap();
    assert_eq!(status(app(&dir), req).await, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_cross_origin_post_is_rejected_even_with_the_token() {
    let dir = TempDir::new().unwrap();
    let req = get("/api/v1/cancel")
        .method("POST")
        .header("origin", "https://evil.example")
        .header("x-dirsync-token", TOKEN)
        .body(Body::empty())
        .unwrap();
    assert_eq!(status(app(&dir), req).await, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_same_origin_post_with_the_token_is_accepted() {
    let dir = TempDir::new().unwrap();
    let req = get("/api/v1/cancel")
        .method("POST")
        .header("origin", format!("http://127.0.0.1:{PORT}"))
        .header("x-dirsync-token", TOKEN)
        .body(Body::empty())
        .unwrap();
    assert!(status(app(&dir), req).await.is_success());
}

#[tokio::test]
async fn a_bare_get_cannot_burn_the_one_shot_auto_preview() {
    let dir = TempDir::new().unwrap();
    let app = app(&dir);
    // What `<img src=".../api/v1/system">` on any website sends.
    let forged = get("/api/v1/system").body(Body::empty()).unwrap();
    assert_eq!(status(app.clone(), forged).await, StatusCode::UNAUTHORIZED);

    let real = get("/api/v1/system")
        .header("x-dirsync-token", TOKEN)
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(real).await.unwrap();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 16)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["auto_preview"], true);
}

#[tokio::test]
async fn static_assets_need_no_token() {
    let dir = TempDir::new().unwrap();
    // The page must load to read the token from its own URL fragment.
    let req = get("/").body(Body::empty()).unwrap();
    assert_ne!(status(app(&dir), req).await, StatusCode::UNAUTHORIZED);
}

/// The Content-Security-Policy a response carries, if any.
async fn csp(app: axum::Router, req: Request<Body>) -> Option<String> {
    let resp = app.oneshot(req).await.unwrap();
    resp.headers()
        .get("content-security-policy")
        .map(|v| v.to_str().unwrap().to_owned())
}

/// One directive of a policy, e.g. `script-src` -> `'self'`.
fn directive<'a>(policy: &'a str, name: &str) -> Option<&'a str> {
    policy
        .split(';')
        .map(str::trim)
        .find_map(|d| d.strip_prefix(name)?.strip_prefix(' '))
}

#[tokio::test]
async fn the_page_runs_only_its_own_scripts() {
    let dir = TempDir::new().unwrap();
    // Any script in the origin can read the session token: an injected one
    // (a rendering flaw with a planted file name) must not run.
    let req = get("/").body(Body::empty()).unwrap();
    let policy = csp(app(&dir), req).await.expect("no CSP on the page");
    assert_eq!(directive(&policy, "script-src"), Some("'self'"), "{policy}");
    assert_eq!(
        directive(&policy, "default-src"),
        Some("'none'"),
        "{policy}"
    );
    assert_eq!(directive(&policy, "object-src"), Some("'none'"), "{policy}");
    assert_eq!(directive(&policy, "base-uri"), Some("'none'"), "{policy}");
}

/// Trusted Types: no string can reach an HTML sink (innerHTML and the like)
/// except through Svelte's own template policy, so a file name can never be
/// parsed as markup, even by a future rendering mistake.
#[tokio::test]
async fn html_sinks_accept_only_the_svelte_template_policy() {
    let dir = TempDir::new().unwrap();
    let req = get("/").body(Body::empty()).unwrap();
    let policy = csp(app(&dir), req).await.unwrap();
    assert_eq!(
        directive(&policy, "require-trusted-types-for"),
        Some("'script'"),
        "{policy}"
    );
    assert_eq!(
        directive(&policy, "trusted-types"),
        Some("svelte-trusted-html"),
        "{policy}"
    );
}

#[tokio::test]
async fn the_page_can_talk_only_to_its_own_server() {
    let dir = TempDir::new().unwrap();
    // A script that does run cannot send the token or a listing anywhere
    // else: fetch and the WebSocket are limited to this instance.
    let req = get("/").body(Body::empty()).unwrap();
    let policy = csp(app(&dir), req).await.unwrap();
    assert_eq!(
        directive(&policy, "connect-src"),
        Some(format!("'self' ws://127.0.0.1:{PORT} ws://localhost:{PORT}").as_str()),
        "{policy}"
    );
    assert_eq!(
        directive(&policy, "form-action"),
        Some("'none'"),
        "{policy}"
    );
}

#[tokio::test]
async fn the_page_cannot_be_framed() {
    let dir = TempDir::new().unwrap();
    let req = get("/").body(Body::empty()).unwrap();
    let policy = csp(app(&dir), req).await.unwrap();
    assert_eq!(
        directive(&policy, "frame-ancestors"),
        Some("'none'"),
        "{policy}"
    );
}

#[tokio::test]
async fn the_spa_fallback_carries_the_policy_too() {
    let dir = TempDir::new().unwrap();
    // Unknown paths answer with index.html: the same page, the same policy.
    let req = get("/some/client/route").body(Body::empty()).unwrap();
    let policy = csp(app(&dir), req).await.expect("no CSP on the fallback");
    assert_eq!(directive(&policy, "script-src"), Some("'self'"), "{policy}");
}

#[tokio::test]
async fn every_response_forbids_mime_sniffing() {
    let dir = TempDir::new().unwrap();
    let app = app(&dir);
    for uri in ["/", "/api/v1/config"] {
        // The API answer is a 401 here (no token): rejections count too.
        let req = get(uri).body(Body::empty()).unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(
            resp.headers()
                .get("x-content-type-options")
                .map(|v| v.to_str().unwrap()),
            Some("nosniff"),
            "{uri}"
        );
    }
}

#[test]
fn every_launch_gets_a_fresh_unguessable_token() {
    let a = dirsync::gui::server::new_token();
    let b = dirsync::gui::server::new_token();
    assert_eq!(a.len(), 32);
    assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a, b);
}

#[tokio::test]
async fn a_busy_port_falls_back_to_the_next_free_one() {
    // A second dirsync window must not die on the first one's port.
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();

    let listener = dirsync::gui::server::bind_free(port).await.unwrap();

    let got = listener.local_addr().unwrap().port();
    assert!(
        got > port && got <= port.saturating_add(20),
        "{port} -> {got}"
    );
}

/// A client that sends half a request must not keep the server alive after
/// shutdown: axum waits for every connection and sets no header-read
/// timeout, so the server, and its folder-registry claim, used to stay up
/// forever.
#[tokio::test]
async fn a_half_sent_request_cannot_block_shutdown() {
    use tokio::io::AsyncWriteExt;
    let dir = TempDir::new().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::watch::channel(false);
    let grace = std::time::Duration::from_millis(300);
    let server = tokio::spawn(dirsync::gui::server::serve_until_shutdown(
        listener,
        app(&dir),
        rx,
        grace,
    ));

    let mut stalled = tokio::net::TcpStream::connect(addr).await.unwrap();
    stalled.write_all(b"GET / HT").await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    tx.send_replace(true);

    let finished = tokio::time::timeout(grace * 10, server).await;
    assert!(finished.is_ok(), "the server is still up after shutdown");
    finished.unwrap().unwrap().unwrap();
    drop(stalled);
}

#[tokio::test]
async fn an_idle_server_shuts_down_at_once() {
    let dir = TempDir::new().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (tx, rx) = tokio::sync::watch::channel(false);
    let server = tokio::spawn(dirsync::gui::server::serve_until_shutdown(
        listener,
        app(&dir),
        rx,
        std::time::Duration::from_secs(30),
    ));
    tx.send_replace(true);
    let finished = tokio::time::timeout(std::time::Duration::from_secs(5), server).await;
    assert!(
        finished.is_ok(),
        "an idle server must not wait for the grace period"
    );
}

/// Closing the terminal that runs `dirsync --gui` (or losing the SSH session)
/// sends SIGHUP: it must start the orderly shutdown like Ctrl+C and SIGTERM
/// do, instead of killing the process mid-run.
#[cfg(unix)]
#[tokio::test]
async fn sighup_starts_the_orderly_shutdown() {
    let waiting = tokio::spawn(dirsync::gui::server::shutdown_signal());
    // Let the handlers register first: without one, SIGHUP would end the
    // whole test process.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let sent = std::process::Command::new("kill")
        .args(["-HUP", &std::process::id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());

    let done = tokio::time::timeout(std::time::Duration::from_secs(5), waiting).await;
    assert!(done.is_ok(), "SIGHUP did not end shutdown_signal");
}
