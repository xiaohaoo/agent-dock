use super::*;
use crate::{
    application::{
        s3_probe_service::{S3ProbePrepared, S3ProbeService},
        sync_target_service::SyncTargetService,
    },
    domain::{credential::*, remote_index::RemoteIndex, s3_probe::*, sync_target::*},
    sync::s3::{S3Connection, S3Transport},
};
use axum::{
    body::Body,
    http::{HeaderMap, Request, Response, StatusCode},
};
use std::{collections::VecDeque, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

mod snapshot;
mod sync_preview;
mod upload;

struct Reply {
    status: u16,
    body: Vec<u8>,
    header_list: Vec<(&'static str, &'static str)>,
    streaming: bool,
    hang: bool,
}
impl Reply {
    fn new(status: u16, body: &[u8]) -> Self {
        Self {
            status,
            body: body.to_vec(),
            header_list: Vec::new(),
            streaming: false,
            hang: false,
        }
    }
    fn index(body: &[u8]) -> Self {
        Self {
            header_list: vec![("etag", "\"fixture-etag\"")],
            ..Self::new(200, body)
        }
    }
}
struct Received {
    method: String,
    uri: String,
    header_map: HeaderMap,
    body: Vec<u8>,
}
struct HttpFixture {
    address: std::net::SocketAddr,
    reply_list: Arc<Mutex<VecDeque<Reply>>>,
    request_list: Arc<Mutex<Vec<Received>>>,
    received: Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
}
impl HttpFixture {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let reply_list = Arc::new(Mutex::new(VecDeque::<Reply>::new()));
        let request_list = Arc::new(Mutex::new(Vec::new()));
        let received = Arc::new(tokio::sync::Notify::new());
        let (replies, requests, notify) =
            (reply_list.clone(), request_list.clone(), received.clone());
        let app = axum::Router::new().fallback(move |request: Request<Body>| {
            let (replies, requests, notify) = (replies.clone(), requests.clone(), notify.clone());
            async move {
                let (part, body) = request.into_parts();
                let body = axum::body::to_bytes(body, 64 * 1024 * 1024).await.unwrap();
                requests.lock().unwrap().push(Received {
                    method: part.method.to_string(),
                    uri: part.uri.to_string(),
                    header_map: part.headers,
                    body: body.to_vec(),
                });
                let reply = replies.lock().unwrap().pop_front();
                notify.notify_one();
                let Some(reply) = reply else {
                    return Response::builder()
                        .status(StatusCode::INTERNAL_SERVER_ERROR)
                        .body(Body::empty())
                        .unwrap();
                };
                let mut builder = Response::builder().status(reply.status);
                for (name, value) in reply.header_list {
                    builder = builder.header(name, value);
                }
                let body = if reply.streaming || reply.hang {
                    use futures_util::StreamExt;
                    let first =
                        futures_util::stream::once(async { Ok::<_, std::io::Error>(reply.body) });
                    let tail = if reply.hang {
                        futures_util::stream::pending().boxed()
                    } else {
                        futures_util::stream::empty().boxed()
                    };
                    Body::from_stream(first.chain(tail))
                } else {
                    Body::from(reply.body)
                };
                builder.body(body).unwrap()
            }
        });
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            address,
            reply_list,
            request_list,
            received,
            task,
        }
    }
    fn enqueue(&self, reply: Reply) {
        self.reply_list.lock().unwrap().push_back(reply);
    }
    fn config(&self, path_style: bool, prefix: &str) -> SyncTargetConfig {
        SyncTargetConfig::S3 {
            endpoint_url: format!("https://s3.example.test:{}/", self.address.port()),
            region: "us-east-1".into(),
            bucket: "fixture-bucket".into(),
            prefix: prefix.into(),
            access_key_id: "fixture-access-id".into(),
            force_path_style: path_style,
        }
    }
    fn connection(&self, path_style: bool, prefix: &str, token: bool) -> S3Connection {
        S3Connection::new(
            &self.config(path_style, prefix),
            SecretValue::new(b"fixture-signing-secret".to_vec()),
            token.then(|| SecretValue::new(b"fixture-session-token".to_vec())),
        )
        .unwrap()
    }
    fn transport(&self) -> Arc<S3Transport> {
        S3Transport::for_http_test(self.address, Duration::from_secs(3))
    }
}
impl Drop for HttpFixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}
fn index() -> RemoteIndex {
    RemoteIndex {
        format: "ADIX/1".into(),
        revision: 1,
        publication_id: Uuid::new_v4(),
        snapshot_id: Uuid::new_v4(),
        manifest_sha256: "a".repeat(64),
        archive_sha256: "b".repeat(64),
        archive_size: 321,
        published_at: 1_700_000_000_000,
        previous_index_sha256: None,
    }
}

