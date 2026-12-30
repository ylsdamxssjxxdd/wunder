//! Chat document previews request `/wunder/workspace/content` with the full
//! public path the agent emitted, e.g.
//! `/workspaces/<user>/workspace/temp/report.md`. The cloud layout keeps the
//! agent workspace one `workspace` level below the public physical root, so
//! the content endpoint must map the public path through the public root
//! instead of re-joining the relative part onto the agent workspace (which
//! produced `workspace/workspace/...` and a 404 that rendered as
//! "该文件已被移除"). The download endpoint already mapped correctly; these
//! routes pin both.
#![cfg(feature = "sqlite-storage")]
use axum::{
    body::{to_bytes, Body},
    http::{header::AUTHORIZATION, Method, Request, StatusCode},
    Router,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tempfile::TempDir;
use tower::ServiceExt;
use wunder_server::{
    build_router,
    config::Config,
    config_store::ConfigStore,
    state::{AppState, AppStateInitOptions},
};

struct TestContext {
    state: Arc<AppState>,
    app: Router,
    username: String,
    _temp_dir: TempDir,
}

async fn build_context(username: &str) -> TestContext {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let mut config = Config::default();
    config.storage.backend = "sqlite".to_string();
    config.storage.data_root = temp_dir.path().join("data").to_string_lossy().to_string();
    config.workspace.root = temp_dir
        .path()
        .join("workspaces")
        .to_string_lossy()
        .to_string();

    let state = Arc::new(
        AppState::new_with_options(
            ConfigStore::new(temp_dir.path().join("wunder.yaml")),
            config,
            AppStateInitOptions::cli_default(),
        )
        .expect("create app state"),
    );
    state.workspace.set_flatten_agent_scope(true);
    state
        .user_store
        .create_user(
            username,
            Some(format!("{username}@example.test")),
            "password-123",
            Some("A"),
            None,
            vec!["user".to_string()],
            "active",
            false,
        )
        .expect("create user");

    let app = build_router(state.clone());
    TestContext {
        state,
        app,
        username: username.to_string(),
        _temp_dir: temp_dir,
    }
}

async fn send_request(
    app: &Router,
    method: Method,
    path: &str,
    token: Option<&str>,
    payload: Option<Value>,
) -> (StatusCode, Vec<u8>) {
    let (status, _headers, bytes) =
        send_request_with_headers(app, method, path, token, payload).await;
    (status, bytes)
}

async fn send_request_with_headers(
    app: &Router,
    method: Method,
    path: &str,
    token: Option<&str>,
    payload: Option<Value>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    let body = if let Some(json_body) = payload {
        builder = builder.header("content-type", "application/json");
        Body::from(json_body.to_string())
    } else {
        Body::empty()
    };
    let response = app
        .clone()
        .oneshot(builder.body(body).expect("build request"))
        .await
        .expect("send request");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read response body");
    (status, headers, bytes.to_vec())
}

async fn send_raw_request(
    app: &Router,
    method: Method,
    path: &str,
    token: Option<&str>,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body)).expect("build request"))
        .await
        .expect("send request");
    let status = response.status();
    let response_headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read response body");
    (status, response_headers, bytes.to_vec())
}

async fn login(context: &TestContext) -> String {
    login_as(&context.app, &context.username, "password-123").await
}

async fn login_as(app: &Router, username: &str, password: &str) -> String {
    let (status, bytes) = send_request(
        app,
        Method::POST,
        "/wunder/auth/login",
        None,
        Some(json!({
            "username": username,
            "password": password,
        })),
    )
    .await;
    let body: Value = serde_json::from_slice(&bytes).expect("login body");
    assert_eq!(status, StatusCode::OK, "login failed: {body}");
    body["data"]["access_token"]
        .as_str()
        .expect("access token")
        .to_string()
}

