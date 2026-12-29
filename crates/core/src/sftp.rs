//! File listing and transfers over the SFTP subsystem.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::UNIX_EPOCH;

use futures_util::stream::{self, StreamExt, TryStreamExt};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

use crate::session::Session;
use crate::{Error, Result};

/// The largest write OpenSSH accepts in one request.
const CHUNK: usize = 255 * 1024;
/// Small files spend their time waiting for replies, so several go at once.
const PARALLEL_FILES: usize = 12;

fn sftp_config() -> russh_sftp::client::Config {
    russh_sftp::client::Config {
        // Bytes in flight set the speed on a distant server: the defaults allow
        // 16 writes of 32 KiB, which is 10 MB/s at a 50 ms round trip.
        max_write_packet_len: 256 * 1024,
        max_concurrent_reads: 32,
        // With that much queued, a slow link needs longer than 10 seconds.
        request_timeout_secs: 60,
        ..Default::default()
    }
}

/// The SFTP session of a connection, opened on first use and again if the
/// server's end of it goes away while the connection stays.
pub(crate) struct Cached {
    session: Arc<SftpSession>,
    ended: Arc<AtomicBool>,
}

/// Notes when the stream under an SFTP session ends.
struct Watched<S> {
    stream: S,
    ended: Arc<AtomicBool>,
}

impl<S: AsyncRead + Unpin> AsyncRead for Watched<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let (before, room) = (buffer.filled().len(), buffer.remaining());
        let read = Pin::new(&mut self.stream).poll_read(cx, buffer);
        let over = match &read {
            Poll::Ready(Ok(())) => room > 0 && buffer.filled().len() == before,
            Poll::Ready(Err(_)) => true,
            Poll::Pending => false,
        };
        if over {
            self.ended.store(true, Ordering::Relaxed);
        }
        read
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Watched<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let written = Pin::new(&mut self.stream).poll_write(cx, data);
        if matches!(written, Poll::Ready(Err(_))) {
            self.ended.store(true, Ordering::Relaxed);
        }
        written
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// Gives `path` the owner, group and mode of the file it is to replace. Only
/// root can hand a file to someone else; others can still keep the group.
pub(crate) async fn keep_owner_and_mode(sftp: &SftpSession, path: &str, old: &FileAttributes) {
    let mut owner = FileAttributes::empty();
    owner.uid = old.uid;
    owner.gid = old.gid;
    let mut mode = FileAttributes::empty();
    mode.permissions = old.permissions.map(|mode| mode & 0o7777);
    // Owner first, as changing it clears the set-ID bits of the mode. Sent
    // together: the server takes them in order.
    let (given, _) = tokio::join!(
        sftp.set_metadata(path, owner.clone()),
        sftp.set_metadata(path, mode.clone())
    );
    if given.is_err() {
        if let Ok(own) = sftp.symlink_metadata(path).await {
            owner.uid = own.uid;
            let _ = sftp.set_metadata(path, owner).await;
            let _ = sftp.set_metadata(path, mode).await;
        }
    }
}

/// Adds up the progress of files moving side by side. When one fails or the
/// user cancels, `stop` tells the others to give up and clean up after
/// themselves.
struct Tracker<'a, P> {
    state: Mutex<(FolderProgress, P)>,
    cancel: &'a AtomicBool,
    stop: AtomicBool,
    failure: Mutex<Option<String>>,
}

impl<'a, P: FnMut(&FolderProgress)> Tracker<'a, P> {
    fn new(total: u64, files: usize, cancel: &'a AtomicBool, mut report: P) -> Self {
        let state = FolderProgress {
            total,
            files,
            ..Default::default()
        };
        report(&state);
        Self {
            state: Mutex::new((state, report)),
            cancel,
            stop: AtomicBool::new(false),
            failure: Mutex::new(None),
        }
    }