#[test]
fn s3_official_sdk_signs_path_and_virtual_host_requests_with_session_token() {
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let index = index();
        for path_style in [true, false] {
            fixture.enqueue(Reply::index(&index.encode().unwrap()));
            let report = fixture
                .transport()
                .read_index(
                    &fixture.connection(path_style, "dock/中文 空间", true),
                    &CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(report.status_code, 200);
            assert_eq!(report.head.unwrap().index, index);
        }
        let request_list = fixture.request_list.lock().unwrap();
        assert_eq!(request_list.len(), 2);
        for (position, request) in request_list.iter().enumerate() {
            assert_eq!(request.method, "GET");
            assert!(request.body.is_empty());
            assert!(request.uri.ends_with(
                "dock/%E4%B8%AD%E6%96%87%20%E7%A9%BA%E9%97%B4/agent-dock.index.json?x-id=GetObject"
            ));
            assert_eq!(request.uri.starts_with("/fixture-bucket/"), position == 0);
            let host = request.header_map["host"].to_str().unwrap();
            assert_eq!(host.starts_with("fixture-bucket."), position == 1);
            let auth = request.header_map["authorization"].to_str().unwrap();
            assert!(auth.starts_with("AWS4-HMAC-SHA256 Credential=fixture-access-id/"));
            assert!(auth.contains("/us-east-1/s3/aws4_request"));
            assert!(auth.contains("x-amz-security-token"));
            assert!(auth.contains("Signature="));
            assert!(!auth.contains("fixture-signing-secret"));
            assert_eq!(
                request.header_map["x-amz-security-token"],
                "fixture-session-token"
            );
        }
    });
}

#[test]
fn s3_only_explicit_404_no_such_key_means_index_absent_and_never_retries() {
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        fixture.enqueue(Reply::new(
            404,
            b"<Error><Code>NoSuchKey</Code><Message>missing</Message></Error>",
        ));
        let report = fixture
            .transport()
            .read_index(
                &fixture.connection(true, "", false),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(report.head.is_none());
        assert_eq!(report.status_code, 404);
        for (status, code) in [
            (404, "NoSuchBucket"),
            (404, "NotFound"),
            (403, "NoSuchKey"),
            (503, "SlowDown"),
            (301, "PermanentRedirect"),
        ] {
            fixture.enqueue(Reply { header_list: vec![("location", "https://other.example.test/")], ..Reply::new(status, format!("<Error><Code>{code}</Code><Message>fixture-signing-secret</Message></Error>").as_bytes()) });
            let error = fixture
                .transport()
                .read_index(
                    &fixture.connection(true, "", false),
                    &CancellationToken::new(),
                )
                .await
                .err()
                .unwrap();
            assert_eq!(error.response_status, Some(status));
            assert!(!error.error.message.contains("fixture-signing-secret"));
            assert_eq!(
                matches!(error.error.code, ErrorCode::PermissionDenied),
                status == 403
            );
        }
        assert_eq!(fixture.request_list.lock().unwrap().len(), 6);
    });
}

