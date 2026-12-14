use super::*;
use axum::{
    Router,
    body::{Body, Bytes},
    extract::Request,
    http::StatusCode as HttpStatus,
    response::Response,
    routing::any,
};
use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{sync::Notify, task::JoinHandle};
use uuid::Uuid;

struct HttpFixture {
    root: Url,
    request_list: Arc<Mutex<Vec<(String, String)>>>,
    started: Arc<Notify>,
    task: JoinHandle<()>,
}
impl Drop for HttpFixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl HttpFixture {
    async fn start(
        tree: serde_json::Value,
        blob_map: HashMap<String, Vec<u8>>,
        behavior: &str,
    ) -> Self {
        let request_list = Arc::new(Mutex::new(Vec::new()));
        let started = Arc::new(Notify::new());
        let behavior = behavior.to_owned();
        let handler = {
            let request_list = request_list.clone();
            let started = started.clone();
            move |request: Request| {
                let request_list = request_list.clone();
                let started = started.clone();
                let tree = tree.clone();
                let blob_map = blob_map.clone();
                let behavior = behavior.clone();
                async move {
                    let path = request.uri().path().to_owned();
                    request_list.lock().unwrap().push((
                        path.clone(),
                        request
                            .headers()
                            .get("accept")
                            .unwrap()
                            .to_str()
                            .unwrap()
                            .to_owned(),
                    ));
                    if behavior == "headers" {
                        started.notify_one();
                        return std::future::pending::<Response>().await;
                    }
                    if behavior == "redirect" {
                        return Response::builder()
                            .status(HttpStatus::TEMPORARY_REDIRECT)
                            .header("location", "/unexpected")
                            .body(Body::empty())
                            .unwrap();
                    }
                    if path == "/repos/example/skill" {
                        if behavior == "metadata-duplicate" {
                            return Response::new(Body::from(
                                "{\"id\":42,\"id\":43,\"full_name\":\"example/skill\",\"html_url\":\"https://github.com/example/skill\",\"default_branch\":\"main\",\"private\":false,\"disabled\":false}",
                            ));
                        }
                        if behavior == "metadata-error" {
                            return Response::builder()
                                .status(HttpStatus::NOT_FOUND)
                                .body(Body::from("private detail"))
                                .unwrap();
                        }
                        return Response::new(Body::from(
                            tree.get("_repositoryMetadata")
                                .unwrap_or(&serde_json::Value::Null)
                                .to_string(),
                        ));
                    }
                    if path.contains("/trees/") {
                        if behavior == "duplicate-json" {
                            return Response::new(Body::from(format!(
                                "{{\"sha\":\"{}\",\"sha\":\"{}\",\"truncated\":false,\"tree\":[]}}",
                                "a".repeat(40),
                                "c".repeat(40)
                            )));
                        }
                        return Response::new(Body::from(tree.to_string()));
                    }
                    if behavior == "stream" {
                        let body = futures_util::stream::once(async move {
                            started.notify_one();
                            Ok::<_, Infallible>(axum::body::Bytes::from_static(b"#"))
                        })
                        .chain(futures_util::stream::pending());
                        return Response::new(Body::from_stream(body));
                    }
                    match path.rsplit('/').next().and_then(|sha| blob_map.get(sha)) {
                        Some(bytes) => Response::new(Body::from(bytes.clone())),
                        None => Response::builder()
                            .status(HttpStatus::NOT_FOUND)
                            .body(Body::empty())
                            .unwrap(),
                    }
                }
            }
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, Router::new().fallback(any(handler)))
                .await
                .unwrap();
        });
        Self {
            root,
            request_list,
            started,
            task,
        }
    }
    fn client(&self) -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
    }
}

struct DirectoryFixture {
    paths: AppPaths,
}
impl DirectoryFixture {
    fn new() -> Self {
        Self {
            paths: AppPaths::from_root(
                std::env::temp_dir().join(format!("agent-dock-github-{}", Uuid::new_v4())),
            )
            .unwrap(),
        }
    }
}
impl Drop for DirectoryFixture {
    fn drop(&mut self) {
        assert!(self.paths.executable_dir.starts_with(std::env::temp_dir()));
        let _ = fs::remove_dir_all(&self.paths.executable_dir);
    }
}

