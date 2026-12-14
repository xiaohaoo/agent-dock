// 保留既有 WebDAV 调用方名称；两种传输共用相同的版本审查和下载授权结构。
pub(crate) use super::snapshot_read::{
    SnapshotDownloadRequest as WebdavSnapshotDownloadRequest,
    SnapshotRequest as WebdavSnapshotRequest, SnapshotReview as WebdavSnapshotReview,
};
