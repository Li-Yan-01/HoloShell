//! End-to-end tests against a real OpenSSH server.
//! Run them with `scripts/test-openssh.sh`, which starts a throwaway `sshd`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use holoshell_core::edit::Charset;
use holoshell_core::hosts::{AuthMethod, Host};
use holoshell_core::session::{HostKeyPolicy, Session};
use holoshell_core::sftp::{join, Kind};
use holoshell_core::Error;
use russh::ChannelMsg;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} not set; use scripts/test-openssh.sh"))
}

fn host(key: String) -> Host {
    Host {
        id: "test".into(),
        name: "test".into(),
        address: "127.0.0.1".into(),
        port: env("HS_TEST_PORT").parse().unwrap(),
        username: env("HS_TEST_USER"),
        auth: AuthMethod::Key { path: key },
        location: None,
        located_address: None,
        lan: false,
    }
}

fn policy(dir: &std::path::Path, accept: bool, prompts: Arc<AtomicUsize>) -> HostKeyPolicy {
    HostKeyPolicy {
        app_known_hosts: dir.join("known_hosts"),
        user_known_hosts: None,
        prompt: Arc::new(move |_| {
            prompts.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move { accept })
        }),
    }
}

/// A connection to the server whose port is in the variable `port`.
async fn connect_to(port: &str, dir: &std::path::Path) -> Session {
    let mut host = host(env("HS_TEST_KEY"));
    host.port = env(port).parse().unwrap();
    Session::connect(&host, None, policy(dir, true, Arc::default()))
        .await
        .unwrap()
}

/// The names in a folder, sorted.
fn names(folder: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Larger than any file the "full" server lets be written.
fn too_big() -> String {
    "-- 0123456789012345678901234567890123456789\n".repeat(70_000)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running sshd"]
async fn a_failed_save_leaves_the_file_as_it_was() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let session = connect_to("HS_TEST_PORT_FULL", dir.path()).await;

    // The copy to be swapped in cannot be written: the file is not touched.
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().canonicalize().unwrap();
    let file = folder.join("item.lua");
    let old = too_big();
    std::fs::write(&file, &old).unwrap();
    let saved = session
        .write_text(file.to_str().unwrap(), &format!("{old}x = 1\n"), Charset::Utf8, false, false, None, None)
        .await;
    assert!(saved.is_err());
    assert!(std::fs::read_to_string(&file).unwrap() == old, "the file was damaged");
    assert_eq!(names(&folder), ["item.lua"]);

    // Where only writing into the file itself is possible, the old content is
    // put back when that fails.
    std::fs::write(&file, "x = 1\n").unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    let saved = session
        .write_text(file.to_str().unwrap(), &too_big(), Charset::Utf8, false, false, None, None)
        .await;
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    let error = saved.unwrap_err().to_string();
    assert!(error.contains("已写回"), "{error}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "x = 1\n");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running sshd"]
async fn replacing_files_without_the_atomic_rename() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("new");
    std::fs::write(&local, "new").unwrap();
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().canonicalize().unwrap();
    let file = folder.join("item.lua");
    let remote = file.to_str().unwrap().to_owned();
    let go = AtomicBool::new(false);

    std::fs::write(&file, "old").unwrap();
    let session = connect_to("HS_TEST_PORT_PLAIN", dir.path()).await;
    session.upload(&local, &remote, &go, |_, _| {}).await.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"new");
    assert_eq!(names(&folder), ["item.lua"]);
    session
        .write_text(&remote, "saved", Charset::Utf8, false, false, None, None)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"saved");
    assert_eq!(names(&folder), ["item.lua"]);

    // A rename that fails must not cost the file that was there.
    let session = connect_to("HS_TEST_PORT_NO_RENAME", dir.path()).await;
    assert!(session.upload(&local, &remote, &go, |_, _| {}).await.is_err());
    assert_eq!(std::fs::read(&file).expect("the old file is gone"), b"saved");
    assert_eq!(names(&folder), ["item.lua"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running sshd"]
async fn uploading_over_a_link_keeps_the_link() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("new");
    std::fs::write(&local, "new").unwrap();
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().canonicalize().unwrap();
    std::fs::create_dir(folder.join("shared")).unwrap();
    let real = folder.join("shared/config.lua");
    let link = folder.join("config.lua");
    std::fs::write(&real, "old").unwrap();
    std::os::unix::fs::symlink("shared/config.lua", &link).unwrap();

    let session = connect_to("HS_TEST_PORT", dir.path()).await;
    let go = AtomicBool::new(false);
    session
        .upload(&local, link.to_str().unwrap(), &go, |_, _| {})
        .await
        .unwrap();
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink(), "the link was replaced");
    assert_eq!(std::fs::read(&real).unwrap(), b"new");
    assert_eq!(names(&folder), ["config.lua", "shared"]);
    assert_eq!(names(&folder.join("shared")), ["config.lua"]);
}

