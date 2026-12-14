use super::*;
use crate::{
    application::{
        sync_target_service::SyncTargetService,
        webdav_probe_service::{WebdavProbePrepared, WebdavProbeService},
    },
    domain::{sync_target::*, webdav_probe::*},
};
use crate::{domain::sync_target::WebdavAuth, sync::webdav::*};
use axum::{
    body::Body,
    http::{Request, Response, StatusCode},
    response::IntoResponse,
};
use futures_util::StreamExt;
use std::{collections::VecDeque, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

mod publication;
mod snapshot;
mod sync_preview;
mod upload;

fn create_probe_target(
    database: &Database,
    fixture: &HttpFixture,
) -> (SyncTargetWriteRequest, WebdavProbeRequest) {
    let write = SyncTargetWriteRequest {
        operation_id: Uuid::new_v4(),
        target_id: Uuid::new_v4(),
        expected_revision: 0,
        name: "本地 HTTP 协议夹具".into(),
        config: SyncTargetConfig::Webdav {
            endpoint_url: format!("https://dav.example.test:{}/dav/", fixture.address.port()),
            auth: WebdavAuth::None,
            username: String::new(),
        },
        confirm: true,
    };
    let saved = SyncTargetService::save(database, &write).unwrap();
    let probe = WebdavProbeRequest {
        operation_id: Uuid::new_v4(),
        target_id: saved.target_id,
        expected_revision: saved.revision,
        confirm: true,
    };
    (write, probe)
}

struct Reply {
    status: StatusCode,
    etag: Option<&'static str>,
    body: Vec<u8>,
    streaming: bool,
    hang: bool,
    location: Option<&'static str>,
}
impl Reply {
    fn new(status: StatusCode, etag: Option<&'static str>, body: &[u8]) -> Self {
        Self {
            status,
            etag,
            body: body.to_vec(),
            streaming: false,
            hang: false,
            location: None,
        }
    }
}
struct Received {
    method: String,
    path: String,
    header_map: axum::http::HeaderMap,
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
        let replies = reply_list.clone();
        let requests = request_list.clone();
        let notify = received.clone();
        let app = axum::Router::new().fallback(move |request: Request<Body>| {
            let replies = replies.clone();
            let requests = requests.clone();
            let notify = notify.clone();
            async move {
                let (part, body) = request.into_parts();
                let body = axum::body::to_bytes(body, 2 * 1024 * 1024).await.unwrap();
                requests.lock().unwrap().push(Received {
                    method: part.method.to_string(),
                    path: part.uri.path().into(),
                    header_map: part.headers,
                    body: body.to_vec(),
                });
                let reply = replies.lock().unwrap().pop_front();
                notify.notify_one();
                let Some(reply) = reply else {
                    return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                };
                let mut builder = Response::builder().status(reply.status);
                if let Some(etag) = reply.etag {
                    builder = builder.header("etag", etag);
                }
                if let Some(location) = reply.location {
                    builder = builder.header("location", location);
                }
                if reply.streaming || reply.hang {
                    let first =
                        futures_util::stream::once(async { Ok::<_, std::io::Error>(reply.body) });
                    let tail = if reply.hang {
                        futures_util::stream::pending().boxed()
                    } else {
                        futures_util::stream::empty().boxed()
                    };
                    builder.body(Body::from_stream(first.chain(tail))).unwrap()
                } else {
                    builder.body(Body::from(reply.body)).unwrap()
                }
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
    fn connection(
        &self,
        auth: WebdavAuth,
        username: &str,
        secret: Option<&[u8]>,
    ) -> WebdavConnection {
        WebdavConnection::for_http_test(
            &format!("http://dav.example.test:{}/dav/", self.address.port()),
            auth,
            username,
            secret.map(|value| SecretValue::new(value.to_vec())),
        )
    }
    fn transport(&self) -> WebdavTransport {
        WebdavTransport::for_http_test(self.address, Duration::from_secs(2))
    }
}
impl Drop for HttpFixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}
fn directory_xml() -> Vec<u8> {
    br#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/dav/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#.to_vec()
}

#[test]
fn webdav_real_propfind_sends_depth_zero_and_keychain_style_basic_auth() {
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        fixture.enqueue(Reply::new(StatusCode::MULTI_STATUS, None, &directory_xml()));
        let connection =
            fixture.connection(WebdavAuth::Basic, "account", Some(b"fixture-password"));
        let report = fixture
            .transport()
            .probe(&connection, &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(report.status_code, 207);
        let request_list = fixture.request_list.lock().unwrap();
        let request = &request_list[0];
        assert_eq!(request.method, "PROPFIND");
        assert_eq!(request.path, "/dav/");
        assert_eq!(request.header_map["depth"], "0");
        use base64::Engine;
        assert_eq!(
            request.header_map["authorization"],
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(b"account:fixture-password")
            )
        );
        assert!(
            std::str::from_utf8(&request.body)
                .unwrap()
                .contains("resourcetype")
        );
    });
}

#[test]
fn webdav_real_put_get_replace_delete_preserve_strong_etags_and_conditions() {
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let transport = fixture.transport();
        let connection = fixture.connection(WebdavAuth::Bearer, "", Some(b"fixture-token"));
        let cancel = CancellationToken::new();
        let id = Uuid::new_v4();
        let key = WebdavObjectKey::Snapshot(id);
        fixture.enqueue(Reply::new(StatusCode::CREATED, Some("\"v1\""), b""));
        let etag = transport
            .put_object(
                &connection,
                &key,
                b"archive-one".to_vec(),
                PublishCondition::Create,
                &cancel,
            )
            .await
            .unwrap();
        fixture.enqueue(Reply::new(StatusCode::OK, Some("\"v1\""), b"archive-one"));
        let downloaded = transport
            .get_object(&connection, &key, Some(&etag), &cancel)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(downloaded.byte_array, b"archive-one");
        assert_eq!(downloaded.etag.as_str(), "\"v1\"");
        fixture.enqueue(Reply::new(StatusCode::NO_CONTENT, Some("\"v2\""), b""));
        let updated = transport
            .put_object(
                &connection,
                &key,
                b"archive-two".to_vec(),
                PublishCondition::Replace(etag),
                &cancel,
            )
            .await
            .unwrap();
        fixture.enqueue(Reply::new(StatusCode::NO_CONTENT, None, b""));
        transport
            .delete_object(&connection, &key, &updated, &cancel)
            .await
            .unwrap();
        let request_list = fixture.request_list.lock().unwrap();
        assert_eq!(request_list.len(), 4);
        assert_eq!(request_list[0].header_map["if-none-match"], "*");
        assert!(!request_list[0].header_map.contains_key("if-match"));
        assert_eq!(request_list[1].header_map["if-match"], "\"v1\"");
        assert_eq!(request_list[2].header_map["if-match"], "\"v1\"");
        assert_eq!(request_list[3].header_map["if-match"], "\"v2\"");
        assert!(
            request_list
                .iter()
                .all(|request| request.path == format!("/dav/agent-dock.snapshot.{id}.adsn.zip"))
        );
        assert_eq!(
            request_list[0].header_map["authorization"],
            "Bearer fixture-token"
        );
        assert_eq!(request_list[2].body, b"archive-two");
    });
}