fn request() -> SkillInstallRequest {
    SkillInstallRequest {
        operation_id: Uuid::new_v4(),
        skill_id: Uuid::new_v4(),
        origin: SkillInstallOrigin::GithubRepository {
            repository_id: Uuid::new_v4(),
            repository_url: "https://github.com/example/skill".into(),
            branch: "feature/中文 &+?#".into(),
            repository_path: None,
            expected_tree_sha: None,
        },
        confirm: true,
    }
}
fn tree() -> serde_json::Value {
    serde_json::json!({"sha":"c".repeat(40),"truncated":false,"tree":[{"path":"SKILL.md","mode":"100644","type":"blob","sha":"a".repeat(40),"size":8},{"path":"script.sh","mode":"100755","type":"blob","sha":"b".repeat(40),"size":4}]})
}
fn blobs() -> HashMap<String, Vec<u8>> {
    HashMap::from([
        ("a".repeat(40), b"# Skill\n".to_vec()),
        ("b".repeat(40), b"echo".to_vec()),
    ])
}

#[tokio::test]
async fn github_download_pins_object_ids_and_stages_exact_snapshot_with_progress() {
    let fixture = HttpFixture::start(tree(), blobs(), "normal").await;
    let request = request();
    let directory = DirectoryFixture::new();
    let database = Database::open(&directory.paths).unwrap();
    database
        .begin_skill_install(&request, &repository::skill_request_hash(&request).unwrap())
        .unwrap();
    let downloaded = download_skill_from_api(
        &request,
        &fixture.client(),
        &fixture.root,
        |current, total| database.skill_install_checkpoint(request.operation_id, current, total),
    )
    .await
    .unwrap();
    assert_eq!(downloaded.installed_version, "c".repeat(40));
    assert_eq!(
        downloaded.file_list,
        vec![
            ("SKILL.md".into(), b"# Skill\n".to_vec()),
            ("script.sh".into(), b"echo".to_vec())
        ]
    );
    assert_eq!(downloaded.executable_path_list, ["script.sh"]);
    let target = directory
        .paths
        .skills_dir
        .join(request.skill_id.to_string());
    let stage_root = directory.paths.skills_dir.join("stage");
    let stage = stage_root.join(request.skill_id.to_string());
    stage_skill_files(
        &stage_root,
        &stage,
        &downloaded.file_list,
        &downloaded.executable_path_list,
        |_, _| Ok(()),
    )
    .unwrap();
    assert_eq!(
        scan_skill_directory(&stage_root, &stage, request.skill_id)
            .unwrap()
            .content_hash,
        downloaded.content_hash
    );
    assert!(!target.exists());
    let status = database.operation_status(request.operation_id).unwrap();
    assert_eq!(status.progress_current, 2);
    assert_eq!(status.progress_total, Some(2));
    let list = fixture.request_list.lock().unwrap();
    assert_eq!(list.len(), 3);
    assert!(
        list[0]
            .0
            .starts_with("/repos/example/skill/git/trees/feature%2F")
    );
    assert!(list[0].0.contains("%3F%23"));
    assert_eq!(
        list[1],
        (
            "/repos/example/skill/git/blobs/".to_owned() + &"a".repeat(40),
            "application/vnd.github.raw+json".into()
        )
    );
    assert_eq!(
        list[2].0,
        "/repos/example/skill/git/blobs/".to_owned() + &"b".repeat(40)
    );
}