/// A group of this user other than `not`, if there is one.
fn another_group(not: u32) -> Option<u32> {
    let groups = std::process::Command::new("id").arg("-G").output().unwrap();
    String::from_utf8(groups.stdout)
        .unwrap()
        .split_whitespace()
        .filter_map(|group| group.parse().ok())
        .find(|&group| group != not)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running sshd"]
async fn replacing_a_file_keeps_its_group_and_mode() {
    use std::os::unix::fs::{chown, MetadataExt, PermissionsExt};
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("new");
    std::fs::write(&local, "new").unwrap();
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().canonicalize().unwrap().join("run.sh");
    std::fs::write(&file, "old").unwrap();
    // New files get the folder's group, or the login's: neither is this one.
    let group = another_group(std::fs::metadata(&file).unwrap().gid()).expect("a second group");
    chown(&file, None, Some(group)).unwrap();
    // Set after the group: changing that clears the set-group-ID bit.
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o2750)).unwrap();
    let kept = || {
        let found = std::fs::metadata(&file).unwrap();
        (found.gid(), found.mode() & 0o7777)
    };
    assert_eq!(kept(), (group, 0o2750));

    let session = connect_to("HS_TEST_PORT", dir.path()).await;
    let remote = file.to_str().unwrap();
    session
        .upload(&local, remote, &AtomicBool::new(false), |_, _| {})
        .await
        .unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"new");
    assert_eq!(kept(), (group, 0o2750), "after an upload");
    session
        .write_text(remote, "saved", Charset::Utf8, false, false, None, None)
        .await
        .unwrap();
    assert_eq!(kept(), (group, 0o2750), "after a save");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running sshd"]