#[test]
fn s3_rejects_untrusted_xml_compression_etags_and_invalid_index() {
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let valid = index().encode().unwrap();
        let mut weak = Reply::index(&valid);
        weak.header_list = vec![("etag", "W/\"weak\"")];
        let mut duplicate = Reply::index(&valid);
        duplicate.header_list.push(("etag", "\"other\""));
        let mut compressed = Reply::index(&valid);
        compressed.header_list.push(("content-encoding", "gzip"));
        let dtd = Reply::new(404, b"<!DOCTYPE Error [<!ENTITY secret SYSTEM 'file:///secret'>]><Error><Code>NoSuchKey</Code></Error>");
        let mut unknown: serde_json::Value = serde_json::from_slice(&valid).unwrap();
        unknown["extra"] = "untrusted".into();
        let duplicate_json = String::from_utf8(valid.clone()).unwrap().replacen(
            "\"format\":\"ADIX/1\"",
            "\"format\":\"ADIX/1\",\"format\":\"ADIX/1\"",
            1,
        );
        for reply in [
            weak,
            duplicate,
            compressed,
            dtd,
            Reply::new(200, &valid),
            Reply::index(b"not JSON"),
            Reply::index(&serde_json::to_vec(&unknown).unwrap()),
            Reply::index(duplicate_json.as_bytes()),
        ] {
            fixture.enqueue(reply);
            assert!(
                fixture
                    .transport()
                    .read_index(
                        &fixture.connection(true, "dock", false),
                        &CancellationToken::new()
                    )
                    .await
                    .is_err()
            );
        }
        assert_eq!(fixture.request_list.lock().unwrap().len(), 8);
    });
}

#[test]
fn s3_limits_declared_and_streamed_bodies_and_cancels_pending_body() {
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        for streaming in [false, true] {
            fixture.enqueue(Reply {
                streaming,
                ..Reply::index(&vec![b'x'; 1024 * 1024 + 1])
            });
            assert!(matches!(
                fixture
                    .transport()
                    .read_index(
                        &fixture.connection(true, "", false),
                        &CancellationToken::new()
                    )
                    .await
                    .err()
                    .unwrap()
                    .error
                    .code,
                ErrorCode::BodyTooLarge
            ));
        }
        // 清掉前两次请求留下的通知，确保取消发生在新请求确实抵达服务后。
        fixture.received.notified().await;
        fixture.enqueue(Reply {
            hang: true,
            ..Reply::index(b"{")
        });
        let cancel = CancellationToken::new();
        let transport = fixture.transport();
        let connection = fixture.connection(true, "", false);
        let read = transport.read_index(&connection, &cancel);
        let cancelling = async {
            fixture.received.notified().await;
            cancel.cancel();
        };
        let (result, ()) = tokio::join!(read, cancelling);
        assert!(matches!(
            result.err().unwrap().error.code,
            ErrorCode::Cancelled
        ));
        fixture.enqueue(Reply {
            hang: true,
            ..Reply::index(b"{")
        });
        let transport = S3Transport::for_http_test(fixture.address, Duration::from_millis(150));
        assert!(matches!(
            transport
                .read_index(&connection, &CancellationToken::new())
                .await
                .err()
                .unwrap()
                .error
                .code,
            ErrorCode::UpstreamTimeout
        ));
    });
}

fn create_target(
    database: &Database,
    store: &dyn CredentialStore,
    fixture: &HttpFixture,
    secret: &[u8],
) -> SyncTargetView {
    let target = SyncTargetService::save(
        database,
        &SyncTargetWriteRequest {
            operation_id: Uuid::new_v4(),
            target_id: Uuid::new_v4(),
            expected_revision: 0,
            name: "S3 隔离 HTTP 夹具".into(),
            config: fixture.config(true, "dock"),
            confirm: true,
        },
    )
    .unwrap();
    let input = CredentialInputStore::default();
    let handle = input
        .prepare_sync(SyncCredentialInputRequest {
            target_id: target.target_id,
            expected_revision: target.revision,
            slot: "secret_access_key".into(),
        })
        .unwrap();
    input.upload(handle, secret).unwrap();
    let saved = SyncTargetService::update_credential(
        database,
        store,
        &input,
        SyncCredentialUpdateRequest {
            operation_id: Uuid::new_v4(),
            target_id: target.target_id,
            expected_revision: target.revision,
            change_list: vec![CredentialEdit::Set {
                slot: "secret_access_key".into(),
                kind: CredentialKind::ApiKey,
                input_handle: handle,
            }],
            confirm: true,
        },
    )
    .unwrap();
    let target = SyncTargetService::list(database)
        .unwrap()
        .into_iter()
        .find(|item| item.target_id == saved.target_id)
        .unwrap();
    target
}

