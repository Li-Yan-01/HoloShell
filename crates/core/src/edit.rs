//! Opening a text file on the server and saving it again without changing
//! anything that was not edited: encoding, byte order mark, line endings,
//! permissions and owner stay as they were.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use encoding_rs::{Encoding, BIG5, GBK, UTF_8, WINDOWS_1252};
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::fs::File;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::session::Session;
use crate::sftp::keep_owner_and_mode;
use crate::{Error, Result};

/// Larger files are for downloading, not for editing here.
const LIMIT: u64 = 5 * 1024 * 1024;
const BOM: &[u8] = b"\xef\xbb\xbf";

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Charset {
    #[serde(rename = "UTF-8")]
    Utf8,
    #[serde(rename = "GBK")]
    Gbk,
    #[serde(rename = "Big5")]
    Big5,
    /// One character for each byte: whatever is not edited stays as it was,
    /// in a file that is in none of the above throughout.
    #[serde(rename = "bytes")]
    Bytes,
}

impl Charset {
    fn codec(self) -> &'static Encoding {
        match self {
            Self::Utf8 => UTF_8,
            Self::Gbk => GBK,
            Self::Big5 => BIG5,
            Self::Bytes => WINDOWS_1252,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextFile {
    /// With `\n` line endings if the file uses `\r\n` throughout; otherwise
    /// as it is, any `\r` included.
    pub text: String,
    pub encoding: Charset,
    pub bom: bool,
    pub crlf: bool,
    /// Tells whether the file has been changed since it was read.
    pub version: String,
}

fn version(bytes: &[u8]) -> String {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    format!("{}-{:x}", bytes.len(), hasher.finish())
}

fn encode_as(text: &str, charset: Charset) -> Option<Vec<u8>> {
    let (bytes, _, lossy) = charset.codec().encode(text);
    (!lossy).then(|| bytes.into_owned())
}

/// The text, if `charset` reads all of it and writes back the same bytes.
fn decode_as(bytes: &[u8], charset: Charset) -> Option<String> {
    let text = charset
        .codec()
        .decode_without_bom_handling_and_without_replacement(bytes)?;
    (encode_as(&text, charset)? == bytes).then(|| text.into_owned())
}

/// Reads `bytes` as `requested`, or as what they seem to be.
fn decode(bytes: &[u8], requested: Option<Charset>) -> Result<TextFile> {
    if bytes.contains(&0) {
        return Err(Error::Other("这是二进制文件，不能编辑".into()));
    }
    let bom = matches!(requested, None | Some(Charset::Utf8)) && bytes.starts_with(BOM);
    let body = if bom { &bytes[BOM.len()..] } else { bytes };
    let (encoding, mut text) = match requested {
        Some(charset) => {
            let text = decode_as(body, charset)
                .ok_or_else(|| Error::Other("这个编码无法完整读取该文件".into()))?;
            (charset, text)
        }
        // Big5 cannot be told from GBK, so it is only read when asked for.
        None => [Charset::Utf8, Charset::Gbk, Charset::Bytes]
            .into_iter()
            .find_map(|charset| Some((charset, decode_as(body, charset)?)))
            .ok_or_else(|| Error::Other("无法识别文件编码".into()))?,
    };
    let lines = text.matches('\n').count();
    let crlf = lines > 0 && text.matches("\r\n").count() == lines;
    if crlf {
        text = text.replace("\r\n", "\n");
    }
    Ok(TextFile {
        text,
        encoding,
        bom,
        crlf,
        version: version(bytes),
    })
}

fn encode(text: &str, encoding: Charset, bom: bool, crlf: bool) -> Result<Vec<u8>> {
    let text = if crlf {
        text.replace('\n', "\r\n")
    } else {
        text.to_owned()
    };
    let body = encode_as(&text, encoding).ok_or_else(|| {
        let odd = text
            .chars()
            .find(|c| encode_as(&c.to_string(), encoding).is_none());
        Error::Other(format!(
            "文件的编码写不下字符 “{}”，请改掉它后再保存",
            odd.unwrap_or('?')
        ))
    })?;
    Ok(if bom { [BOM, &body].concat() } else { body })
}

async fn read_bytes(sftp: &SftpSession, path: &str) -> Result<Vec<u8>> {
    let metadata = sftp.metadata(path).await?;
    if !metadata.file_type().is_file() {
        return Err(Error::Other("只能编辑普通文件".into()));
    }
    let too_large = || Error::Other("文件超过 5 MB，请下载后编辑".into());
    if metadata.len() > LIMIT {
        return Err(too_large());
    }
    // Bounded again while reading: the file may be growing.
    let mut bytes = Vec::new();
    sftp.open(path)
        .await?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > LIMIT {
        return Err(too_large());
    }
    Ok(bytes)
}

async fn open(
    sftp: &SftpSession,
    path: &str,
    flags: OpenFlags,
    mode: Option<u32>,
) -> std::result::Result<File, russh_sftp::client::error::Error> {
    let mut attributes = FileAttributes::empty();
    attributes.permissions = mode;
    sftp.open_with_flags_and_attributes(path, flags | OpenFlags::WRITE, attributes)
        .await
}

async fn fill(mut file: File, bytes: &[u8]) -> Result<()> {
    file.write_all(bytes).await?;
    file.shutdown().await?;
    Ok(())
}

/// Writes `bytes` into the file itself, and `old` back if that does not work.
async fn overwrite(sftp: &SftpSession, path: &str, bytes: &[u8], old: &[u8]) -> Result<()> {
    // Nothing has changed if the file cannot even be opened.
    let file = open(sftp, path, OpenFlags::TRUNCATE, None).await?;
    let Err(error) = fill(file, bytes).await else {
        return Ok(());
    };
    let restored = match open(sftp, path, OpenFlags::TRUNCATE, None).await {
        Ok(file) => fill(file, old).await.is_ok(),
        Err(_) => false,
    };
    Err(Error::Other(if restored {
        format!("写入失败，原内容已写回（{error}）")
    } else {
        format!("写入失败，服务器上的文件可能不完整，请不要关闭编辑器，恢复后再保存（{error}）")
    }))
}

/// Replaces the file in one step, so that nothing ever reads half of it.
/// `false`, with nothing changed, where that cannot be done: the folder takes
/// no new files, the owner cannot be kept, or the server has no such rename.
/// Anything else, a full disk for one, is an error: writing into the file
/// instead would destroy it.
async fn swap_in(sftp: &SftpSession, path: &str, bytes: &[u8]) -> Result<bool> {
    let old = sftp.symlink_metadata(path).await?;
    let mode = old.permissions.map(|mode| mode & 0o7777);
    let part = format!("{path}.part-{}", uuid::Uuid::new_v4().simple());
    let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE;
    let file = match open(sftp, &part, flags, mode).await {
        Ok(file) => file,
        Err(SftpError::Status(status)) if status.status_code == StatusCode::PermissionDenied => {
            return Ok(false);
        }
        Err(error) => return Err(error.into()),
    };
    let done = async {
        fill(file, bytes).await?;
        // Set again, as the server's umask applied on creation. Whether the
        // owner could be given is checked below.
        keep_owner_and_mode(sftp, &part, &old).await;
        let new = sftp.symlink_metadata(part.as_str()).await?;
        if (new.uid, new.gid) != (old.uid, old.gid) {
            return Ok(false);
        }
        Ok::<_, Error>(sftp.posix_rename(part.as_str(), path).await?)
    }
    .await;
    if !matches!(done, Ok(true)) {
        let _ = sftp.remove_file(part.as_str()).await;
    }
    done
}

impl Session {
    pub async fn read_text(&self, path: &str, encoding: Option<Charset>) -> Result<TextFile> {
        let sftp = self.sftp_session().await?;
        decode(&read_bytes(&sftp, path).await?, encoding)
    }

    /// Saves `text` over `path` and returns the new version. With `expected`,
    /// a file changed by someone else in the meantime is left alone. With
    /// `backup`, the old content is first kept in a file of that suffix.
    #[allow(clippy::too_many_arguments)]
    pub async fn write_text(
        &self,
        path: &str,
        text: &str,
        encoding: Charset,
        bom: bool,
        crlf: bool,
        expected: Option<&str>,
        backup: Option<&str>,
    ) -> Result<String> {
        let bytes = encode(text, encoding, bom, crlf)?;
        let sftp = self.sftp_session().await?;
        // The file a link points to is the one written.
        let target = sftp.canonicalize(path).await?;
        let old = read_bytes(&sftp, &target).await?;
        if expected.is_some_and(|expected| expected != version(&old)) {
            return Err(Error::Changed);
        }
        if let Some(suffix) = backup {
            let mode = sftp.metadata(target.as_str()).await?.permissions;
            let flags = OpenFlags::CREATE | OpenFlags::EXCLUDE;
            let copy = format!("{target}{suffix}");
            fill(open(&sftp, &copy, flags, mode.map(|m| m & 0o7777)).await?, &old).await?;
        }
        if !swap_in(&sftp, &target, &bytes).await? {
            overwrite(&sftp, &target, &bytes, &old).await?;
        }
        Ok(version(&bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(bytes: &[u8]) -> TextFile {
        let file = decode(bytes, None).unwrap();
        let written = encode(&file.text, file.encoding, file.bom, file.crlf).unwrap();
        assert_eq!(written, bytes);
        file
    }

    #[test]
    fn keeps_encoding_and_line_endings() {
        let file = roundtrip("local a = \"石器\"\n".as_bytes());
        assert_eq!(file.encoding, Charset::Utf8);
        assert!(!file.bom && !file.crlf);

        let file = roundtrip(b"\xef\xbb\xbfa\r\nb\r\n");
        assert!(file.bom && file.crlf);
        assert_eq!(file.text, "a\nb\n");

        // "中文" in GBK.
        let file = roundtrip(b"-- \xd6\xd0\xce\xc4\r\n");
        assert_eq!(file.encoding, Charset::Gbk);
        assert_eq!(file.text, "-- 中文\n");

        // Mixed line endings are left exactly as they are.
        let file = roundtrip(b"a\r\nb\nc\r");
        assert!(!file.crlf);
        assert_eq!(file.text, "a\r\nb\nc\r");

        // Neither UTF-8 nor GBK: every byte survives.
        let file = roundtrip(b"x=1 -- \xff\x81\x20\n");
        assert_eq!(file.encoding, Charset::Bytes);
        assert_eq!(roundtrip(&(1..=255).collect::<Vec<u8>>()).encoding, Charset::Bytes);
    }

    #[test]
    fn refuses_what_it_would_damage() {
        assert!(decode(b"\x7fELF\0\0", None).is_err());
        assert!(decode(b"\xff\x81 ", Some(Charset::Utf8)).is_err());
        let error = encode("a 😀", Charset::Gbk, false, false).unwrap_err();
        assert!(error.to_string().contains('😀'), "{error}");
        assert!(encode("中", Charset::Bytes, false, false).is_err());
        assert_eq!(
            decode(b"\xa4\xa4", Some(Charset::Big5)).unwrap().text,
            "中"
        );
    }
}
