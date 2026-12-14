// WebDAV 入口保持兼容，协议共用实现集中在远端发布服务。
pub(crate) use super::remote_publication_service::RemotePublicationService as WebdavPublicationService;