#[tokio::test]
async fn github_download_rejects_invalid_tree_and_entire_blob_manifest_before_fetching_files() {
    let mut invalid_list = Vec::new();
    for field in ["sha", "truncated"] {
        let mut value = tree();
        value[field] = if field == "sha" {
            serde_json::json!("bad")
        } else {
            serde_json::json!(true)
        };
        invalid_list.push(value);
    }
    for field in ["sha", "size", "mode"] {
        let mut value = tree();
        value["tree"][1][field] = match field {
            "sha" => serde_json::json!("../bad"),
            "size" => serde_json::Value::Null,
            _ => serde_json::json!("120000"),
        };
        invalid_list.push(value);
    }
    let mut missing_sha = tree();
    missing_sha["tree"][0]
        .as_object_mut()
        .unwrap()
        .remove("sha");
    invalid_list.push(missing_sha);
    let mut duplicate = tree();
    duplicate["tree"][1]["path"] = serde_json::json!("SKILL.md");
    invalid_list.push(duplicate);
    let mut module = tree();
    module["tree"][1]["type"] = serde_json::json!("commit");
    invalid_list.push(module);
    let mut oversized = tree();
    oversized["tree"][0]["size"] = serde_json::json!(MAX_RESPONSE_BYTES + 1);
    invalid_list.push(oversized);
    for value in invalid_list {
        let fixture = HttpFixture::start(value, blobs(), "normal").await;
        assert!(
            download_skill_from_api(&request(), &fixture.client(), &fixture.root, |_, _| Ok(()))
                .await
                .is_err()
        );
        assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn github_download_rejects_declared_total_size_before_any_blob_fetch() {
    let mut value = tree();
    value["tree"]=serde_json::json!((0..9).map(|index|serde_json::json!({"sha":"a".repeat(40),"path":if index==0 {"SKILL.md".into()} else {format!("file-{index}")},"type":"blob","mode":"100644","size":MAX_RESPONSE_BYTES})).collect::<Vec<_>>());
    let fixture = HttpFixture::start(value, blobs(), "normal").await;
    let error =
        download_skill_from_api(&request(), &fixture.client(), &fixture.root, |_, _| Ok(()))
            .await
            .err()
            .unwrap();
    assert!(matches!(error.code, ErrorCode::BodyTooLarge));
    assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn github_download_rejects_blob_size_changes_missing_blobs_and_redirects() {
    for mode in ["mismatch", "missing", "redirect"] {
        let mut blob_map = blobs();
        if mode == "mismatch" {
            blob_map.insert("a".repeat(40), b"# Different".to_vec());
        }
        if mode == "missing" {
            blob_map.remove(&"a".repeat(40));
        }
        let fixture = HttpFixture::start(tree(), blob_map, mode).await;
        let error =
            download_skill_from_api(&request(), &fixture.client(), &fixture.root, |_, _| Ok(()))
                .await
                .err()
                .unwrap();
        if mode == "mismatch" {
            assert!(matches!(error.code, ErrorCode::ExternalModified));
        } else {
            assert!(matches!(error.code, ErrorCode::UpstreamRejected));
        }
        if mode == "redirect" {
            assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
        }
    }
}

#[tokio::test]
async fn github_download_cancels_waiting_headers_and_stalled_stream_using_durable_intent() {
    for mode in ["headers", "stream"] {
        let fixture = HttpFixture::start(tree(), blobs(), mode).await;
        let directory = DirectoryFixture::new();
        let database = Database::open(&directory.paths).unwrap();
        let request = request();
        database
            .begin_skill_install(&request, &repository::skill_request_hash(&request).unwrap())
            .unwrap();
        let client = fixture.client();
        let task = download_skill_from_api(&request, &client, &fixture.root, |current, total| {
            database.skill_install_checkpoint(request.operation_id, current, total)
        });
        let cancel = async {
            fixture.started.notified().await;
            database
                .request_operation_cancel(request.operation_id)
                .unwrap();
        };
        let (_, download) =
            tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(cancel, task) })
                .await
                .expect("取消不应等待5秒HTTP超时");
        let error = download.err().unwrap();
        assert!(matches!(error.code, ErrorCode::Cancelled));
        database
            .fail_skill_install(request.operation_id, &error)
            .unwrap();
        assert!(
            !directory
                .paths
                .skills_dir
                .join(request.skill_id.to_string())
                .exists()
        );
        assert!(
            fs::read_dir(&directory.paths.skills_dir)
                .unwrap()
                .next()
                .is_none()
        );
        drop(database);
        let reopened = Database::open(&directory.paths).unwrap();
        assert!(matches!(
            reopened
                .operation_status(request.operation_id)
                .unwrap()
                .status,
            crate::domain::operation::OperationStatus::Cancelled
        ));
        assert_eq!(
            fixture.request_list.lock().unwrap().len(),
            if mode == "headers" { 1 } else { 2 }
        );
    }
}

#[tokio::test]
async fn github_download_propagates_checkpoint_failure_while_waiting_without_retry() {
    let fixture = HttpFixture::start(tree(), blobs(), "headers").await;
    let should_fail = AtomicBool::new(false);
    let client = fixture.client();
    let request = request();
    let task = download_skill_from_api(&request, &client, &fixture.root, |_, _| {
        if should_fail.load(Ordering::SeqCst) {
            Err(CommandError::new(
                ErrorCode::DatabaseCommitFailed,
                "检查点提交失败",
            ))
        } else {
            Ok(())
        }
    });
    let trigger = async {
        fixture.started.notified().await;
        should_fail.store(true, Ordering::SeqCst);
    };
    let (_, download) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(trigger, task)
    })
    .await
    .unwrap();
    assert!(matches!(
        download.err().unwrap().code,
        ErrorCode::DatabaseCommitFailed
    ));
    assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn github_install_entry_honors_persisted_cancellation_before_network_or_staging() {
    let directory = DirectoryFixture::new();
    let database = Database::open(&directory.paths).unwrap();
    database.transaction(|transaction|{transaction.execute_batch("CREATE TRIGGER cancel_new_github_install AFTER INSERT ON operations WHEN NEW.operation_kind='skill_install' BEGIN UPDATE operations SET cancel_requested=1,status='cancel_requested' WHERE operation_id=NEW.operation_id; END;")?;Ok(())}).unwrap();
    let request = request();
    let error = SkillInstallService::install(&database, &directory.paths, request.clone())
        .await
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::Cancelled));
    assert!(matches!(
        database
            .operation_status(request.operation_id)
            .unwrap()
            .status,
        crate::domain::operation::OperationStatus::Cancelled
    ));
    assert!(
        fs::read_dir(&directory.paths.skills_dir)
            .unwrap()
            .next()
            .is_none()
    );
}