/// Seed the file the agent would have written inside its cloud workspace
/// (`<root>/<user>/workspace/temp/...`), which the sandbox sees as
/// `/workspaces/<user>/workspace/temp/...`.
fn seed_agent_workspace_file(context: &TestContext, relative: &str, content: &str) {
    // Run the one-off cloud flatten migration before seeding: it merges files
    // from the user root into `<user>/workspace`, which would otherwise relocate
    // the fixture on the first request and make every case look like a 404.
    let _ = context.state.workspace.ensure_user_root(&context.username);
    let scoped = context
        .state
        .workspace
        .scoped_user_id(&context.username, Some("any-agent"));
    let root = context.state.workspace.workspace_root(&scoped);
    let target = root.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
    std::fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
    std::fs::write(&target, content).expect("write fixture");
}

#[tokio::test]
async fn content_endpoint_resolves_public_workspace_path_with_workspace_segment() {
    let context = build_context("doc_preview_user").await;
    let token = login(&context).await;
    seed_agent_workspace_file(
        &context,
        "temp/edit_tool_test_2026.md",
        "# 测试文件\n正文内容\n",
    );

    let path = format!(
        "/wunder/workspace/content?path=/workspaces/{}/workspace/temp/edit_tool_test_2026.md&include_content=true",
        context.username
    );
    let (status, bytes) = send_request(&context.app, Method::GET, &path, Some(&token), None).await;
    let body: Value = serde_json::from_slice(&bytes).expect("content body");
    assert_eq!(
        status,
        StatusCode::OK,
        "public workspace path failed: {body}"
    );
    assert_eq!(body["content"], "# 测试文件\n正文内容\n");
    assert_eq!(body["path"], "temp/edit_tool_test_2026.md");
}

#[tokio::test]
async fn content_endpoint_keeps_bare_relative_paths_working() {
    let context = build_context("doc_preview_bare").await;
    let token = login(&context).await;
    seed_agent_workspace_file(&context, "notes/plain.md", "plain content\n");

    let (status, bytes) = send_request(
        &context.app,
        Method::GET,
        "/wunder/workspace/content?path=notes/plain.md&include_content=true",
        Some(&token),
        None,
    )
    .await;
    let body: Value = serde_json::from_slice(&bytes).expect("content body");
    assert_eq!(status, StatusCode::OK, "bare relative path failed: {body}");
    assert_eq!(body["content"], "plain content\n");
}

#[tokio::test]
async fn download_endpoint_resolves_public_workspace_path_with_workspace_segment() {
    let context = build_context("doc_download_user").await;
    let token = login(&context).await;
    seed_agent_workspace_file(&context, "temp/result.md", "download me\n");

    let path = format!(
        "/wunder/workspace/download?path=/workspaces/{}/workspace/temp/result.md",
        context.username
    );
    let (status, bytes) = send_request(&context.app, Method::GET, &path, Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "download failed");
    assert_eq!(bytes, b"download me\n");
}

/// Chat markdown may cite a bare relative path such as
/// `![](temp/test_cmd/pic.png)`. The cloud frontend turns it into a public path
/// that omits the flat layout's `workspace` level, and older messages may still
/// carry a stale `__c__N` scope. Both must resolve to the agent workspace file
/// instead of a 404 that renders as "该文件已被移除".
#[tokio::test]
async fn download_endpoint_resolves_public_path_without_workspace_segment() {
    let context = build_context("doc_download_bare_public").await;
    let token = login(&context).await;
    seed_agent_workspace_file(&context, "temp/测试图.png", "png-bytes\n");

    let path = format!(
        "/wunder/workspace/download?path=/workspaces/{}/temp/%E6%B5%8B%E8%AF%95%E5%9B%BE.png",
        context.username
    );
    let (status, bytes) = send_request(&context.app, Method::GET, &path, Some(&token), None).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "missing workspace segment 404: {bytes:?}"
    );
    assert_eq!(bytes, b"png-bytes\n");
}

#[tokio::test]
async fn download_endpoint_resolves_stale_container_scoped_public_path() {
    let context = build_context("doc_download_scoped_public").await;
    let token = login(&context).await;
    seed_agent_workspace_file(&context, "temp/stale.png", "png-bytes\n");

    let path = format!(
        "/wunder/workspace/download?path=/workspaces/{}__c__1/temp/stale.png",
        context.username
    );
    let (status, bytes) = send_request(&context.app, Method::GET, &path, Some(&token), None).await;
    assert_eq!(status, StatusCode::OK, "stale scoped path 404: {bytes:?}");
    assert_eq!(bytes, b"png-bytes\n");
}