#[test]
fn webdav_conflict_is_not_retried_weak_etag_is_rejected_and_unconfirmed_write_is_unknown() {
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let transport = fixture.transport();
        let connection = fixture.connection(WebdavAuth::None, "", None);
        let cancel = CancellationToken::new();
        let key = WebdavObjectKey::Index;
        fixture.enqueue(Reply::new(
            StatusCode::PRECONDITION_FAILED,
            None,
            b"untrusted secret body",
        ));
        let error = transport
            .put_object(
                &connection,
                &key,
                b"{}".to_vec(),
                PublishCondition::Create,
                &cancel,
            )
            .await
            .err()
            .unwrap();
        assert!(matches!(error.error.code, ErrorCode::Conflict));
        assert!(!error.remote_may_have_changed);
        let error = transport
            .delete_object(
                &connection,
                &key,
                &WebdavEtag::parse("W/\"weak\"").unwrap(),
                &cancel,
            )
            .await
            .err()
            .unwrap();
        assert!(!error.remote_may_have_changed);
        assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
        fixture.enqueue(Reply::new(StatusCode::CREATED, None, b""));
        let error = transport
            .put_object(
                &connection,
                &key,
                b"{}".to_vec(),
                PublishCondition::Create,
                &cancel,
            )
            .await
            .err()
            .unwrap();
        assert!(error.remote_may_have_changed);
        assert!(matches!(error.error.code, ErrorCode::UnsupportedFormat));
        assert_eq!(fixture.request_list.lock().unwrap().len(), 2);
    });
}