#[tokio::test]
async fn github_response_size_limit_applies_with_and_without_content_length() {
    for declared in [true, false] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().fallback(any(move |_request: Request| async move {
                    let chunk_list = vec![
                        Ok::<_, Infallible>(Bytes::from(vec![0_u8; MAX_RESPONSE_BYTES])),
                        Ok::<_, Infallible>(Bytes::from_static(b"x")),
                    ];
                    if declared {
                        Response::builder()
                            .header("content-length", (MAX_RESPONSE_BYTES + 1).to_string())
                            .body(Body::from_stream(futures_util::stream::iter(chunk_list)))
                            .unwrap()
                    } else {
                        Response::new(Body::from_stream(futures_util::stream::iter(chunk_list)))
                    }
                })),
            )
            .await
            .unwrap();
        });
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{address}"))
            .send()
            .await
            .unwrap();
        let error = read_response(response, || Ok(())).await.unwrap_err();
        task.abort();
        assert!(matches!(error.code, ErrorCode::BodyTooLarge));
    }
}

#[test]
fn github_object_url_rejects_noncanonical_ids_and_encodes_branch_as_one_segment() {
    let root = Url::parse("https://api.github.com").unwrap();
    assert_eq!(
        github_tree_url(&root, "owner", "repo", "feature/a&b?c#d")
            .unwrap()
            .as_str(),
        "https://api.github.com/repos/owner/repo/git/trees/feature%2Fa&b%3Fc%23d?recursive=1"
    );
    for id in [
        "",
        "../bad",
        &"A".repeat(40),
        &"a".repeat(39),
        &"a".repeat(64),
    ] {
        assert!(github_blob_url(&root, "owner", "repo", id).is_err());
    }
}

fn directories_request() -> SkillGithubDirectoriesRequest {
    SkillGithubDirectoriesRequest {
        operation_id: Uuid::new_v4(),
        repository_url: "https://github.com/example/skill".into(),
        branch: "feature/目录".into(),
    }
}

#[tokio::test]
async fn github_directories_lists_sorted_root_and_nested_skills_without_blob_downloads() {
    let mut manifest = tree();
    let entry = manifest["tree"][0].clone();
    for path in ["skills/z/SKILL.md", "skills/a/SKILL.md"] {
        let mut nested = entry.clone();
        nested["path"] = serde_json::json!(path);
        manifest["tree"].as_array_mut().unwrap().push(nested);
    }
    let fixture = HttpFixture::start(manifest, HashMap::new(), "normal").await;
    let request = directories_request();
    let view = discover_directories_from_api(&request, &fixture.client(), &fixture.root)
        .await
        .unwrap();
    assert_eq!(view.operation_id, request.operation_id);
    assert_eq!(view.repository_url, request.repository_url);
    assert_eq!(view.branch, request.branch);
    assert_eq!(view.tree_sha, "c".repeat(40));
    assert_eq!(view.directory_list, ["", "skills/a", "skills/z"]);
    assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
    assert!(
        fixture.request_list.lock().unwrap()[0]
            .0
            .contains("feature%2F")
    );
}