async fn files_work_again_after_the_sftp_server_ends() {
    let dir = tempfile::tempdir().unwrap();
    let session = connect_to("HS_TEST_PORT_WRAPPED", dir.path()).await;
    session.list_dir("/").await.unwrap();

    // The server of this connection only; the connection itself stays.
    let pids = std::fs::read_to_string(env("HS_TEST_SFTP_PIDS")).unwrap();
    let pid = pids.lines().last().unwrap();
    let ended = std::process::Command::new("kill").arg(pid).status().unwrap();
    assert!(ended.success());
    tokio::time::sleep(Duration::from_millis(500)).await;

    session.list_dir("/").await.expect("a new SFTP session is opened");
    assert!(!session.is_closed());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running sshd"]
async fn deleting_a_wide_and_deep_folder() {
    let dir = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap().join("tree");
    for branch in 0..15 {
        let deep = root.join(format!("b{branch}/c/d"));
        std::fs::create_dir_all(&deep).unwrap();
        for file in 0..10 {
            std::fs::write(deep.join(format!("f{file}")), "x").unwrap();
            std::fs::write(root.join(format!("b{branch}/g{file}")), "x").unwrap();
        }
    }
    let session = connect_to("HS_TEST_PORT", dir.path()).await;
    let go = AtomicBool::new(false);
    let path = root.to_str().unwrap();
    let contents = session.inspect(path, &go).await.unwrap();
    assert_eq!((contents.files, contents.folders), (300, 45));
    let mut last = Default::default();
    session
        .remove(path, &go, |p: &holoshell_core::sftp::FolderProgress| {
            last = p.clone()
        })
        .await
        .unwrap();
    assert!(!root.exists());
    assert_eq!((last.files_done, last.files), (346, 346));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running sshd"]
async fn a_command_run_to_its_end_tells_how_it_went() {
    let dir = tempfile::tempdir().unwrap();
    let session = connect_to("HS_TEST_PORT", dir.path()).await;
    let minute = Duration::from_secs(60);

    let ran = session
        .run("echo out; echo err >&2; exit 3", 1000, minute)
        .await
        .unwrap();
    assert_eq!((ran.stdout.as_str(), ran.stderr.as_str()), ("out\n", "err\n"));
    assert_eq!(ran.status, Some(3));
    assert!(!ran.truncated && !ran.timed_out);

    // More than is kept: cut, and the command still ends.
    let ran = session
        .run("head -c 5000 /dev/zero | tr '\\0' a; echo done >&2", 1000, minute)
        .await
        .unwrap();
    assert_eq!(ran.stdout.len() + ran.stderr.len(), 1000);
    assert!(ran.truncated);
    assert_eq!(ran.status, Some(0));

    // One that runs too long is stopped, here and on the server.
    let mark = format!("{}/still-there", env("HS_TEST_DIR"));
    let started = std::time::Instant::now();
    let ran = session
        .run(&format!("sleep 3; touch {mark}"), 1000, Duration::from_millis(500))
        .await
        .unwrap();
    assert!(ran.timed_out);
    assert_eq!(ran.status, None);
    assert!(started.elapsed() < Duration::from_secs(2));
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(!std::path::Path::new(&mark).exists());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running sshd"]
async fn session_against_openssh() {
    let dir = tempfile::tempdir().unwrap();
    let prompts = Arc::new(AtomicUsize::new(0));
    let host = host(env("HS_TEST_KEY"));

    // A rejected host key stops the connection before authentication.
    let rejected = Session::connect(&host, None, policy(dir.path(), false, prompts.clone())).await;
    assert!(matches!(rejected, Err(Error::HostKeyRejected)));

    let session = Session::connect(&host, None, policy(dir.path(), true, prompts.clone()))
        .await
        .unwrap();
    Session::connect(&host, None, policy(dir.path(), false, prompts.clone()))
        .await
        .expect("a learned key is trusted without asking again");
    assert_eq!(prompts.load(Ordering::SeqCst), 2);

    let mut wrong = host.clone();
    wrong.auth = AuthMethod::Key {
        path: env("HS_TEST_WRONG_KEY"),
    };
    let denied = Session::connect(&wrong, None, policy(dir.path(), true, prompts.clone())).await;
    assert!(matches!(denied, Err(Error::AuthFailed)));

    assert_eq!(session.exec("echo hello").await.unwrap(), "hello\n");

    // Editing keeps the bytes, the permissions and the link.
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let edits = tempfile::tempdir().unwrap();
        let real = edits.path().canonicalize().unwrap().join("item.lua");
        let link = edits.path().join("link.lua");
        // A GBK comment and Windows line endings.
        std::fs::write(&real, b"-- \xd6\xd0\r\nx = 1\r\n").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o750)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let before = std::fs::metadata(&real).unwrap();
        let path = link.to_str().unwrap();

        let file = session.read_text(path, None).await.unwrap();
        assert_eq!(
            (file.encoding, file.crlf, file.text.as_str()),
            (Charset::Gbk, true, "-- 中\nx = 1\n")
        );
        let edited = file.text.replace("x = 1", "x = 2");
        let write = |expected: Option<String>, backup: Option<&'static str>| {
            let (session, edited) = (&session, &edited);
            async move {
                session
                    .write_text(path, edited, Charset::Gbk, false, true, expected.as_deref(), backup)
                    .await
            }
        };
        let saved = write(Some(file.version.clone()), Some(".bak")).await.unwrap();

        assert_eq!(std::fs::read(&real).unwrap(), b"-- \xd6\xd0\r\nx = 2\r\n");
        assert_eq!(
            std::fs::read(real.with_file_name("item.lua.bak")).unwrap(),
            b"-- \xd6\xd0\r\nx = 1\r\n"
        );
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        let after = std::fs::metadata(&real).unwrap();
        assert_eq!(after.mode() & 0o7777, 0o750);
        assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()));
        // Nothing temporary is left beside it.
        assert_eq!(std::fs::read_dir(edits.path()).unwrap().count(), 3);

        // A change made elsewhere is not overwritten unless asked.
        assert!(matches!(write(Some(file.version), None).await, Err(Error::Changed)));
        assert_eq!(write(Some(saved.clone()), None).await.unwrap(), saved);
        std::fs::write(&real, b"other\n").unwrap();
        assert!(matches!(write(Some(saved), None).await, Err(Error::Changed)));
        write(None, None).await.unwrap();
        assert_eq!(std::fs::read(&real).unwrap(), b"-- \xd6\xd0\r\nx = 2\r\n");
    }

    // Searching, by name and by content, and stopping it.
    let tree = tempfile::tempdir().unwrap();
    std::fs::create_dir(tree.path().join("logs")).unwrap();
    std::fs::write(tree.path().join("logs/app.txt"), "Needle inside\n").unwrap();
    std::fs::write(tree.path().join("needle.zip"), "x").unwrap();
    let root = tree.path().canonicalize().unwrap();
    let root = root.to_str().unwrap();
    let mut matches = Vec::new();
    let summary = session
        .search(root, "needle", true, true, &AtomicBool::new(false), |update| {
            matches.extend(update.matches)
        })
        .await
        .unwrap();
    assert_eq!(summary.scanned, 3);
    assert!(!summary.stopped && !summary.truncated && !summary.unreadable);
    let found: Vec<_> = matches.iter().map(|m| (m.path.as_str(), m.content)).collect();
    assert_eq!(
        found,
        [
            (format!("{root}/needle.zip").as_str(), false),
            (format!("{root}/logs/app.txt").as_str(), true),
        ]
    );
    // Names alone, unless the contents are asked for.
    let mut matches = Vec::new();
    session
        .search(root, "needle", true, false, &AtomicBool::new(false), |update| {
            matches.extend(update.matches)
        })
        .await
        .unwrap();
    assert_eq!(matches.len(), 1);
    // Stopping ends the programs on the server, both at once and midway.
    // The whole disk takes far longer than the limit here.
    for at_once in [true, false] {
        let cancel = AtomicBool::new(at_once);
        let query = "no such thing anywhere";
        let started = std::time::Instant::now();
        let stopped = session
            .search("/", query, true, false, &cancel, |_| {
                cancel.store(true, Ordering::SeqCst)
            })
            .await
            .unwrap();
        assert!(stopped.stopped);
        assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
        tokio::time::sleep(Duration::from_millis(300)).await;
        let left = std::process::Command::new("sh")
            .args(["-c", "ps -axo pid,ppid,pgid,stat,command | grep 'no such thing' | grep -v grep | cut -c1-160"])
            .output()
            .unwrap();
        let left = String::from_utf8_lossy(&left.stdout);
        assert!(left.is_empty(), "still running (at once: {at_once}):\n{left}");
    }
    assert_eq!(session.exec("echo after").await.unwrap(), "after\n");

    // Interactive shell with a pseudo terminal.
    let mut shell = session.shell(80, 24).await.unwrap();
    shell
        .data_bytes(&b"echo marker$((40+2)); exit\n"[..])
        .await
        .unwrap();
    let mut screen = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(message) = shell.wait().await {
            if let ChannelMsg::Data { data } = message {
                screen.extend_from_slice(&data);
            }
        }
    })
    .await
    .expect("shell did not exit");
    assert!(String::from_utf8_lossy(&screen).contains("marker42"));

    // SFTP: upload, list, download, replace, cancel.
    let remote = env("HS_TEST_DIR");
    let local = dir.path().join("source.bin");
    let content: Vec<u8> = (0..5_000_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&local, &content).unwrap();
    let target = join(&remote, "数据 file.bin");
    let go = AtomicBool::new(false);

    let mut last = (0, 0);
    session
        .upload(&local, &target, &go, |done, total| last = (done, total))
        .await
        .unwrap();
    assert_eq!(last, (content.len() as u64, content.len() as u64));

    let listing = session.list_dir(&remote).await.unwrap();
    let entry = listing
        .entries
        .iter()
        .find(|e| e.name == "数据 file.bin")
        .unwrap();
    assert_eq!(entry.size, content.len() as u64);
    assert!(!entry.is_dir);

    let back = dir.path().join("back.bin");
    session
        .download(&target, &back, &go, |_, _| {})
        .await
        .unwrap();
    assert_eq!(std::fs::read(&back).unwrap(), content);

    std::fs::write(&local, b"replaced").unwrap();
    session
        .upload(&local, &target, &go, |_, _| {})
        .await
        .unwrap();
    session
        .download(&target, &back, &go, |_, _| {})
        .await
        .unwrap();
    assert_eq!(std::fs::read(&back).unwrap(), b"replaced");

    // Cancelling keeps the previous remote file and leaves no partial files.
    std::fs::write(&local, &content).unwrap();
    let cancel = AtomicBool::new(false);
    let cancelled = session
        .upload(&local, &target, &cancel, |done, _| {
            if done > 0 {
                cancel.store(true, Ordering::SeqCst);
            }
        })
        .await;
    assert!(matches!(cancelled, Err(Error::Cancelled)));
    let names: Vec<String> = session
        .list_dir(&remote)
        .await
        .unwrap()
        .entries
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["数据 file.bin"]);
    assert_eq!(
        std::fs::read(PathBuf::from(&remote).join("数据 file.bin")).unwrap(),
        b"replaced"
    );

    // A whole folder: nested and empty folders, permissions, links, merging.
    use std::os::unix::fs::{symlink, PermissionsExt};
    let folder = dir.path().join("项目");
    std::fs::create_dir_all(folder.join("bin/deep")).unwrap();
    std::fs::create_dir_all(folder.join("empty")).unwrap();
    std::fs::write(folder.join("readme.txt"), b"hello").unwrap();
    std::fs::write(folder.join(".DS_Store"), b"junk").unwrap();
    std::fs::write(folder.join("bin/deep/data.bin"), &content).unwrap();
    let script = folder.join("bin/run.sh");
    std::fs::write(&script, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    symlink(".", folder.join("loop")).unwrap();

    let target = join(&remote, "项目");
    let mut last = Default::default();
    let summary = session
        .upload_folder(&folder, &target, &go, |p| last = p.clone())
        .await
        .unwrap();
    assert_eq!((summary.files, summary.skipped), (3, 1));
    let total = content.len() as u64 + 5 + 10;
    assert_eq!((last.done, last.total, last.files_done), (total, total, 3));

    let uploaded = PathBuf::from(&target);
    assert_eq!(
        std::fs::read(uploaded.join("bin/deep/data.bin")).unwrap(),
        content
    );
    assert!(uploaded.join("empty").is_dir());
    assert!(!uploaded.join(".DS_Store").exists());
    assert!(!uploaded.join("loop").exists());
    let mode = std::fs::metadata(uploaded.join("bin/run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);

    std::fs::write(uploaded.join("keep.txt"), b"server only").unwrap();
    std::fs::write(folder.join("readme.txt"), b"changed").unwrap();
    session
        .upload_folder(&folder, &target, &go, |_| {})
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(uploaded.join("readme.txt")).unwrap(),
        b"changed"
    );
    assert_eq!(
        std::fs::read(uploaded.join("keep.txt")).unwrap(),
        b"server only"
    );

    let stop = AtomicBool::new(true);
    let cancelled = session
        .upload_folder(&folder, &join(&remote, "never"), &stop, |_| {})
        .await;
    assert!(matches!(cancelled, Err(Error::Cancelled)));
    assert!(!PathBuf::from(&remote).join("never").exists());

    // A file in the way of a folder is reported, not replaced.
    let blocked = session
        .upload_folder(&folder, &join(&remote, "数据 file.bin"), &go, |_| {})
        .await;
    assert!(blocked.is_err());

    // Downloading that folder back, with links that must not be followed out.
    let outside = PathBuf::from(&remote).join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("precious.txt"), b"must survive").unwrap();
    symlink(&outside, uploaded.join("link-to-folder")).unwrap();
    symlink(outside.join("precious.txt"), uploaded.join("link-to-file")).unwrap();

    let fetched = dir.path().join("fetched");
    let mut last = Default::default();
    let summary = session
        .download_folder(&target, &fetched, &go, |p| last = p.clone())
        .await
        .unwrap();
    assert_eq!((summary.files, summary.skipped), (5, 1));
    assert_eq!(last.done, last.total);
    assert_eq!(
        std::fs::read(fetched.join("bin/deep/data.bin")).unwrap(),
        content
    );
    assert_eq!(
        std::fs::read(fetched.join("link-to-file")).unwrap(),
        b"must survive"
    );
    assert!(fetched.join("empty").is_dir());
    assert!(!fetched.join("link-to-folder").exists());
    let mode = std::fs::metadata(fetched.join("bin/run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);

    // Deleting removes links, not what they point at.
    let contents = session.inspect(&target, &go).await.unwrap();
    assert_eq!(contents.kind, Kind::Folder);
    assert_eq!((contents.files, contents.folders), (6, 3));
    assert!(matches!(
        session.remove(&target, &stop, |_| {}).await,
        Err(Error::Cancelled)
    ));
    assert!(uploaded.join("bin/deep/data.bin").exists());

    let linked = join(&target, "link-to-folder");
    assert_eq!(
        session.inspect(&linked, &go).await.unwrap().kind,
        Kind::Link
    );
    session.remove(&linked, &go, |_| {}).await.unwrap();
    assert!(outside.join("precious.txt").exists());

    symlink(&outside, uploaded.join("bin/deep/link-again")).unwrap();
    session.remove(&target, &go, |_| {}).await.unwrap();
    assert!(!uploaded.exists());
    assert_eq!(
        std::fs::read(outside.join("precious.txt")).unwrap(),
        b"must survive"
    );
    let single = join(&remote, "数据 file.bin");
    session.remove(&single, &go, |_| {}).await.unwrap();
    assert!(!PathBuf::from(&single).exists());
    assert!(session.remove("/", &go, |_| {}).await.is_err());

    // Cancelled while files move side by side: nothing half-sent stays behind.
    let many = dir.path().join("many");
    std::fs::create_dir(&many).unwrap();
    for file in 0..40 {
        std::fs::write(many.join(format!("f{file}")), &content[..1_000_000]).unwrap();
    }
    let leftovers = |folder: &str| {
        std::fs::read_dir(folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".part"))
            .count()
    };
    let halfway = AtomicBool::new(false);
    let destination = join(&remote, "many");
    let result = session
        .upload_folder(&many, &destination, &halfway, |p| {
            if p.files_done >= 3 {
                halfway.store(true, Ordering::SeqCst);
            }
        })
        .await;
    assert!(matches!(result, Err(Error::Cancelled)));
    assert_eq!(leftovers(&destination), 0);
    assert!(std::fs::read_dir(&destination).unwrap().count() < 40);

    // One file that cannot be read fails the whole folder, by name.
    std::fs::set_permissions(many.join("f7"), std::fs::Permissions::from_mode(0o000)).unwrap();
    let failed = session
        .upload_folder(&many, &destination, &go, |_| {})
        .await
        .unwrap_err()
        .to_string();
    assert!(failed.starts_with("f7："), "{failed}");
    assert_eq!(leftovers(&destination), 0);

    session.disconnect().await.unwrap();
}