#[test]
fn webdav_redirect_auth_errors_missing_objects_and_oversized_chunked_xml_are_handled() {
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let transport = fixture.transport();
        let connection = fixture.connection(WebdavAuth::None, "", None);
        let cancel = CancellationToken::new();
        let mut reply = Reply::new(StatusCode::TEMPORARY_REDIRECT, None, b"");
        reply.location = Some("http://other.example.test/steal");
        fixture.enqueue(reply);
        assert!(matches!(
            transport
                .probe(&connection, &cancel)
                .await
                .err()
                .unwrap()
                .code,
            ErrorCode::UpstreamUnavailable
        ));
        assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
        fixture.enqueue(Reply::new(
            StatusCode::UNAUTHORIZED,
            None,
            b"never include raw credentials",
        ));
        let error = transport.probe(&connection, &cancel).await.err().unwrap();
        assert!(matches!(error.code, ErrorCode::PermissionDenied));
        assert!(
            !serde_json::to_string(&error)
                .unwrap()
                .contains("raw credentials")
        );
        fixture.enqueue(Reply::new(StatusCode::NOT_FOUND, None, b""));
        assert!(
            transport
                .get_object(&connection, &WebdavObjectKey::Index, None, &cancel)
                .await
                .unwrap()
                .is_none()
        );
        let mut reply = Reply::new(StatusCode::MULTI_STATUS, None, &vec![b'x'; 1024 * 1024 + 1]);
        reply.streaming = true;
        fixture.enqueue(reply);
        assert!(matches!(
            transport
                .probe(&connection, &cancel)
                .await
                .err()
                .unwrap()
                .code,
            ErrorCode::BodyTooLarge
        ));
    });
}

#[test]
fn webdav_cancel_covers_stream_reads_and_marks_attempted_mutation_as_unknown() {
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let transport = fixture.transport();
        let connection = fixture.connection(WebdavAuth::None, "", None);
        let mut reply = Reply::new(StatusCode::MULTI_STATUS, None, b"<partial>");
        reply.hang = true;
        fixture.enqueue(reply);
        let cancel = CancellationToken::new();
        let (response, ()) = tokio::join!(transport.probe(&connection, &cancel), async {
            fixture.received.notified().await;
            cancel.cancel();
        });
        assert!(matches!(response.err().unwrap().code, ErrorCode::Cancelled));
        let mut reply = Reply::new(StatusCode::CREATED, Some("\"v1\""), b"partial");
        reply.hang = true;
        fixture.enqueue(reply);
        let cancel = CancellationToken::new();
        let key = WebdavObjectKey::Index;
        let (response, ()) = tokio::join!(
            transport.put_object(
                &connection,
                &key,
                b"{}".to_vec(),
                PublishCondition::Create,
                &cancel
            ),
            async {
                fixture.received.notified().await;
                cancel.cancel();
            }
        );
        let failure = response.err().unwrap();
        assert!(failure.remote_may_have_changed);
        assert!(matches!(failure.error.code, ErrorCode::Cancelled));
    });
}