    fn update(&self, change: impl FnOnce(&mut FolderProgress)) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (state, report) = &mut *guard;
        change(state);
        report(state);
    }

    fn halted(&self) -> bool {
        if self.cancel.load(Ordering::Relaxed) {
            self.stop.store(true, Ordering::Relaxed);
        }
        self.stop.load(Ordering::Relaxed)
    }

    fn start(&self, file: &str) -> bool {
        if self.halted() {
            return false;
        }
        self.update(|state| state.current = file.to_owned());
        true
    }

    /// `before` is what this file had reported so far.
    fn advance(&self, before: &mut u64, done: u64) {
        self.halted();
        let added = done.saturating_sub(*before);
        *before = done;
        self.update(|state| state.done += added);
    }

    fn finish(&self, file: &str, result: Result<()>) {
        match result {
            Ok(()) => self.update(|state| state.files_done += 1),
            Err(Error::Cancelled) => {}
            Err(error) => {
                self.stop.store(true, Ordering::Relaxed);
                let mut failure = self.failure.lock().unwrap_or_else(|e| e.into_inner());
                failure.get_or_insert_with(|| format!("{file}：{error}"));
            }
        }
    }

    fn outcome(&self) -> Result<()> {
        let failure = self.failure.lock().unwrap_or_else(|e| e.into_inner());
        match failure.as_ref() {
            Some(message) => Err(Error::Other(message.clone())),
            None if self.halted() => Err(Error::Cancelled),
            None => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// Seconds since the Unix epoch.
    pub modified: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct Listing {
    /// Canonical path of the listed directory.
    pub path: String,
    pub entries: Vec<FileEntry>,
}

/// Progress of a folder upload, over all of its files.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderProgress {
    pub done: u64,
    pub total: u64,
    pub files_done: usize,
    pub files: usize,
    /// Path of the file being sent, relative to the folder.
    pub current: String,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct FolderSummary {
    pub files: usize,
    /// Entries left out: links to folders, special files, unreadable names.
    pub skipped: usize,
}

/// What a local folder contains, as `/`-separated paths relative to it.
#[derive(Default)]
struct Tree {
    /// Parents come before their children.
    folders: Vec<String>,
    files: Vec<(String, u64)>,
    skipped: usize,
}

fn scan(root: &Path) -> std::io::Result<Tree> {
    let mut tree = Tree::default();
    let mut pending = vec![(root.to_owned(), String::new())];
    while let Some((folder, prefix)) = pending.pop() {
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                tree.skipped += 1;
                continue;
            };
            // Finder's own bookkeeping, of no use on a server.
            if name == ".DS_Store" {
                continue;
            }
            let relative = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let kind = entry.file_type()?;
            if kind.is_dir() {
                tree.folders.push(relative.clone());
                pending.push((entry.path(), relative));
                continue;
            }
            // Links to files are sent as files. Links to folders are not
            // followed, since they can form loops.
            match std::fs::metadata(entry.path()) {
                Ok(metadata) if metadata.is_file() => tree.files.push((relative, metadata.len())),
                _ => tree.skipped += 1,
            }
        }
    }
    tree.files.sort();
    Ok(tree)
}

/// What is at a remote path, asked before deleting it.
#[derive(Debug, Serialize, PartialEq)]
pub struct Contents {
    pub kind: Kind,
    /// Files and links inside a folder, at any depth.
    pub files: usize,
    pub folders: usize,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Folder,
    File,
    Link,
    /// Sockets, pipes and devices.
    Other,
}

struct RemoteEntry {
    /// Relative to the walked folder.
    path: String,
    kind: Kind,
    size: u64,
}

/// A name from the server is used to build local and remote paths, so it must
/// be a single ordinary path component.
fn plain_name(name: &str) -> bool {
    let separators: &[char] = if cfg!(windows) {
        &['/', '\\', ':', '\0']
    } else {
        &['/', '\0']
    };
    !matches!(name, "" | "." | "..") && !name.contains(separators)
}

