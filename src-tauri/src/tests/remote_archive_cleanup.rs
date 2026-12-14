use crate::domain::{
    remote_archive_cleanup::RemoteArchiveCleanupRequest, remote_index::WebdavEtag,
};
use uuid::Uuid;

fn request() -> RemoteArchiveCleanupRequest {
    RemoteArchiveCleanupRequest {
        operation_id: Uuid::new_v4(),
        publication_operation_id: Uuid::new_v4(),
        expected_revision: 3,
        archive_sha256: "a".repeat(64),
        archive_size: 1024,
        expected_archive_etag: WebdavEtag::parse("\"archive-v3\"").expect("强 ETag"),
        confirm: true,
    }
}

#[test]
fn remote_cleanup_request_accepts_strong_identity_and_confirmation() {
    assert!(request().validate().is_ok());
}

#[test]
fn remote_cleanup_request_rejects_weak_etag_and_missing_confirmation() {
    let mut weak = request();
    weak.expected_archive_etag = WebdavEtag::parse("W/\"archive-v3\"").expect("弱 ETag");
    assert!(weak.validate().is_err());

    let mut unconfirmed = request();
    unconfirmed.confirm = false;
    assert!(unconfirmed.validate().is_err());
}

#[test]
fn remote_cleanup_request_rejects_reused_publication_operation_identity() {
    let mut reused = request();
    reused.operation_id = reused.publication_operation_id;
    assert!(reused.validate().is_err());
}