#[test]
fn webdav_timeout_dns_policy_and_pre_cancelled_requests_fail_without_leaking_or_retrying() {
    for address_list in [
        vec![],
        vec!["127.0.0.1:443".parse().unwrap()],
        vec![
            "8.8.8.8:443".parse().unwrap(),
            "10.0.0.1:443".parse().unwrap(),
        ],
        vec!["[::ffff:8.8.8.8]:443".parse().unwrap()],
    ] {
        assert!(WebdavTransport::validate_address_list(&address_list).is_err());
    }
    WebdavTransport::validate_address_list(&[
        "8.8.8.8:443".parse().unwrap(),
        "[2606:4700:4700::1111]:443".parse().unwrap(),
    ])
    .unwrap();
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let transport = WebdavTransport::for_http_test(fixture.address, Duration::from_millis(80));
        let connection = fixture.connection(WebdavAuth::None, "", None);
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            transport
                .probe(&connection, &cancel)
                .await
                .err()
                .unwrap()
                .code,
            ErrorCode::Cancelled
        ));
        assert!(fixture.request_list.lock().unwrap().is_empty());
        let mut reply = Reply::new(StatusCode::MULTI_STATUS, None, b"partial");
        reply.hang = true;
        fixture.enqueue(reply);
        assert!(matches!(
            transport
                .probe(&connection, &CancellationToken::new())
                .await
                .err()
                .unwrap()
                .code,
            ErrorCode::UpstreamUnavailable
        ));
        assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
        let invalid = fixture.connection(WebdavAuth::Bearer, "", Some(b"invalid token"));
        assert!(
            transport
                .probe(&invalid, &CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
    });
}

#[test]
fn webdav_probe_persists_result_replays_without_network_and_invalidates_after_config_change() {
    let root = TestRoot::new();
    let database = Arc::new(Database::open(&root.paths).unwrap());
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let (mut write, request) = create_probe_target(&database, &fixture);
        let prepared = WebdavProbeService::prepare(&database, &store, &request).unwrap();
        let WebdavProbePrepared::Ready(connection) = prepared else {
            panic!("首次检查应准备网络连接");
        };
        assert!(matches!(
            SyncTargetService::save(
                &database,
                &SyncTargetWriteRequest {
                    operation_id: Uuid::new_v4(),
                    expected_revision: 1,
                    ..write.clone()
                }
            )
            .unwrap_err()
            .code,
            ErrorCode::OperationInProgress
        ));
        fixture.enqueue(Reply::new(StatusCode::MULTI_STATUS, None, &directory_xml()));
        let outcome = WebdavProbeService::run(
            database.clone(),
            Arc::new(fixture.transport()),
            request.clone(),
            connection,
        )
        .await
        .unwrap();
        assert!(matches!(outcome.status, WebdavProbeStatus::Available));
        assert_eq!(outcome.response_status, Some(207));
        let target = SyncTargetService::list(&database).unwrap().remove(0);
        assert!(matches!(
            target.last_probe.unwrap().status,
            WebdavProbeStatus::Available
        ));
        assert!(matches!(
            WebdavProbeService::prepare(&database, &store, &request).unwrap(),
            WebdavProbePrepared::Replay(_)
        ));
        assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
        let delete = SyncTargetDeleteRequest {
            operation_id: request.operation_id,
            target_id: request.target_id,
            expected_revision: request.expected_revision,
            confirm: true,
        };
        assert!(matches!(
            SyncTargetService::delete(&database, &store, &delete)
                .unwrap_err()
                .code,
            ErrorCode::OperationIdConflict
        ));
        write.operation_id = Uuid::new_v4();
        write.expected_revision = 1;
        write.name = "改名后需重新检查".into();
        assert!(
            SyncTargetService::save(&database, &write)
                .unwrap()
                .last_probe
                .is_none()
        );
        let status = database.sync_status(request.operation_id).unwrap();
        assert_eq!(status.status, "completed");
        assert_eq!(status.target_id.unwrap(), request.target_id.to_string());
        let connection = database.connection.lock().unwrap();
        let cursor: String = connection
            .query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1",
                [request.operation_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!cursor.contains("dav.example.test"));
        assert!(!cursor.contains("resourcetype"));
    });
}

