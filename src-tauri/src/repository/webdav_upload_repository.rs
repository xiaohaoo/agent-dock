use super::Database;
#[cfg(test)]
use crate::domain::remote_index::{PublicationJournal, RemoteHead, RemotePublicationPlan};
use crate::domain::{CommandError, snapshot_read::SnapshotReadKind, webdav_upload::*};
use uuid::Uuid;

// 旧 WebDAV 调用只委托其协议，不接受 S3 的审查或操作 ID。
impl Database {
    #[cfg(test)]
    pub(crate) fn webdav_upload_begin(
        &self,
        request: &WebdavUploadRequest,
    ) -> Result<Option<RemoteHead>, CommandError> {
        self.snapshot_upload_begin(request, SnapshotReadKind::Webdav)
    }
    #[cfg(test)]
    pub(crate) fn webdav_upload_promote(
        &self,
        request: &WebdavUploadRequest,
        plan: &RemotePublicationPlan,
    ) -> Result<PublicationJournal, CommandError> {
        self.snapshot_upload_promote(request, SnapshotReadKind::Webdav, plan)
    }
    #[cfg(test)]
    pub(crate) fn webdav_upload_prepare_failed(
        &self,
        id: Uuid,
        error: &CommandError,
    ) -> Result<(), CommandError> {
        self.snapshot_upload_prepare_failed(id, error)
    }
    pub(crate) fn webdav_upload_view(&self, id: Uuid) -> Result<WebdavUploadView, CommandError> {
        self.snapshot_upload_view(id, SnapshotReadKind::Webdav)
    }
    pub(crate) fn pending_webdav_uploads(&self) -> Result<Vec<WebdavUploadView>, CommandError> {
        self.pending_snapshot_uploads(SnapshotReadKind::Webdav)
    }
    pub(crate) fn recover_webdav_upload_preparations(&self) -> Result<usize, CommandError> {
        self.recover_snapshot_upload_preparations()
    }
}
