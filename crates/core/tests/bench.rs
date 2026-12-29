//! Timings for connecting and transferring. Run with `scripts/bench.sh`.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use openterminal_core::hosts::{AuthMethod, Host};
use openterminal_core::session::{HostKeyPolicy, Session};
use openterminal_core::sftp::join;

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} not set; use scripts/bench.sh"))
}

fn report(what: &str, started: Instant, bytes: Option<usize>) {
    let seconds = started.elapsed().as_secs_f64();
    match bytes {
        Some(bytes) => println!(
            "BENCH {what:<28} {:>8.0} ms  {:>7.1} MB/s",
            seconds * 1000.0,
            bytes as f64 / 1e6 / seconds
        ),
        None => println!("BENCH {what:<28} {:>8.0} ms", seconds * 1000.0),
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "benchmark"]
async fn bench() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host {
        id: "bench".into(),
        name: "bench".into(),
        address: "127.0.0.1".into(),
        port: env("OT_TEST_PORT").parse().unwrap(),
        username: env("OT_TEST_USER"),
        auth: AuthMethod::Key {
            path: env("OT_TEST_KEY"),
        },
        location: None,
        located_address: None,
        lan: false,
    };
    let policy = HostKeyPolicy {
        app_known_hosts: dir.path().join("known_hosts"),
        user_known_hosts: None,
        prompt: Arc::new(|_| Box::pin(async { true })),
    };

    let started = Instant::now();
    let session = Session::connect(&host, None, policy).await.unwrap();
    report("connect", started, None);

    let started = Instant::now();
    let _shell = session.shell(80, 24).await.unwrap();
    report("open shell", started, None);

    let remote = env("OT_TEST_DIR");
    let started = Instant::now();
    session.list_dir(&remote).await.unwrap();
    report("first directory listing", started, None);

    let go = AtomicBool::new(false);
    let big = dir.path().join("big.bin");
    let size = 64 * 1024 * 1024;
    let content: Vec<u8> = (0..size as u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&big, &content).unwrap();

    let started = Instant::now();
    session
        .upload(&big, &join(&remote, "big.bin"), &go, |_, _| {})
        .await
        .unwrap();
    report("upload 64 MiB", started, Some(size));

    let back = dir.path().join("back.bin");
    let started = Instant::now();
    session
        .download(&join(&remote, "big.bin"), &back, &go, |_, _| {})
        .await
        .unwrap();
    report("download 64 MiB", started, Some(size));

    // What the latency readout sees on a quiet connection and on a busy one.
    let idle = session.ping().await.unwrap();
    println!("BENCH {:<28} {:>8} ms", "ping, idle", idle.as_millis());
    let again = dir.path().join("again.bin");
    let source = join(&remote, "big.bin");
    let (_, busy) = tokio::join!(session.download(&source, &again, &go, |_, _| {}), async {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        session.ping().await.unwrap()
    });
    println!(
        "BENCH {:<28} {:>8} ms",
        "ping, while downloading",
        busy.as_millis()
    );
    assert_eq!(std::fs::read(&back).unwrap(), content);

    let many = dir.path().join("many");
    for folder in 0..5 {
        std::fs::create_dir_all(many.join(format!("d{folder}"))).unwrap();
        for file in 0..20 {
            std::fs::write(many.join(format!("d{folder}/f{file}")), [7; 4096]).unwrap();
        }
    }
    let started = Instant::now();
    session
        .upload_folder(&many, &join(&remote, "many"), &go, |_| {})
        .await
        .unwrap();
    report("upload 100 small files", started, None);

    let started = Instant::now();
    let summary = session
        .download_folder(&join(&remote, "many"), &dir.path().join("out"), &go, |_| {})
        .await
        .unwrap();
    report("download 100 small files", started, None);
    assert_eq!(summary.files, 100);
    assert_eq!(
        std::fs::read(dir.path().join("out/d4/f19")).unwrap(),
        [7; 4096]
    );
}