#[test]
fn webdav_probe_generic_cancel_persists_cancelled_and_does_not_leave_target_locked() {
    let root = TestRoot::new();
    let database = Arc::new(Database::open(&root.paths).unwrap());
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let (mut write, request) = create_probe_target(&database, &fixture);
        let WebdavProbePrepared::Ready(connection) =
            WebdavProbeService::prepare(&database, &store, &request).unwrap()
        else {
            panic!("首次检查应准备连接");
        };
        let mut reply = Reply::new(StatusCode::MULTI_STATUS, None, b"<partial>");
        reply.hang = true;
        fixture.enqueue(reply);
        let (outcome, ()) = tokio::join!(
            WebdavProbeService::run(
                database.clone(),
                Arc::new(fixture.transport()),
                request.clone(),
                connection
            ),
            async {
                fixture.received.notified().await;
                database
                    .request_operation_cancel(request.operation_id)
                    .unwrap();
            }
        );
        assert!(matches!(outcome.err().unwrap().code, ErrorCode::Cancelled));
        let target = SyncTargetService::list(&database).unwrap().remove(0);
        assert!(matches!(
            target.last_probe.unwrap().status,
            WebdavProbeStatus::Cancelled
        ));
        assert!(matches!(
            WebdavProbeService::prepare(&database, &store, &request)
                .err()
                .unwrap()
                .code,
            ErrorCode::Cancelled
        ));
        write.operation_id = Uuid::new_v4();
        write.expected_revision = 1;
        SyncTargetService::save(&database, &write).unwrap();
    });
}

#[test]
fn webdav_probe_result_commit_failure_stays_pending_until_startup_recovery() {
    let root = TestRoot::new();
    let database = Arc::new(Database::open(&root.paths).unwrap());
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let request = tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let (_, request) = create_probe_target(&database, &fixture);
        let WebdavProbePrepared::Ready(connection) =
            WebdavProbeService::prepare(&database, &store, &request).unwrap()
        else {
            panic!("首次检查应准备连接");
        };
        database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_probe_result BEFORE UPDATE ON operations WHEN NEW.status='completed' AND NEW.operation_kind='sync' BEGIN SELECT RAISE(ABORT,'injected'); END;").unwrap();
        fixture.enqueue(Reply::new(StatusCode::MULTI_STATUS, None, &directory_xml()));
        assert!(
            WebdavProbeService::run(
                database.clone(),
                Arc::new(fixture.transport()),
                request.clone(),
                connection
            )
            .await
            .is_err()
        );
        assert_eq!(
            database.sync_status(request.operation_id).unwrap().status,
            "running"
        );
        assert!(
            SyncTargetService::list(&database).unwrap()[0]
                .last_probe
                .is_none()
        );
        database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_probe_result;")
            .unwrap();
        request
    });
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(reopened.recover_webdav_probes().unwrap(), 1);
    assert_eq!(reopened.recover_webdav_probes().unwrap(), 0);
    let outcome = SyncTargetService::list(&reopened)
        .unwrap()
        .remove(0)
        .last_probe
        .unwrap();
    assert!(matches!(outcome.status, WebdavProbeStatus::Interrupted));
    assert!(outcome.duration_ms.is_none());
    assert!(matches!(
        WebdavProbeService::prepare(&reopened, &store, &request)
            .err()
            .unwrap()
            .code,
        ErrorCode::UpstreamUnavailable
    ));
}

#[test]
fn webdav_probe_missing_credentials_cannot_register_or_send_and_parallel_slots_are_bounded() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let (mut write, mut request) = create_probe_target(&database, &fixture);
        write.operation_id = Uuid::new_v4();
        write.expected_revision = 1;
        write.config = SyncTargetConfig::Webdav {
            endpoint_url: format!("https://dav.example.test:{}/dav/", fixture.address.port()),
            auth: WebdavAuth::Basic,
            username: "account".into(),
        };
        let target = SyncTargetService::save(&database, &write).unwrap();
        request.expected_revision = target.revision;
        assert!(matches!(
            WebdavProbeService::prepare(&database, &store, &request)
                .err()
                .unwrap()
                .code,
            ErrorCode::CredentialConflict
        ));
        assert!(database.operation_status(request.operation_id).is_err());
        assert!(fixture.request_list.lock().unwrap().is_empty());
        let transport = fixture.transport();
        let mut permit_list = Vec::new();
        for _ in 0..4 {
            permit_list.push(transport.try_probe_slot().unwrap());
        }
        assert!(transport.try_probe_slot().is_err());
        permit_list.pop();
        assert!(transport.try_probe_slot().is_ok());
    });
}