#[tokio::test]
async fn content_endpoint_resolves_public_path_without_workspace_segment() {
    let context = build_context("doc_content_bare_public").await;
    let token = login(&context).await;
    seed_agent_workspace_file(&context, "temp/plain.md", "plain content\n");

    let path = format!(
        "/wunder/workspace/content?path=/workspaces/{}/temp/plain.md&include_content=true",
        context.username
    );
    let (status, bytes) = send_request(&context.app, Method::GET, &path, Some(&token), None).await;
    let body: Value = serde_json::from_slice(&bytes).expect("content body");
    assert_eq!(
        status,
        StatusCode::OK,
        "missing workspace segment 404: {body}"
    );
    assert_eq!(body["content"], "plain content\n");
}

#[tokio::test]
async fn cross_user_workspace_paths_return_forbidden_instead_of_auth_required() {
    let context = build_context("doc_owner_user").await;
    let other_username = "doc_intruder_user";
    context
        .state
        .user_store
        .create_user(
            other_username,
            Some(format!("{other_username}@example.test")),
            "password-123",
            Some("A"),
            None,
            vec!["user".to_string()],
            "active",
            false,
        )
        .expect("create other user");
    seed_agent_workspace_file(&context, "temp/secret.png", "secret-bytes\n");

    let other_token = login_as(&context.app, other_username, "password-123").await;
    let public_path = format!("/workspaces/{}/workspace/temp/secret.png", context.username);
    for endpoint in ["download", "content"] {
        let suffix = if endpoint == "content" {
            "&include_content=true"
        } else {
            ""
        };
        let path = format!("/wunder/workspace/{endpoint}?path={public_path}{suffix}");
        let (status, bytes) =
            send_request(&context.app, Method::GET, &path, Some(&other_token), None).await;
        let body: Value = serde_json::from_slice(&bytes).expect("error body");
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{endpoint} cross-user access must be forbidden: {body}"
        );
        assert_ne!(
            body["error"]["code"],
            json!("AUTH_REQUIRED"),
            "{endpoint} must not report a valid session as unauthenticated: {body}"
        );
        assert_eq!(body["error"]["code"], json!("FORBIDDEN"));
    }

    // No credential at all is still a genuine authentication failure.
    let path = format!("/wunder/workspace/download?path={public_path}");
    let (status, bytes) = send_request(&context.app, Method::GET, &path, None, None).await;
    let body: Value = serde_json::from_slice(&bytes).expect("error body");
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["error"]["code"], json!("AUTH_REQUIRED"));
}

