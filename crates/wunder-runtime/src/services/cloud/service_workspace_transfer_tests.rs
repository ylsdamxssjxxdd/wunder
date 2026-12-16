use super::*;
use crate::services::cloud::session::{
    CloudLogReportState, CloudSessionFile, InterlinkSessionConfig,
};
use axum::body::Body;
use axum::extract::RawQuery;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

#[derive(Debug, Clone, PartialEq, Eq)]
struct SeenRequest {
    route: String,
    query: String,
    authorization: String,
    device: String,
}

fn make_handler(
    route: &'static str,
    body: Vec<u8>,
    seen: Arc<Mutex<Vec<SeenRequest>>>,
) -> impl Fn(
    HeaderMap,
    RawQuery,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Response> + Send>>
       + Clone
       + Send
       + Sync
       + 'static {
    move |headers, RawQuery(query)| {
        let seen = seen.clone();
        let body = body.clone();
        Box::pin(async move {
            let query = query.unwrap_or_default();
            seen.lock().unwrap().push(SeenRequest {
                route: route.to_string(),
                query: query.clone(),
                authorization: headers
                    .get("authorization")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_string(),
                device: headers
                    .get("x-wunder-device-id")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_string(),
            });
            if query.contains("missing") {
                let mut response = Response::new(Body::from(
                    json!({"error": {"message": "missing file"}}).to_string(),
                ));
                *response.status_mut() = StatusCode::NOT_FOUND;
                return response;
            }
            if query.contains("cut") {
                let stream = futures::stream::unfold(0u8, |state| async move {
                    match state {
                        0 => Some((
                            Ok::<bytes::Bytes, std::io::Error>(bytes::Bytes::from_static(
                                b"partial",
                            )),
                            1,
                        )),
                        1 => {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            Some((Err(std::io::Error::other("cut")), 2))
                        }
                        _ => None,
                    }
                });
                return Response::new(Body::from_stream(stream));
            }
            Response::new(Body::from(body))
        })
    }
}

async fn spawn_workspace_server(
    download_body: Vec<u8>,
    archive_body: Vec<u8>,
) -> (String, Arc<Mutex<Vec<SeenRequest>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let router = Router::new()
        .route(
            "/wunder/workspace/download",
            get(make_handler("download", download_body, seen.clone())),
        )
        .route(
            "/wunder/workspace/archive",
            get(make_handler("archive", archive_body, seen.clone())),
        );
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind workspace server");
    let address = listener.local_addr().expect("workspace server address");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("http://{address}"), seen)
}

fn test_session(server: &str) -> CloudSessionFile {
    CloudSessionFile {
        server: server.to_string(),
        user_id: "u-transfer".to_string(),
        username: "tester".to_string(),
        scope: "local_desktop".to_string(),
        token: "test-token".to_string(),
        refresh_token: None,
        token_expires_at: None,
        device_id: "test-device".to_string(),
        device_name: "pc".to_string(),
        client: "desktop".to_string(),
        logged_in_at: 0.0,
        account: None,
        log_report: CloudLogReportState {
            enabled: false,
            level: "warn".to_string(),
            last_synced_seq: 0,
        },
        preferences_sync_enabled: false,
        interlink: InterlinkSessionConfig::default(),
    }
}

fn service_for(server: &str) -> (CloudService, tempfile::TempDir) {
    let home = tempfile::tempdir().expect("temp home");
    let cloud = CloudService::new();
    cloud.set_session_base_dir(home.path().to_path_buf());
    cloud.install_session(test_session(server));
    (cloud, home)
}

#[tokio::test]
async fn workspace_download_streams_large_payload_with_auth_and_never_overwrites() {
    let payload: Vec<u8> = (0..(400 * 1024)).map(|index| (index % 251) as u8).collect();
    let archive_payload = vec![b'z'; 300 * 1024];
    let (server, seen) = spawn_workspace_server(payload.clone(), archive_payload.clone()).await;
    let (cloud, _home) = service_for(&server);
    let dir = tempfile::tempdir().expect("download dir");
    let dest = dir.path().join("报告.txt");

    let bytes = cloud
        .cloud_workspace_download_to_file("docs/报告.txt", &dest)
        .await
        .expect("large download");
    assert_eq!(bytes as usize, payload.len());
    assert_eq!(std::fs::read(&dest).expect("saved bytes"), payload);
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].route, "download");
        assert_eq!(seen[0].query, "path=docs%2F%E6%8A%A5%E5%91%8A.txt");
        assert_eq!(seen[0].authorization, "Bearer test-token");
        assert_eq!(seen[0].device, "test-device");
    }

    let before = std::fs::read(&dest).expect("existing bytes");
    let error = cloud
        .cloud_workspace_download_to_file("docs/报告.txt", &dest)
        .await
        .expect_err("existing destination must be refused");
    assert!(error.to_string().contains("无法创建本地文件"), "{error}");
    assert_eq!(std::fs::read(&dest).expect("unchanged bytes"), before);

    let archive_dest = dir.path().join("workspace.zip");
    let bytes = cloud
        .cloud_workspace_archive_to_file("", &archive_dest)
        .await
        .expect("streaming archive");
    assert_eq!(bytes as usize, archive_payload.len());
    assert_eq!(
        std::fs::read(&archive_dest).expect("zip bytes"),
        archive_payload
    );
    let seen = seen.lock().unwrap();
    let last = seen.last().expect("archive request");
    assert_eq!(last.route, "archive");
    assert_eq!(last.query, "path=");
    assert_eq!(last.authorization, "Bearer test-token");
    assert_eq!(last.device, "test-device");
}

#[tokio::test]
async fn failed_or_interrupted_transfers_leave_no_partial_file() {
    let (server, _seen) = spawn_workspace_server(vec![b'x'; 64], vec![b'z'; 64]).await;
    let (cloud, _home) = service_for(&server);
    let dir = tempfile::tempdir().expect("download dir");

    let missing = dir.path().join("missing.txt");
    let error = cloud
        .cloud_workspace_download_to_file("missing.txt", &missing)
        .await
        .expect_err("missing response fails");
    assert!(
        error.to_string().contains("404") || error.to_string().contains("missing file"),
        "{error}"
    );
    assert!(!missing.exists());

    let cut = dir.path().join("cut.bin");
    let error = cloud
        .cloud_workspace_download_to_file("cut.bin", &cut)
        .await
        .expect_err("interrupted body fails");
    assert!(error.to_string().contains("中断"), "{error}");
    assert!(!cut.exists());
}

#[test]
fn workspace_transfer_paths_are_relative_and_cannot_escape_root() {
    assert!(validate_cloud_transfer_path("", false).is_err());
    assert_eq!(validate_cloud_transfer_path("", true).unwrap(), "");
    assert_eq!(validate_cloud_transfer_path(".", true).unwrap(), "");
    assert_eq!(
        validate_cloud_transfer_path("/notes/报告.txt", false).unwrap(),
        "notes/报告.txt"
    );
    assert_eq!(
        validate_cloud_transfer_path(r"notes\sub\a.md", false).unwrap(),
        "notes/sub/a.md"
    );
    for raw in ["..", "../secret", "notes/../../secret", r"notes\..\secret"] {
        assert!(
            validate_cloud_transfer_path(raw, true).is_err(),
            "{raw} must be rejected"
        );
    }
}