#[test]
fn webdav_probe_uses_registered_keychain_credential_and_blocks_credential_change_until_done() {
    use crate::application::credential_input::CredentialInputStore;
    use crate::domain::credential::*;
    let root = TestRoot::new();
    let database = Arc::new(Database::open(&root.paths).unwrap());
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let input = CredentialInputStore::default();
    tauri::async_runtime::block_on(async {
        let fixture = HttpFixture::start().await;
        let (mut write, mut request) = create_probe_target(&database, &fixture);
        write.operation_id = Uuid::new_v4();
        write.expected_revision = 1;
        write.config = SyncTargetConfig::Webdav {
            endpoint_url: format!("https://dav.example.test:{}/dav/", fixture.address.port()),
            auth: WebdavAuth::Basic,
            username: "registered-account".into(),
        };
        SyncTargetService::save(&database, &write).unwrap();
        let handle = input
            .prepare_sync(SyncCredentialInputRequest {
                target_id: request.target_id,
                expected_revision: 2,
                slot: "password".into(),
            })
            .unwrap();
        input.upload(handle, b"registered-secret").unwrap();
        SyncTargetService::update_credential(
            &database,
            &store,
            &input,
            SyncCredentialUpdateRequest {
                operation_id: Uuid::new_v4(),
                target_id: request.target_id,
                expected_revision: 2,
                change_list: vec![CredentialEdit::Set {
                    kind: CredentialKind::ApiKey,
                    slot: "password".into(),
                    input_handle: handle,
                }],
                confirm: true,
            },
        )
        .unwrap();
        request.expected_revision = 3;
        let WebdavProbePrepared::Ready(connection) =
            WebdavProbeService::prepare(&database, &store, &request).unwrap()
        else {
            panic!("首次检查应准备连接");
        };
        assert!(matches!(
            SyncTargetService::update_credential(
                &database,
                &store,
                &input,
                SyncCredentialUpdateRequest {
                    operation_id: Uuid::new_v4(),
                    target_id: request.target_id,
                    expected_revision: 3,
                    change_list: vec![CredentialEdit::Clear {
                        kind: CredentialKind::ApiKey,
                        slot: "password".into()
                    }],
                    confirm: true
                }
            )
            .unwrap_err()
            .code,
            ErrorCode::OperationInProgress
        ));
        fixture.enqueue(Reply::new(StatusCode::MULTI_STATUS, None, &directory_xml()));
        WebdavProbeService::run(
            database.clone(),
            Arc::new(fixture.transport()),
            request.clone(),
            connection,
        )
        .await
        .unwrap();
        use base64::Engine;
        assert_eq!(
            fixture.request_list.lock().unwrap()[0].header_map["authorization"],
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD
                    .encode(b"registered-account:registered-secret")
            )
        );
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
        assert!(!cursor.contains("registered-secret"));
        assert!(!cursor.contains("registered-account"));
        assert!(!cursor.contains("authorization"));
        // 同毫秒完成也按真实登记顺序取最近结果，而不是按随机 UUID 排序。
        let next = WebdavProbeRequest {
            operation_id: Uuid::new_v4(),
            ..request.clone()
        };
        let WebdavProbePrepared::Ready(connection) =
            WebdavProbeService::prepare(&database, &store, &next).unwrap()
        else {
            panic!("新检查应准备连接");
        };
        fixture.enqueue(Reply::new(StatusCode::FORBIDDEN, None, b""));
        assert!(
            WebdavProbeService::run(
                database.clone(),
                Arc::new(fixture.transport()),
                next.clone(),
                connection
            )
            .await
            .is_err()
        );
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE operations SET created_at=1,completed_at=2 WHERE operation_id IN (?1,?2)",
                rusqlite::params![
                    request.operation_id.to_string(),
                    next.operation_id.to_string()
                ],
            )
            .unwrap();
        assert!(matches!(
            SyncTargetService::list(&database).unwrap()[0]
                .last_probe
                .as_ref()
                .unwrap()
                .status,
            WebdavProbeStatus::Failed
        ));
    });
}