/// Refuses paths whose removal is all but certainly a mistake.
fn check_removable(path: &str, kind: Kind) -> Result<()> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if !path.starts_with('/') || parts.iter().any(|p| matches!(*p, "." | "..")) {
        return Err(Error::Other(format!("路径无效：{path}")));
    }
    if parts.is_empty() || (parts.len() == 1 && kind == Kind::Folder) {
        return Err(Error::Other(format!(
            "出于安全考虑，不支持删除根目录或一级目录：{path}"
        )));
    }
    Ok(())
}

fn stopped(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

pub fn join(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

impl Session {
    pub(crate) async fn sftp_session(&self) -> Result<Arc<SftpSession>> {
        let mut slot = self.sftp.lock().await;
        if let Some(cached) = slot.as_ref() {
            if !cached.ended.load(Ordering::Relaxed) {
                return Ok(cached.session.clone());
            }
        }
        let channel = self.open_channel().await?;
        channel.request_subsystem(true, "sftp").await?;
        let ended = Arc::new(AtomicBool::new(false));
        let stream = Watched {
            stream: channel.into_stream(),
            ended: ended.clone(),
        };
        let session = Arc::new(SftpSession::new_with_config(stream, sftp_config()).await?);
        *slot = Some(Cached {
            session: session.clone(),
            ended,
        });
        Ok(session)
    }

    /// An empty `path` lists the login directory.
    pub async fn list_dir(&self, path: &str) -> Result<Listing> {
        let sftp = self.sftp_session().await?;
        let requested = if path.is_empty() { "." } else { path };
        // Sent together: listing does not wait for the canonical name.
        let (canonical, listing) =
            tokio::join!(sftp.canonicalize(requested), sftp.read_dir(requested));
        let path = canonical?;
        let lookups: Vec<_> = listing?
            .map(|entry| {
                let (sftp, path) = (&sftp, &path);
                async move {
                    let name = entry.file_name();
                    let mut metadata = entry.metadata();
                    // Follow symlinks so that links to directories can be opened.
                    if metadata.file_type().is_symlink() {
                        if let Ok(target) = sftp.metadata(join(path, &name)).await {
                            metadata = target;
                        }
                    }
                    FileEntry {
                        name,
                        is_dir: metadata.file_type().is_dir(),
                        size: metadata.len(),
                        modified: metadata
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                            .map(|d| d.as_secs()),
                    }
                }
            })
            .collect();
        let mut entries: Vec<FileEntry> = stream::iter(lookups).buffered(32).collect().await;
        entries.sort_by_cached_key(|entry| (!entry.is_dir, entry.name.to_lowercase()));
        Ok(Listing { path, entries })
    }

    pub async fn remote_exists(&self, path: &str) -> Result<bool> {
        Ok(self.sftp_session().await?.try_exists(path).await?)
    }

    /// What `path` itself is; a link is not followed.
    async fn kind_of(&self, path: &str) -> Result<Kind> {
        let kind = self
            .sftp_session()
            .await?
            .symlink_metadata(path)
            .await?
            .file_type();
        Ok(if kind.is_symlink() {
            Kind::Link
        } else if kind.is_dir() {
            Kind::Folder
        } else if kind.is_file() {
            Kind::File
        } else {
            Kind::Other
        })
    }

    /// Everything under `root`, parents before their children. Links are
    /// reported, never followed. The flag counts entries with unusable names.
    async fn walk(&self, root: &str, cancel: &AtomicBool) -> Result<(Vec<RemoteEntry>, usize)> {
        let sftp = self.sftp_session().await?;
        let mut entries = Vec::new();
        let mut unusable = 0;
        // One depth at a time, so that several folders are read side by side.
        let mut level = vec![String::new()];
        while !level.is_empty() {
            let listings: Vec<_> = level
                .drain(..)
                .map(|prefix| {
                    let sftp = &sftp;
                    async move {
                        stopped(cancel)?;
                        let folder = if prefix.is_empty() {
                            root.to_owned()
                        } else {
                            join(root, &prefix)
                        };
                        Ok::<_, Error>((prefix, sftp.read_dir(folder).await?))
                    }
                })
                .collect();
            let listings: Vec<_> = stream::iter(listings)
                .buffered(PARALLEL_FILES)
                .try_collect()
                .await?;
            let mut folders = Vec::new();
            for (prefix, listing) in listings {
                for entry in listing {
                    let name = entry.file_name();
                    if !plain_name(&name) {
                        unusable += 1;
                        continue;
                    }
                    let path = if prefix.is_empty() {
                        name
                    } else {
                        format!("{prefix}/{name}")
                    };
                    let metadata = entry.metadata();
                    let listed = metadata.file_type();
                    let kind = if listed.is_symlink() {
                        Kind::Link
                    } else if listed.is_dir() {
                        folders.push(path);
                        continue;
                    } else if listed.is_file() {
                        Kind::File
                    } else {
                        Kind::Other
                    };
                    entries.push(RemoteEntry {
                        path,
                        kind,
                        size: metadata.len(),
                    });
                }
            }
            // Asked again: a server that reports links as folders must not
            // lead a removal outside of `root`.
            let checks: Vec<_> = folders
                .into_iter()
                .map(|path| async move {
                    stopped(cancel)?;
                    let kind = self.kind_of(&join(root, &path)).await?;
                    Ok::<_, Error>((path, kind))
                })
                .collect();
            let checked: Vec<_> = stream::iter(checks)
                .buffered(PARALLEL_FILES)
                .try_collect()
                .await?;
            for (path, kind) in checked {
                if kind == Kind::Folder {
                    level.push(path.clone());
                }
                entries.push(RemoteEntry {
                    path,
                    kind,
                    size: 0,
                });
            }
        }
        Ok((entries, unusable))
    }

    pub async fn inspect(&self, path: &str, cancel: &AtomicBool) -> Result<Contents> {
        let kind = self.kind_of(path).await?;
        check_removable(path, kind)?;
        let mut contents = Contents {
            kind,
            files: 0,
            folders: 0,
        };
        if kind == Kind::Folder {
            for entry in self.walk(path, cancel).await?.0 {
                match entry.kind {
                    Kind::Folder => contents.folders += 1,
                    _ => contents.files += 1,
                }
            }
        }
        Ok(contents)
    }

    /// Deletes a file, a link (not what it points to) or a whole folder.
    /// There is no way back; what is already gone stays gone when cancelled.
    pub async fn remove(
        &self,
        path: &str,
        cancel: &AtomicBool,
        mut progress: impl FnMut(&FolderProgress) + Send,
    ) -> Result<()> {
        let sftp = self.sftp_session().await?;
        let kind = self.kind_of(path).await?;
        check_removable(path, kind)?;
        if kind != Kind::Folder {
            stopped(cancel)?;
            return Ok(sftp.remove_file(path).await?);
        }
        let (entries, unusable) = self.walk(path, cancel).await?;
        if unusable > 0 {
            return Err(Error::Other(
                "文件夹里有名称异常的项目，未删除任何内容".into(),
            ));
        }
        let mut state = FolderProgress {
            files: entries.len() + 1,
            ..Default::default()
        };
        // Everything that is not a folder, then folders from the deepest up:
        // each group at once, and only then the next.
        let depth = |entry: &RemoteEntry| entry.path.matches('/').count();
        let (mut folders, files): (Vec<_>, Vec<_>) = entries
            .into_iter()
            .partition(|entry| entry.kind == Kind::Folder);
        folders.sort_by_key(|entry| std::cmp::Reverse(depth(entry)));
        let mut groups = vec![files];
        for folder in folders {
            match groups.last_mut() {
                Some(group)
                    if group
                        .first()
                        .is_some_and(|f| f.kind == Kind::Folder && depth(f) == depth(&folder)) =>
                {
                    group.push(folder)
                }
                _ => groups.push(vec![folder]),
            }
        }
        for group in &groups {
            let jobs: Vec<_> = group
                .iter()
                .map(|entry| {
                    let sftp = &sftp;
                    async move {
                        // Looked at as each one starts: what has not started
                        // when the user stops is kept.
                        stopped(cancel)?;
                        let target = join(path, &entry.path);
                        let removed = if entry.kind == Kind::Folder {
                            sftp.remove_dir(target).await
                        } else {
                            sftp.remove_file(target).await
                        };
                        removed.map_err(|error| {
                            Error::Other(format!("{}：{error}", entry.path))
                        })?;
                        Ok::<_, Error>(&entry.path)
                    }
                })
                .collect();
            let mut removing = stream::iter(jobs).buffer_unordered(PARALLEL_FILES);
            while let Some(removed) = removing.next().await {
                state.current = removed?.clone();
                state.files_done += 1;
                progress(&state);
            }
        }
        stopped(cancel)?;
        sftp.remove_dir(path).await?;
        state.files_done += 1;
        progress(&state);
        Ok(())
    }

    /// Downloads the contents of the folder `remote` into `local`. An existing
    /// folder is merged into: same-named files are replaced, others are kept.
    pub async fn download_folder(
        &self,
        remote: &str,
        local: &Path,
        cancel: &AtomicBool,
        progress: impl FnMut(&FolderProgress) + Send,
    ) -> Result<FolderSummary> {
        let sftp = self.sftp_session().await?;
        let (entries, mut skipped) = self.walk(remote, cancel).await?;
        let mut folders = Vec::new();
        let mut files = Vec::new();
        // macOS and Windows disks usually ignore case, so two remote names can
        // be one local file.
        let ignores_case = cfg!(any(target_os = "macos", windows));
        let mut taken = HashSet::new();
        for entry in entries {
            if ignores_case && !taken.insert(entry.path.to_lowercase()) {
                skipped += 1;
                continue;
            }
            match entry.kind {
                Kind::Folder => folders.push(entry.path),
                Kind::File => files.push((entry.path, entry.size)),
                // A link to a file is fetched as that file.
                Kind::Link => match sftp.metadata(join(remote, &entry.path)).await {
                    Ok(target) if target.file_type().is_file() => {
                        files.push((entry.path, target.len()))
                    }
                    _ => skipped += 1,
                },
                Kind::Other => skipped += 1,
            }
        }
        folders.sort();
        files.sort();

        let total = files.iter().map(|(_, size)| size).sum();
        let tracker = Tracker::new(total, files.len(), cancel, progress);
        tokio::fs::create_dir_all(local).await?;
        for folder in &folders {
            tokio::fs::create_dir_all(local.join(folder)).await?;
        }
        let jobs: Vec<_> = files
            .iter()
            .map(|(relative, _)| {
                let tracker = &tracker;
                async move {
                    if !tracker.start(relative) {
                        return;
                    }
                    let mut received = 0;
                    let (from, to) = (join(remote, relative), local.join(relative));
                    let result = self
                        .fetch(&from, &to, false, &tracker.stop, |done, _| {
                            tracker.advance(&mut received, done)
                        })
                        .await;
                    tracker.finish(relative, result);
                }
            })
            .collect();
        stream::iter(jobs)
            .buffer_unordered(PARALLEL_FILES)
            .collect::<Vec<()>>()
            .await;
        tracker.outcome()?;
        Ok(FolderSummary {
            files: files.len(),
            skipped,
        })
    }

    /// Creates a folder, accepting one that is already there.
    async fn ensure_dir(&self, path: &str) -> Result<()> {
        let sftp = self.sftp_session().await?;
        // Created first: asking beforehand costs a round trip for every folder.
        let Err(error) = sftp.create_dir(path).await else {
            return Ok(());
        };
        match sftp.metadata(path).await {
            Ok(metadata) if metadata.file_type().is_dir() => Ok(()),
            Ok(_) => Err(Error::Other(format!("{path} 已存在且不是文件夹"))),
            Err(_) => Err(error.into()),
        }
    }

    /// Uploads the contents of `local` into the folder `remote`. An existing
    /// folder is merged into: same-named files are replaced, others are kept.
    /// Files already sent stay when the upload fails or is cancelled.
    pub async fn upload_folder(
        &self,
        local: &Path,
        remote: &str,
        cancel: &AtomicBool,
        progress: impl FnMut(&FolderProgress) + Send,
    ) -> Result<FolderSummary> {
        let root = local.to_owned();
        let tree = tokio::task::spawn_blocking(move || scan(&root))
            .await
            .map_err(|e| Error::Other(format!("读取文件夹失败：{e}")))??;
        let total = tree.files.iter().map(|(_, size)| size).sum();
        let tracker = Tracker::new(total, tree.files.len(), cancel, progress);

        stopped(cancel)?;
        self.ensure_dir(remote).await?;
        // Folders of one depth at a time, so that parents exist first.
        let mut levels: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for folder in &tree.folders {
            let depth = folder.matches('/').count();
            levels.entry(depth).or_default().push(join(remote, folder));
        }
        for level in levels.values() {
            stopped(cancel)?;
            let jobs: Vec<_> = level.iter().map(|path| self.ensure_dir(path)).collect();
            stream::iter(jobs)
                .buffer_unordered(PARALLEL_FILES)
                .try_collect::<Vec<()>>()
                .await?;
        }

        let jobs: Vec<_> = tree
            .files
            .iter()
            .map(|(relative, _)| {
                let tracker = &tracker;
                async move {
                    if !tracker.start(relative) {
                        return;
                    }
                    let mut sent = 0;
                    let (from, to) = (local.join(relative), join(remote, relative));
                    let result = self
                        .upload(&from, &to, &tracker.stop, |done, _| {
                            tracker.advance(&mut sent, done)
                        })
                        .await;
                    tracker.finish(relative, result);
                }
            })
            .collect();
        stream::iter(jobs)
            .buffer_unordered(PARALLEL_FILES)
            .collect::<Vec<()>>()
            .await;
        tracker.outcome()?;
        Ok(FolderSummary {
            files: tree.files.len(),
            skipped: tree.skipped,
        })
    }

    /// Downloads into a `.part` file that replaces `local` only when complete.
    pub async fn download(
        &self,
        remote: &str,
        local: &Path,
        cancel: &AtomicBool,
        progress: impl FnMut(u64, u64) + Send,
    ) -> Result<()> {
        self.fetch(remote, local, true, cancel, progress).await
    }

    /// `durable` waits until the file is on the disk. That takes long, so it is
    /// done for a file asked for by itself, not for each file of a folder.
    async fn fetch(
        &self,
        remote: &str,
        local: &Path,
        durable: bool,
        cancel: &AtomicBool,
        progress: impl FnMut(u64, u64) + Send,
    ) -> Result<()> {
        let sftp = self.sftp_session().await?;
        let (metadata, source) = tokio::join!(sftp.metadata(remote), sftp.open(remote));
        let (metadata, mut source) = (metadata?, source?);
        let total = metadata.len();
        let part = part_path(local);
        let result = async {
            let mut target = tokio::fs::File::create(&part).await?;
            copy(&mut source, &mut target, total, cancel, progress).await?;
            if durable {
                target.sync_all().await?;
            } else {
                // Errors of writes still under way come out here.
                target.flush().await?;
            }
            #[cfg(unix)]
            if let Some(mode) = metadata.permissions {
                use std::os::unix::fs::PermissionsExt;
                // Always readable and writable by the person who fetched it.
                let permissions = std::fs::Permissions::from_mode(mode & 0o777 | 0o600);
                target.set_permissions(permissions).await?;
            }
            tokio::fs::rename(&part, local).await?;
            Ok(())
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&part).await;
        }
        result
    }

    /// Uploads under a temporary name, so a cancelled or failed transfer
    /// leaves an existing remote file untouched.
    pub async fn upload(
        &self,
        local: &Path,
        remote: &str,
        cancel: &AtomicBool,
        progress: impl FnMut(u64, u64) + Send,
    ) -> Result<()> {
        let sftp = self.sftp_session().await?;
        let mut source = tokio::fs::File::open(local).await?;
        let total = source.metadata().await?.len();
        // A new file gets the local permissions, as with `scp`, so that
        // scripts stay executable.
        #[allow(unused_mut)]
        let mut attributes = FileAttributes::empty();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = source.metadata().await?.permissions().mode();
            attributes.permissions = Some(mode & 0o777);
        }
        let create = |part: String| {
            sftp.open_with_flags_and_attributes(
                part,
                OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
                attributes.clone(),
            )
        };
        let part_of = |file: &str| format!("{file}.part-{}", uuid::Uuid::new_v4().simple());

        let mut remote = remote.to_owned();
        let mut part = part_of(&remote);
        // Sent together, to save a round trip per file.
        let (found, mut target) =
            tokio::join!(sftp.symlink_metadata(remote.as_str()), create(part.clone()));
        let mut existing = found.ok();
        if existing.as_ref().is_some_and(|m| m.file_type().is_symlink()) {
            // Renaming over a link would replace the link: the file it points
            // to is the one to write.
            if let Ok(mut unused) = target {
                let _ = unused.shutdown().await;
                let _ = sftp.remove_file(part.as_str()).await;
            }
            remote = sftp.canonicalize(remote.as_str()).await?;
            existing = Some(sftp.metadata(remote.as_str()).await?);
            part = part_of(&remote);
            target = create(part.clone()).await;
        }

        // Set when the part is the only copy of the new content left.
        let mut keep_part = false;
        let result = async {
            let mut target = target?;
            copy(&mut source, &mut target, total, cancel, progress).await?;
            target.shutdown().await?;
            if let Some(old) = existing {
                keep_owner_and_mode(&sftp, &part, &old).await;
                if !sftp.posix_rename(part.as_str(), remote.as_str()).await? {
                    // No rename that replaces: the old file is moved aside, not
                    // deleted, until the new one is in its place.
                    let aside = format!("{remote}.old-{}", uuid::Uuid::new_v4().simple());
                    sftp.rename(remote.as_str(), aside.as_str()).await?;
                    if let Err(error) = sftp.rename(part.as_str(), remote.as_str()).await {
                        if sftp.rename(aside.as_str(), remote.as_str()).await.is_err() {
                            keep_part = true;
                            return Err(Error::Other(format!(
                                "替换失败（{error}）。原文件在 {aside}，新内容在 {part}"
                            )));
                        }
                        return Err(error.into());
                    }
                    let _ = sftp.remove_file(aside).await;
                }
            } else {
                sftp.rename(part.as_str(), remote.as_str()).await?;
            }
            Ok(())
        }
        .await;
        if result.is_err() && !keep_part {
            let _ = sftp.remove_file(part.as_str()).await;
        }
        result
    }
}

fn part_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

async fn copy<R, W>(
    source: &mut R,
    target: &mut W,
    total: u64,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64, u64),
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = vec![0; CHUNK];
    let mut done = 0;
    progress(done, total);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        let n = source.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        target.write_all(&buffer[..n]).await?;
        done += n as u64;
        progress(done, total);
        // Asking for the end of the file would cost one more round trip.
        if total > 0 && done >= total {
            break;
        }
    }
    target.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_names_cannot_leave_their_folder() {
        for name in ["", ".", "..", "a/b", "../etc", "a\0b"] {
            assert!(!plain_name(name), "{name:?}");
        }
        for name in ["a", ".env", "数据 file.txt", "..."] {
            assert!(plain_name(name), "{name:?}");
        }
    }

    #[test]
    fn refuses_to_remove_top_level_folders() {
        for path in [
            "/",
            "//",
            "/home",
            "/etc/",
            "relative/x",
            "/home/a/../../etc",
        ] {
            assert!(check_removable(path, Kind::Folder).is_err(), "{path}");
        }
        assert!(check_removable("/home/demo", Kind::Folder).is_ok());
        assert!(check_removable("/notes.txt", Kind::File).is_ok());
    }
}
