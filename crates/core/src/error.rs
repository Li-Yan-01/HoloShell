use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("SSH 错误：{0}")]
    Ssh(#[from] russh::Error),
    #[error("SFTP 错误：{0}")]
    Sftp(#[from] russh_sftp::client::error::Error),
    #[error("密钥错误：{0}")]
    Key(#[from] russh::keys::Error),
    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),
    #[error("数据格式错误：{0}")]
    Json(#[from] serde_json::Error),
    #[error("系统钥匙串错误：{0}")]
    Keyring(String),
    #[error("文件在打开后被改过")]
    Changed,
    #[error("连接超时")]
    Timeout,
    #[error("认证失败，请检查用户名和密码或密钥")]
    AuthFailed,
    #[error(
        "主机密钥与记录不一致，已拒绝连接（可能存在中间人攻击）。记录位于 {path} 第 {line} 行"
    )]
    HostKeyChanged { path: PathBuf, line: usize },
    #[error("未信任该主机密钥")]
    HostKeyRejected,
    #[error("暂不支持服务器使用主机证书")]
    HostCertificateUnsupported,
    #[error("已取消")]
    Cancelled,
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;