#[tokio::test]
async fn github_directories_empty_tree_is_empty_but_invalid_candidates_fail_whole_result() {
    let mut empty = tree();
    empty["tree"] = serde_json::json!([]);
    let fixture = HttpFixture::start(empty, HashMap::new(), "normal").await;
    assert!(
        discover_directories_from_api(&directories_request(), &fixture.client(), &fixture.root)
            .await
            .unwrap()
            .directory_list
            .is_empty()
    );
    let mut invalid_list = Vec::new();
    for (field, value) in [
        ("path", serde_json::json!("../SKILL.md")),
        ("path", serde_json::json!("bad:dir/SKILL.md")),
        ("mode", serde_json::json!("120000")),
        ("type", serde_json::json!("commit")),
        ("sha", serde_json::json!("bad")),
        ("size", serde_json::Value::Null),
        ("size", serde_json::json!(0)),
        ("size", serde_json::json!(MAX_RESPONSE_BYTES + 1)),
    ] {
        let mut manifest = tree();
        manifest["tree"][0][field] = value;
        invalid_list.push(manifest);
    }
    let mut duplicate = tree();
    let duplicate_entry = duplicate["tree"][0].clone();
    duplicate["tree"]
        .as_array_mut()
        .unwrap()
        .push(duplicate_entry);
    invalid_list.push(duplicate);
    let mut truncated = tree();
    truncated["truncated"] = serde_json::json!(true);
    invalid_list.push(truncated);
    for manifest in invalid_list {
        let fixture = HttpFixture::start(manifest, HashMap::new(), "normal").await;
        assert!(
            discover_directories_from_api(&directories_request(), &fixture.client(), &fixture.root)
                .await
                .is_err()
        );
        assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn github_directories_rejects_more_than_256_candidates_and_redirects() {
    let mut manifest = tree();
    manifest["tree"] = serde_json::json!((0..257).map(|index| serde_json::json!({"path":format!("skills/{index}/SKILL.md"),"mode":"100644","type":"blob","sha":"a".repeat(40),"size":8})).collect::<Vec<_>>());
    let fixture = HttpFixture::start(manifest, HashMap::new(), "normal").await;
    assert!(matches!(
        discover_directories_from_api(&directories_request(), &fixture.client(), &fixture.root)
            .await
            .unwrap_err()
            .code,
        ErrorCode::BodyTooLarge
    ));
    let fixture = HttpFixture::start(tree(), HashMap::new(), "redirect").await;
    assert!(matches!(
        discover_directories_from_api(&directories_request(), &fixture.client(), &fixture.root)
            .await
            .unwrap_err()
            .code,
        ErrorCode::UpstreamRejected
    ));
    assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn github_directories_rejects_duplicate_json_keys_before_returning_candidates() {
    let fixture = HttpFixture::start(tree(), HashMap::new(), "duplicate-json").await;
    let error =
        discover_directories_from_api(&directories_request(), &fixture.client(), &fixture.root)
            .await
            .unwrap_err();
    assert!(matches!(error.code, ErrorCode::UnsupportedFormat));
    assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn github_download_uses_confirmed_tree_instead_of_moving_branch_and_rejects_mismatch() {
    let mut request = request();
    let SkillInstallOrigin::GithubRepository {
        expected_tree_sha, ..
    } = &mut request.origin
    else {
        unreachable!()
    };
    *expected_tree_sha = Some("c".repeat(40));
    let fixture = HttpFixture::start(tree(), blobs(), "normal").await;
    let downloaded =
        download_skill_from_api(&request, &fixture.client(), &fixture.root, |_, _| Ok(()))
            .await
            .unwrap();
    assert_eq!(downloaded.installed_version, "c".repeat(40));
    assert_eq!(
        fixture.request_list.lock().unwrap()[0].0,
        format!("/repos/example/skill/git/trees/{}", "c".repeat(40))
    );
    let mut mismatch = tree();
    mismatch["sha"] = serde_json::json!("d".repeat(40));
    let fixture = HttpFixture::start(mismatch, blobs(), "normal").await;
    assert!(matches!(
        download_skill_from_api(&request, &fixture.client(), &fixture.root, |_, _| Ok(()))
            .await
            .err()
            .unwrap()
            .code,
        ErrorCode::ExternalModified
    ));
    assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
}

#[test]
fn github_snapshot_request_keeps_legacy_serialization_and_rejects_invalid_tree_identity() {
    let mut request = request();
    let legacy = serde_json::to_string(&request).unwrap();
    assert!(!legacy.contains("expectedTreeSha"));
    let value = serde_json::from_str::<SkillInstallRequest>(&legacy).unwrap();
    assert_eq!(serde_json::to_string(&value).unwrap(), legacy);
    let old_hash = repository::skill_request_hash(&request).unwrap();
    for sha in [
        "c".repeat(40),
        "A".repeat(40),
        "c".repeat(39),
        "../bad".into(),
        String::new(),
    ] {
        let SkillInstallOrigin::GithubRepository {
            expected_tree_sha, ..
        } = &mut request.origin
        else {
            unreachable!()
        };
        *expected_tree_sha = Some(sha.clone());
        assert_eq!(request.validate().is_ok(), sha == "c".repeat(40));
    }
    let SkillInstallOrigin::GithubRepository {
        expected_tree_sha, ..
    } = &mut request.origin
    else {
        unreachable!()
    };
    *expected_tree_sha = Some("c".repeat(40));
    assert_ne!(repository::skill_request_hash(&request).unwrap(), old_hash);
}

#[tokio::test]
async fn github_directories_cancellation_drops_waiting_http_and_releases_runtime_slot() {
    let runtime = SkillDirectoryRuntime::default();
    let request = directories_request();
    let lease = runtime.reserve(request.operation_id).unwrap();
    let fixture = HttpFixture::start(tree(), HashMap::new(), "headers").await;
    let client = fixture.client();
    let request_task = discover_directories_from_api(&request, &client, &fixture.root);
    let cancel = async {
        fixture.started.notified().await;
        assert!(runtime.cancel(request.operation_id).unwrap());
    };
    let cancelled = async {
        tokio::select! { biased; _ = lease.cancel.cancelled() => true, _ = request_task => false }
    };
    let (_, was_cancelled) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(cancel, cancelled)
    })
    .await
    .unwrap();
    assert!(was_cancelled);
    drop(lease);
    assert!(!runtime.cancel(request.operation_id).unwrap());
    assert!(runtime.reserve(request.operation_id).is_ok());
    assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
}

#[test]
fn github_directory_request_and_runtime_enforce_input_concurrency_and_original_id() {
    let runtime = SkillDirectoryRuntime::default();
    let mut lease_list = Vec::new();
    for _ in 0..4 {
        lease_list.push(runtime.reserve(Uuid::new_v4()).unwrap());
    }
    assert!(runtime.reserve(Uuid::new_v4()).is_err());
    assert!(runtime.reserve(lease_list[0].operation_id).is_err());
    assert!(!runtime.cancel(Uuid::new_v4()).unwrap());
    assert!(runtime.cancel(Uuid::nil()).is_err());
    drop(lease_list.pop());
    assert!(runtime.reserve(Uuid::new_v4()).is_ok());
    let mut request = directories_request();
    request.operation_id = Uuid::nil();
    assert!(request.validate().is_err());
    request.operation_id = Uuid::new_v4();
    request.branch = "../bad".into();
    assert!(request.validate().is_err());
    assert!(serde_json::from_value::<SkillGithubDirectoriesRequest>(serde_json::json!({"operationId":Uuid::new_v4(),"repositoryUrl":"https://github.com/example/skill","branch":"main","apiRoot":"http://127.0.0.1"})).is_err());
}

#[tokio::test]
#[ignore = "需要 GitHub 公网 DNS/TLS；显式执行，只读目录，不安装或执行 Skill"]
async fn github_directories_production_read_only_discovers_public_repository() {
    let runtime = SkillDirectoryRuntime::default();
    let request = SkillGithubDirectoriesRequest {
        operation_id: Uuid::new_v4(),
        repository_url: "https://github.com/anthropics/skills".into(),
        branch: "main".into(),
    };
    let view = SkillInstallService::directories(&runtime, request.clone())
        .await
        .unwrap();
    assert_eq!(view.repository_url, request.repository_url);
    assert_eq!(view.branch, request.branch);
    assert!(is_git_object_id(&view.tree_sha));
    assert!(!view.directory_list.is_empty());
    assert!(!runtime.cancel(request.operation_id).unwrap());
    println!(
        "只读 GitHub 目录发现：{}；分支 {}；树 {}；目录数量 {}",
        view.repository_url,
        view.branch,
        view.tree_sha,
        view.directory_list.len()
    );
}

#[tokio::test]
#[ignore = "需要 GitHub 公网 DNS/TLS；显式执行，仅在隔离目录安装，不执行 Skill"]
async fn github_snapshot_production_discovers_installs_and_replays_in_isolated_root() {
    let directory = DirectoryFixture::new();
    tokio::time::timeout(Duration::from_secs(90), async {
        let runtime = SkillDirectoryRuntime::default();
        let view = SkillInstallService::directories(
            &runtime,
            SkillGithubDirectoriesRequest {
                operation_id: Uuid::new_v4(),
                repository_url: "https://github.com/anthropics/skills".into(),
                branch: "main".into(),
            },
        )
        .await
        .unwrap();
        let selected_path = "skills/brand-guidelines";
        assert!(view.directory_list.iter().any(|path| path == selected_path));
        let request = SkillInstallRequest {
            operation_id: Uuid::new_v4(),
            skill_id: Uuid::new_v4(),
            origin: SkillInstallOrigin::GithubRepository {
                repository_id: Uuid::new_v4(),
                repository_url: view.repository_url,
                branch: view.branch,
                repository_path: Some(selected_path.into()),
                expected_tree_sha: Some(view.tree_sha.clone()),
            },
            confirm: true,
        };
        let database = Database::open(&directory.paths).unwrap();
        let installed = SkillInstallService::install(&database, &directory.paths, request.clone())
            .await
            .unwrap();
        assert_eq!(installed.installed_version, view.tree_sha);
        assert_eq!(installed.repository_path.as_deref(), Some(selected_path));
        assert_eq!(installed.branch.as_deref(), Some("main"));
        assert_eq!(installed.status, "completed");
        assert!(installed.file_count > 0);
        let target = directory.paths.skills_dir.join(request.skill_id.to_string());
        let scanned = scan_skill_directory(&directory.paths.skills_dir, &target, request.skill_id)
            .unwrap();
        assert_eq!(scanned.content_hash, installed.content_hash);
        let manifest_before = fs::read(target.join("SKILL.md")).unwrap();
        let modified_before = fs::metadata(target.join("SKILL.md")).unwrap().modified().unwrap();
        assert!(!manifest_before.is_empty());
        assert_eq!(fs::read_dir(&directory.paths.skills_dir).unwrap().count(), 1);
        drop(database);
        let reopened = Database::open(&directory.paths).unwrap();
        let replayed = SkillInstallService::install(&reopened, &directory.paths, request.clone())
            .await
            .unwrap();
        assert_eq!(serde_json::to_value(&replayed).unwrap(), serde_json::to_value(&installed).unwrap());
        let stored = reopened.search_skills(&SkillSearchRequest { query: None, cursor: None, limit: 20 }).unwrap();
        assert_eq!(stored.items.len(), 1);
        assert_eq!(stored.items[0].skill_id, request.skill_id);
        assert_eq!(stored.items[0].installed_version.as_deref(), Some(view.tree_sha.as_str()));
        assert!(matches!(reopened.operation_status(request.operation_id).unwrap().status, crate::domain::operation::OperationStatus::Completed));
        let mut conflicting = request;
        if let SkillInstallOrigin::GithubRepository { expected_tree_sha, .. } = &mut conflicting.origin {
            *expected_tree_sha = Some(if view.tree_sha == "a".repeat(40) { "b".repeat(40) } else { "a".repeat(40) });
        }
        assert!(matches!(SkillInstallService::install(&reopened, &directory.paths, conflicting).await.unwrap_err().code, ErrorCode::OperationIdConflict));
        assert_eq!(fs::read(target.join("SKILL.md")).unwrap(), manifest_before);
        assert_eq!(fs::metadata(target.join("SKILL.md")).unwrap().modified().unwrap(), modified_before);
        println!("公网快照联合安装：anthropics/skills；main；目录 {selected_path}；树 {}；文件 {}；重开后原 ID 重放及错配拒绝通过", installed.installed_version, installed.file_count);
    })
    .await
    .unwrap();
}

fn source_request() -> SkillSourceResolveRequest {
    SkillSourceResolveRequest {
        operation_id: Uuid::new_v4(),
        candidate_id: "example/skill/demo".into(),
    }
}

fn source_tree() -> serde_json::Value {
    let mut manifest = tree();
    manifest["_repositoryMetadata"] = serde_json::json!({"id":42,"full_name":"example/skill","html_url":"https://github.com/example/skill","default_branch":"feature/中文","private":false,"disabled":false});
    manifest
}

#[tokio::test]
async fn skill_source_resolve_checks_repository_then_lists_tree_without_guessing_directory() {
    let fixture = HttpFixture::start(source_tree(), HashMap::new(), "normal").await;
    let request = source_request();
    let view = resolve_source_from_api(&request, &fixture.client(), &fixture.root)
        .await
        .unwrap();
    assert_eq!(view.candidate_id, request.candidate_id);
    assert_eq!(view.directories.operation_id, request.operation_id);
    assert_eq!(
        view.directories.repository_url,
        "https://github.com/example/skill"
    );
    assert_eq!(view.directories.branch, "feature/中文");
    assert_eq!(view.directories.tree_sha, "c".repeat(40));
    assert_eq!(view.directories.directory_list, [""]);
    let request_list = fixture.request_list.lock().unwrap();
    assert_eq!(request_list.len(), 2);
    assert_eq!(request_list[0].0, "/repos/example/skill");
    assert!(
        request_list[1]
            .0
            .starts_with("/repos/example/skill/git/trees/feature%2F")
    );
}

#[tokio::test]
async fn skill_source_resolve_rejects_invalid_or_mismatched_repository_before_tree_request() {
    for (field, value) in [
        ("id", serde_json::json!(0)),
        ("full_name", serde_json::json!("other/skill")),
        (
            "html_url",
            serde_json::json!("https://github.com/example/skill?token=secret"),
        ),
        (
            "html_url",
            serde_json::json!("https://evil.example/example/skill"),
        ),
        ("private", serde_json::json!(true)),
        ("disabled", serde_json::json!(true)),
        ("default_branch", serde_json::json!("")),
        ("default_branch", serde_json::json!("../main")),
        ("default_branch", serde_json::json!("a".repeat(201))),
        ("id", serde_json::Value::Null),
    ] {
        let mut manifest = source_tree();
        manifest["_repositoryMetadata"][field] = value;
        let fixture = HttpFixture::start(manifest, HashMap::new(), "normal").await;
        assert!(
            resolve_source_from_api(&source_request(), &fixture.client(), &fixture.root)
                .await
                .is_err()
        );
        assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
    }
    for behavior in ["redirect", "metadata-duplicate", "metadata-error"] {
        let fixture = HttpFixture::start(source_tree(), HashMap::new(), behavior).await;
        let error = resolve_source_from_api(&source_request(), &fixture.client(), &fixture.root)
            .await
            .unwrap_err();
        assert!(matches!(
            error.code,
            ErrorCode::UpstreamRejected | ErrorCode::UnsupportedFormat
        ));
        assert!(!error.message.contains("private detail"));
        assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
    }
}

#[test]
fn skill_source_request_rejects_url_paths_and_unknown_fields() {
    for candidate_id in [
        "owner/repo/demo",
        "owner/repo/.",
        "owner/repo/..",
        "owner/repo/../demo",
        "owner/repo/demo%2fother",
        "owner/repo/demo?token=secret",
        "owner/repo/demo#path",
        "https://github.com/owner/repo",
        "owner/repo/demo\n",
        "owner/repo/with space",
        "owner/repo/",
    ] {
        let mut request = source_request();
        request.candidate_id = candidate_id.into();
        assert_eq!(
            request.validate().is_ok(),
            candidate_id == "owner/repo/demo"
        );
    }
    let mut request = source_request();
    request.operation_id = Uuid::nil();
    assert!(request.validate().is_err());
    assert!(serde_json::from_value::<SkillSourceResolveRequest>(serde_json::json!({"operationId":Uuid::new_v4(),"candidateId":"owner/repo/demo","apiRoot":"http://127.0.0.1"})).is_err());
}

#[tokio::test]
async fn skill_source_resolve_cancellation_stops_metadata_and_releases_shared_slot() {
    let runtime = SkillDirectoryRuntime::default();
    let request = source_request();
    let lease = runtime.reserve(request.operation_id).unwrap();
    let fixture = HttpFixture::start(source_tree(), HashMap::new(), "headers").await;
    let client = fixture.client();
    let resolving = resolve_source_from_api(&request, &client, &fixture.root);
    let cancel = async {
        fixture.started.notified().await;
        assert!(runtime.cancel(request.operation_id).unwrap());
    };
    let cancelled = async {
        tokio::select! { biased; _ = lease.cancel.cancelled() => true, _ = resolving => false }
    };
    let (_, was_cancelled) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(cancel, cancelled)
    })
    .await
    .unwrap();
    assert!(was_cancelled);
    drop(lease);
    assert!(!runtime.cancel(request.operation_id).unwrap());
    assert!(runtime.reserve(request.operation_id).is_ok());
    assert_eq!(fixture.request_list.lock().unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "需要 skills.sh/GitHub 公网 DNS/TLS；仅隔离目录安装，不执行 Skill"]
async fn skills_sh_search_source_review_and_snapshot_install_production_pipeline() {
    let directory = DirectoryFixture::new();
    tokio::time::timeout(Duration::from_secs(110), async {
        let found = crate::application::skill_search_service::SkillSearchService::search(
            SkillRemoteSearchRequest {
                operation_id: Uuid::new_v4(),
                source: SkillSearchSource::SkillsSh,
                query: "brand-guidelines".into(),
                page: 1,
                per_page: 10,
            },
        )
        .await
        .unwrap();
        let candidate = found
            .candidate_list
            .into_iter()
            .find(|item| item.repository_id == "anthropics/skills/brand-guidelines")
            .unwrap();
        let view = SkillInstallService::resolve_source(
            &SkillDirectoryRuntime::default(),
            SkillSourceResolveRequest {
                operation_id: Uuid::new_v4(),
                candidate_id: candidate.repository_id,
            },
        )
        .await
        .unwrap();
        assert!(
            view.directories
                .directory_list
                .iter()
                .any(|path| path == "skills/brand-guidelines")
        );
        let database = Database::open(&directory.paths).unwrap();
        let request = SkillInstallRequest {
            operation_id: Uuid::new_v4(),
            skill_id: Uuid::new_v4(),
            confirm: true,
            origin: SkillInstallOrigin::GithubRepository {
                repository_id: Uuid::new_v4(),
                repository_url: view.directories.repository_url,
                branch: view.directories.branch,
                repository_path: Some("skills/brand-guidelines".into()),
                expected_tree_sha: Some(view.directories.tree_sha.clone()),
            },
        };
        let installed = SkillInstallService::install(&database, &directory.paths, request.clone())
            .await
            .unwrap();
        assert_eq!(installed.installed_version, view.directories.tree_sha);
        assert_eq!(
            installed.repository_path.as_deref(),
            Some("skills/brand-guidelines")
        );
        drop(database);
        let reopened = Database::open(&directory.paths).unwrap();
        let replayed = SkillInstallService::install(&reopened, &directory.paths, request)
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(&installed).unwrap(),
            serde_json::to_value(&replayed).unwrap()
        );
        println!(
            "skills.sh 搜索→GitHub 来源审查→快照安装→重开重放：{}；树 {}；文件 {}",
            view.candidate_id, installed.installed_version, installed.file_count
        );
    })
    .await
    .unwrap();
}