fn prepare_target(
    database: &Database,
    store: &dyn CredentialStore,
    fixture: &HttpFixture,
    secret: &[u8],
) -> (SyncTargetView, S3ProbeRequest, S3Connection) {
    let target = create_target(database, store, fixture, secret);
    let request = S3ProbeRequest {
        operation_id: Uuid::new_v4(),
        target_id: target.target_id,
        expected_revision: target.revision,
        confirm: true,
    };
    let S3ProbePrepared::Ready(connection) =
        S3ProbeService::prepare(database, store, &request).unwrap()
    else {
        panic!("应准备新操作")
    };
    (target, request, connection)
}

#[test]
fn s3_probe_persists_summary_locks_target_and_replays_without_network() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let store = Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new())));
        let fixture = HttpFixture::start().await;
        let (target, request, connection) = prepare_target(
            &database,
            store.as_ref(),
            &fixture,
            b"fixture-signing-secret",
        );
        assert!(
            SyncTargetService::save(
                &database,
                &SyncTargetWriteRequest {
                    operation_id: Uuid::new_v4(),
                    target_id: target.target_id,
                    expected_revision: target.revision,
                    name: "busy".into(),
                    config: target.config,
                    confirm: true
                }
            )
            .is_err()
        );
        assert!(
            SyncTargetService::delete(
                &database,
                store.as_ref(),
                &SyncTargetDeleteRequest {
                    operation_id: Uuid::new_v4(),
                    target_id: target.target_id,
                    expected_revision: target.revision,
                    confirm: true
                }
            )
            .is_err()
        );
        let index = index();
        fixture.enqueue(Reply::index(&index.encode().unwrap()));
        let outcome = S3ProbeService::run(
            database.clone(),
            store.clone(),
            fixture.transport(),
            request.clone(),
            connection,
        )
        .await
        .unwrap();
        assert!(matches!(outcome.status, S3ProbeStatus::IndexAvailable));
        assert_eq!(outcome.index_revision, Some(1));
        assert_eq!(outcome.index_sha256, Some(index.sha256().unwrap()));
        assert!(matches!(
            S3ProbeService::prepare(&database, store.as_ref(), &request).unwrap(),
            S3ProbePrepared::Replay(_)
        ));
        let mut changed = request.clone();
        changed.confirm = false;
        assert!(S3ProbeService::prepare(&database, store.as_ref(), &changed).is_err());
        let saved = SyncTargetService::list(&database).unwrap().remove(0);
        assert!(saved.last_probe.is_none());
        assert!(matches!(
            saved.last_s3_probe.unwrap().status,
            S3ProbeStatus::IndexAvailable
        ));
        let connection = database.connection.lock().unwrap();
        let cursor: String = connection
            .query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1",
                [request.operation_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!cursor.contains("fixture-signing-secret"));
        assert!(!cursor.contains("fixture-etag"));
        assert!(!cursor.contains("archive_sha256"));
        assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
    });
}

#[test]
fn s3_probe_rejects_managed_secret_in_remote_index_before_persisting_success() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let store = Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new())));
        let fixture = HttpFixture::start().await;
        let (_, request, connection) = prepare_target(
            &database,
            store.as_ref(),
            &fixture,
            "a".repeat(64).as_bytes(),
        );
        fixture.enqueue(Reply::index(&index().encode().unwrap()));
        assert!(
            S3ProbeService::run(
                database.clone(),
                store.clone(),
                fixture.transport(),
                request.clone(),
                connection
            )
            .await
            .is_err()
        );
        let outcome = SyncTargetService::list(&database)
            .unwrap()
            .remove(0)
            .last_s3_probe
            .unwrap();
        assert!(matches!(outcome.status, S3ProbeStatus::Failed));
        assert_eq!(outcome.response_status, Some(200));
        assert!(outcome.index_sha256.is_none());
        let cursor: String = database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1",
                [request.operation_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!cursor.contains(&"a".repeat(64)));
    });
}