#[tokio::test]
async fn raw_upload_streams_file_and_ticket_download_supports_range() {
    let context = build_context("raw_upload_user").await;
    let token = login(&context).await;
    let content = b"hello workspace streaming upload\n";

    let (status, _headers, bytes) = send_raw_request(
        &context.app,
        Method::PUT,
        "/wunder/workspace/upload?path=temp&name=hello.txt",
        Some(&token),
        &[("content-type", "application/octet-stream")],
        content.to_vec(),
    )
    .await;
    let body: Value = serde_json::from_slice(&bytes).expect("upload body");
    assert_eq!(status, StatusCode::OK, "raw upload failed: {body}");
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["files"], json!(["temp/hello.txt"]));

    // Exchange the authenticated session for a short-lived file ticket.
    let (status, _headers, bytes) = send_request_with_headers(
        &context.app,
        Method::POST,
        "/wunder/workspace/download/ticket",
        Some(&token),
        Some(json!({ "path": "temp/hello.txt", "archive": false })),
    )
    .await;
    let ticket: Value = serde_json::from_slice(&bytes).expect("ticket body");
    assert_eq!(status, StatusCode::OK, "ticket failed: {ticket}");
    assert_eq!(ticket["filename"], json!("hello.txt"));
    assert!(ticket["expires_in"].as_u64().unwrap_or(0) > 0);
    let download_token = ticket["token"]
        .as_str()
        .expect("download token")
        .to_string();

    // Native browser download: no Authorization header, full response headers.
    let download_path = format!(
        "/wunder/workspace/download?download_token={}",
        urlencoding(&download_token)
    );
    let (status, headers, bytes) =
        send_request_with_headers(&context.app, Method::GET, &download_path, None, None).await;
    assert_eq!(status, StatusCode::OK, "ticket download failed");
    assert_eq!(bytes, content);
    assert_eq!(
        headers.get("accept-ranges").and_then(|v| v.to_str().ok()),
        Some("bytes")
    );
    assert_eq!(
        headers.get("content-length").and_then(|v| v.to_str().ok()),
        Some(content.len().to_string().as_str())
    );

    // Range request powers resumable/partial browser downloads.
    let (status, headers, bytes) = send_raw_request(
        &context.app,
        Method::GET,
        &download_path,
        None,
        &[("range", "bytes=0-4")],
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT, "range download failed");
    assert_eq!(bytes, b"hello");
    assert_eq!(
        headers.get("content-range").and_then(|v| v.to_str().ok()),
        Some(format!("bytes 0-4/{}", content.len()).as_str())
    );
    assert_eq!(
        headers.get("content-length").and_then(|v| v.to_str().ok()),
        Some("5")
    );

    // Unsatisfiable range is a clean 416 with the total size.
    let (status, headers, _bytes) = send_raw_request(
        &context.app,
        Method::GET,
        &download_path,
        None,
        &[("range", "bytes=999-1000")],
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(
        headers.get("content-range").and_then(|v| v.to_str().ok()),
        Some(format!("bytes */{}", content.len()).as_str())
    );

    // Invalid token is rejected without leaking the file.
    let (status, _headers, _bytes) = send_request_with_headers(
        &context.app,
        Method::GET,
        "/wunder/workspace/download?download_token=not-a-real-token",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Archive tickets are scoped to the archive endpoint and cannot download files.
    let (status, _headers, bytes) = send_request_with_headers(
        &context.app,
        Method::POST,
        "/wunder/workspace/download/ticket",
        Some(&token),
        Some(json!({ "path": "temp", "archive": true })),
    )
    .await;
    let archive_ticket: Value = serde_json::from_slice(&bytes).expect("archive ticket body");
    assert_eq!(
        status,
        StatusCode::OK,
        "archive ticket failed: {archive_ticket}"
    );
    let archive_token = archive_ticket["token"]
        .as_str()
        .expect("archive token")
        .to_string();
    let (status, _headers, _bytes) = send_request_with_headers(
        &context.app,
        Method::GET,
        &format!(
            "/wunder/workspace/download?download_token={}",
            urlencoding(&archive_token)
        ),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, headers, bytes) = send_request_with_headers(
        &context.app,
        Method::GET,
        &format!(
            "/wunder/workspace/archive?download_token={}",
            urlencoding(&archive_token)
        ),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "archive download failed");
    assert!(bytes.starts_with(b"PK"), "archive is not a zip: {bytes:?}");
    assert_eq!(
        headers.get("accept-ranges").and_then(|v| v.to_str().ok()),
        Some("none")
    );
    assert!(headers.get("content-length").is_some());
}

#[tokio::test]
async fn raw_upload_enforces_auth_and_declared_size_limit() {
    let context = build_context("raw_upload_guard_user").await;
    let token = login(&context).await;

    let (status, _headers, _bytes) = send_raw_request(
        &context.app,
        Method::PUT,
        "/wunder/workspace/upload?path=&name=noauth.txt",
        None,
        &[("content-type", "application/octet-stream")],
        b"denied".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The former 1 GiB declaration passes the early size guard. The synthetic
    // short body then fails the declared-length integrity check instead.
    let (status, _headers, _bytes) = send_raw_request(
        &context.app,
        Method::PUT,
        "/wunder/workspace/upload?path=&name=former-limit.bin",
        Some(&token),
        &[
            ("content-type", "application/octet-stream"),
            ("content-length", "1073741825"),
        ],
        b"short".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Declared Content-Length beyond 4 GiB is rejected before reading the body.
    let (status, _headers, _bytes) = send_raw_request(
        &context.app,
        Method::PUT,
        "/wunder/workspace/upload?path=&name=too-big.bin",
        Some(&token),
        &[
            ("content-type", "application/octet-stream"),
            ("content-length", "4294967297"),
        ],
        b"x".to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

fn urlencoding(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}