#[test]
fn s3_probe_cancellation_wins_final_transaction_and_interrupted_probe_is_not_reissued() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let store = Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new())));
        let fixture = HttpFixture::start().await;
        let (_, request, connection) = prepare_target(
            &database,
            store.as_ref(),
            &fixture,
            b"fixture-signing-secret",
        );
        fixture.enqueue(Reply {
            hang: true,
            ..Reply::index(b"{")
        });
        let running = S3ProbeService::run(
            database.clone(),
            store.clone(),
            fixture.transport(),
            request.clone(),
            connection,
        );
        let cancelling = async {
            fixture.received.notified().await;
            database
                .request_operation_cancel(request.operation_id)
                .unwrap();
        };
        let (outcome, ()) = tokio::join!(running, cancelling);
        assert!(matches!(outcome.err().unwrap().code, ErrorCode::Cancelled));
        assert!(matches!(
            SyncTargetService::list(&database)
                .unwrap()
                .remove(0)
                .last_s3_probe
                .unwrap()
                .status,
            S3ProbeStatus::Cancelled
        ));
        let mut next = request.clone();
        next.operation_id = Uuid::new_v4();
        let _ = S3ProbeService::prepare(&database, store.as_ref(), &next).unwrap();
        database.s3_probe_start(next.operation_id).unwrap();
        database
            .request_operation_cancel(next.operation_id)
            .unwrap();
        let result = database
            .s3_probe_finish(
                &next,
                Ok(S3ProbeSummary {
                    response_status: 200,
                    index_revision: Some(1),
                    index_sha256: Some("a".repeat(64)),
                }),
                1,
            )
            .unwrap();
        assert!(matches!(result.err().unwrap().code, ErrorCode::Cancelled));
        next.operation_id = Uuid::new_v4();
        let _ = S3ProbeService::prepare(&database, store.as_ref(), &next).unwrap();
        assert_eq!(database.recover_s3_probes().unwrap(), 1);
        assert_eq!(database.recover_s3_probes().unwrap(), 0);
        assert!(S3ProbeService::prepare(&database, store.as_ref(), &next).is_err());
        assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
    });
}

#[test]
fn s3_probe_failed_receipt_retains_operation_until_startup_classifies_interruption() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let store = Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new())));
        let fixture = HttpFixture::start().await;
        let (_, request, connection) = prepare_target(
            &database,
            store.as_ref(),
            &fixture,
            b"fixture-signing-secret",
        );
        database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER fail_s3_receipt BEFORE UPDATE OF completed_at ON operations WHEN json_extract(NEW.cursor_json,'$.action')='s3_probe' BEGIN SELECT RAISE(FAIL,'isolated receipt failure'); END;").unwrap();
        fixture.enqueue(Reply::index(&index().encode().unwrap()));
        assert!(
            S3ProbeService::run(
                database.clone(),
                store.clone(),
                fixture.transport(),
                request.clone(),
                connection
            )
            .await
            .is_err()
        );
        let status: String = database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT status FROM operations WHERE operation_id=?1",
                [request.operation_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, "running");
        database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_s3_receipt")
            .unwrap();
        assert_eq!(database.recover_s3_probes().unwrap(), 1);
        assert!(matches!(
            SyncTargetService::list(&database)
                .unwrap()
                .remove(0)
                .last_s3_probe
                .unwrap()
                .status,
            S3ProbeStatus::Interrupted
        ));
        assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
    });
}

#[test]
fn s3_probe_records_403_as_failure_and_404_no_such_key_as_absent() {
    tauri::async_runtime::block_on(async {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let store = Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new())));
        let fixture = HttpFixture::start().await;
        let (_, request, connection) = prepare_target(
            &database,
            store.as_ref(),
            &fixture,
            b"fixture-signing-secret",
        );
        fixture.enqueue(Reply::new(
            403,
            b"<Error><Code>AccessDenied</Code><Message>fixture-signing-secret</Message></Error>",
        ));
        let error = S3ProbeService::run(
            database.clone(),
            store.clone(),
            fixture.transport(),
            request.clone(),
            connection,
        )
        .await
        .err()
        .unwrap();
        assert!(matches!(error.code, ErrorCode::PermissionDenied));
        let outcome = SyncTargetService::list(&database)
            .unwrap()
            .remove(0)
            .last_s3_probe
            .unwrap();
        assert!(matches!(outcome.status, S3ProbeStatus::Failed));
        assert_eq!(outcome.response_status, Some(403));
        assert!(matches!(
            S3ProbeService::prepare(&database, store.as_ref(), &request)
                .err()
                .unwrap()
                .code,
            ErrorCode::PermissionDenied
        ));
        let mut next = request.clone();
        next.operation_id = Uuid::new_v4();
        let S3ProbePrepared::Ready(connection) =
            S3ProbeService::prepare(&database, store.as_ref(), &next).unwrap()
        else {
            panic!("应准备新检查")
        };
        fixture.enqueue(Reply::new(404, b"<Error><Code>NoSuchKey</Code></Error>"));
        let outcome = S3ProbeService::run(
            database.clone(),
            store,
            fixture.transport(),
            next,
            connection,
        )
        .await
        .unwrap();
        assert!(matches!(outcome.status, S3ProbeStatus::IndexAbsent));
        assert_eq!(outcome.response_status, Some(404));
        assert!(outcome.index_sha256.is_none());
        assert_eq!(fixture.request_list.lock().unwrap().len(), 2);
        let count: u64 = database.connection.lock().unwrap().query_row("SELECT count(*) FROM operations WHERE instr(cursor_json,'fixture-signing-secret')>0", [], |row| row.get(0)).unwrap();
        assert_eq!(count, 0);
    });
}

#[test]
fn s3_probe_checks_remote_etag_and_computed_summary_against_managed_secrets() {
    tauri::async_runtime::block_on(async {
        for is_summary_secret in [false, true] {
            let root = TestRoot::new();
            let database = Arc::new(Database::open(&root.paths).unwrap());
            let store = Arc::new(MemoryCredentialStore(Mutex::new(HashMap::new())));
            let fixture = HttpFixture::start().await;
            let index = index();
            let secret = if is_summary_secret {
                index.sha256().unwrap()
            } else {
                "fixture-etag".into()
            };
            let (_, request, connection) =
                prepare_target(&database, store.as_ref(), &fixture, secret.as_bytes());
            fixture.enqueue(Reply::index(&index.encode().unwrap()));
            assert!(
                S3ProbeService::run(
                    database.clone(),
                    store,
                    fixture.transport(),
                    request.clone(),
                    connection
                )
                .await
                .is_err()
            );
            let outcome = SyncTargetService::list(&database)
                .unwrap()
                .remove(0)
                .last_s3_probe
                .unwrap();
            assert!(matches!(outcome.status, S3ProbeStatus::Failed));
            assert!(outcome.index_sha256.is_none());
            let cursor: String = database
                .connection
                .lock()
                .unwrap()
                .query_row(
                    "SELECT cursor_json FROM operations WHERE operation_id=?1",
                    [request.operation_id.to_string()],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(!cursor.contains(&secret));
        }
    });
}

#[test]
fn s3_sdk_preserves_prefix_and_falls_back_to_path_style_for_dotted_bucket() {
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let mut config = fixture.config(false, "dock//");
        if let SyncTargetConfig::S3 { bucket, .. } = &mut config {
            *bucket = "fixture.bucket".into();
        }
        let connection =
            S3Connection::new(&config, SecretValue::new(b"fixture-secret".to_vec()), None).unwrap();
        fixture.enqueue(Reply::index(&index().encode().unwrap()));
        fixture
            .transport()
            .read_index(&connection, &CancellationToken::new())
            .await
            .unwrap();
        let request_list = fixture.request_list.lock().unwrap();
        assert!(
            request_list[0]
                .uri
                .starts_with("/fixture.bucket/dock//agent-dock.index.json")
        );
        assert!(
            request_list[0]
                .header_map
                .get("x-amz-security-token")
                .is_none()
        );
        drop(request_list);
        if let SyncTargetConfig::S3 { bucket, .. } = &mut config {
            *bucket = "fixture--x-s3".into();
        }
        assert!(
            S3Connection::new(&config, SecretValue::new(b"fixture-secret".to_vec()), None).is_err()
        );
        assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
    });
}
