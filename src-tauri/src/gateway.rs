//! HoloLink: the door by which AI tools reach the hosts in the list.
//!
//! The app listens on this computer only. What comes in is one request a
//! connection, from the app's own `mcp` command (see `mcp.rs`), which an AI
//! tool starts. Every request is checked against the level the user gave the
//! host, asked about where the level says so, carried out over a connection
//! the app makes, and written down. Passwords and keys stay in the app.

use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use holoshell_core::agent::{self, AuditLog, Decision, Entry, Kind, Level, Outcome, Policy};
use holoshell_core::hosts::{AuthMethod, Host};
use holoshell_core::monitor::{self, Monitor};
use holoshell_core::session::{HostKeyPolicy, Session};
use holoshell_core::{secrets, Error};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

use crate::integrations::{self, Preview, Tool};
use crate::{fail, lock, AppState, CommandResult};

/// How long the user has to answer before an operation is turned away.
const ASK_TIMEOUT: Duration = Duration::from_secs(60);
/// A connection made for AI tools is closed after this long without use.
const IDLE: Duration = Duration::from_secs(600);
/// The longest request: a file to write, with room for how JSON spells it.
const REQUEST_LIMIT: u64 = 16 * 1024 * 1024;
/// How much of a command's output or of a file goes back.
const OUTPUT_LIMIT: usize = 200_000;
const ENTRIES_LIMIT: usize = 500;
const RUN_DEFAULT: u64 = 60;
const RUN_LONGEST: u64 = 600;

/// Where the `mcp` command finds the app: a file only this user can read.
#[derive(Serialize, Deserialize)]
pub struct Door {
    pub port: u16,
    pub token: String,
}

impl Door {
    fn path(dir: &Path) -> PathBuf {
        dir.join("agent.json")
    }

    pub fn read(dir: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(Self::path(dir)).ok()?).ok()
    }

    fn write(&self, dir: &Path) -> std::io::Result<()> {
        use std::io::Write;
        let path = Self::path(dir);
        // Made anew, so that the mode below is the one it has.
        let _ = std::fs::remove_file(&path);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(path)?
            .write_all(&serde_json::to_vec(self).unwrap_or_default())
    }
}

/// A connection the app made for AI tools, apart from the user's own.
struct Own {
    session: Arc<Session>,
    used: Instant,
}

pub struct Gateway {
    dir: PathBuf,
    policy: Mutex<Policy>,
    audit: Mutex<AuditLog>,
    token: String,
    /// Zero until it listens.
    port: AtomicU16,
    sessions: tokio::sync::Mutex<HashMap<String, Own>>,
    asks: Mutex<HashMap<u64, oneshot::Sender<Answer>>>,
    next_ask: AtomicU64,
    /// Commands the user agreed to for the rest of a tool's session: not
    /// asked about again there. Forgotten when the app ends.
    agreed: Mutex<HashSet<String>>,
}

/// How things stand: see `Gateway::standing`.
struct Standing {
    listening: bool,
    paused: bool,
    autostart: bool,
    levels: HashMap<String, Level>,
    activity: Vec<Entry>,
}

/// What the user said to one question.
#[derive(Clone, Copy, Default)]
struct Answer {
    allow: bool,
    /// And the same again in this session of the tool, without asking.
    remember: bool,
}

impl Gateway {
    pub fn open(dir: &Path) -> holoshell_core::Result<Self> {
        // Not there yet on a computer where no host was ever saved.
        std::fs::create_dir_all(dir)?;
        Ok(Self {
            dir: dir.to_owned(),
            policy: Mutex::new(Policy::open(dir.join("agents.json"))?),
            audit: Mutex::new(AuditLog::open(dir.join("agent-audit.jsonl"))),
            token: agent::token(),
            port: AtomicU16::new(0),
            sessions: Default::default(),
            asks: Mutex::default(),
            next_ask: AtomicU64::default(),
            agreed: Mutex::default(),
        })
    }

    /// Closes the connection made for AI tools to a host that was closed to
    /// them, changed or deleted.
    pub async fn forget(&self, host_id: &str) {
        if let Some(own) = self.sessions.lock().await.remove(host_id) {
            let _ = own.session.disconnect().await;
        }
    }

    /// How things stand, for the panel: whether AI tools can come in,
    /// whether everything is stopped, the level of each open host and what
    /// was done lately. Each lock is taken once and let go before the next:
    /// a second look under one that is still held would never come back.
    fn standing(&self) -> Standing {
        let (paused, autostart, levels) = {
            let policy = lock(&self.policy);
            (policy.paused(), policy.autostart(), policy.levels().clone())
        };
        Standing {
            listening: self.port.load(Ordering::Relaxed) != 0,
            paused,
            autostart,
            levels,
            activity: lock(&self.audit).recent().cloned().collect(),
        }
    }

    /// A host that is deleted takes its level with it.
    pub fn close(&self, host_id: &str) {
        let _ = lock(&self.policy).set(host_id, Level::Closed);
    }

    fn record(
        &self,
        app: &AppHandle,
        client: &str,
        host: Option<&str>,
        action: &str,
        outcome: Outcome,
        detail: Option<String>,
    ) {
        let entry = lock(&self.audit).record(client, host, action, outcome, detail);
        let _ = app.emit("agent-activity", entry);
    }
}

/// Starts listening. Without it the app works as before; AI tools are told
/// that the app is not there.
pub fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        if let Err(error) = serve(app).await {
            eprintln!("HoloLink is not listening: {error}");
        }
    });
}

async fn serve(app: AppHandle) -> std::io::Result<()> {
    // This computer only, and a port the system picks.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    {
        let state = app.state::<AppState>();
        let gate = &state.agent;
        Door {
            port,
            token: gate.token.clone(),
        }
        .write(&gate.dir)?;
        gate.port.store(port, Ordering::Relaxed);
    }
    tauri::async_runtime::spawn(put_away_idle(app.clone()));
    loop {
        let (stream, _) = listener.accept().await?;
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = answer(app, stream).await;
        });
    }
}

/// What is looked after while the app runs: connections nobody uses are
/// closed, and the way in is kept this app's own.
async fn put_away_idle(app: AppHandle) {
    loop {
        tokio::time::sleep(Duration::from_secs(15)).await;
        let state = app.state::<AppState>();
        let gate = &state.agent;
        // A second copy of the app, started later, writes its way in over
        // this one's. Once that copy is gone, this one's is put back.
        let written = Door::read(&gate.dir);
        let mine = written
            .as_ref()
            .is_some_and(|door| agent::same_token(&door.token, &gate.token));
        if !mine {
            let answers = match written {
                Some(door) => TcpStream::connect((Ipv4Addr::LOCALHOST, door.port)).await.is_ok(),
                None => false,
            };
            if !answers {
                let _ = Door {
                    port: gate.port.load(Ordering::Relaxed),
                    token: gate.token.clone(),
                }
                .write(&gate.dir);
            }
        }
        let mut sessions = gate.sessions.lock().await;
        let idle: Vec<String> = sessions
            .iter()
            // Held by nobody else: no operation is running on it.
            .filter(|(_, own)| own.used.elapsed() > IDLE && Arc::strong_count(&own.session) == 1)
            .map(|(id, _)| id.clone())
            .collect();
        for id in idle {
            if let Some(own) = sessions.remove(&id) {
                let _ = own.session.disconnect().await;
            }
        }
    }
}

#[derive(Deserialize)]
struct Request {
    token: String,
    /// The AI tool, as it names itself.
    client: String,
    /// One run of the tool's server: what "this session" means to the user.
    #[serde(default)]
    session: Option<String>,
    op: String,
    #[serde(default)]
    args: Value,
}

#[derive(Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    pub text: String,
}

async fn answer(app: AppHandle, stream: TcpStream) -> std::io::Result<()> {
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    BufReader::new(read.take(REQUEST_LIMIT))
        .read_line(&mut line)
        .await?;
    let reply = match serde_json::from_str::<Request>(&line) {
        Err(_) => Reply {
            ok: false,
            text: "请求格式不对".into(),
        },
        Ok(request) => {
            let state = app.state::<AppState>();
            if !agent::same_token(&request.token, &state.agent.token) {
                // Not from this app's own command: nothing is said about why.
                return Ok(());
            }
            match handle(&app, &state, &request).await {
                Ok(text) => Reply { ok: true, text },
                Err(text) => Reply { ok: false, text },
            }
        }
    };
    let mut bytes = serde_json::to_vec(&reply).unwrap_or_default();
    bytes.push(b'\n');
    write.write_all(&bytes).await?;
    write.shutdown().await
}

fn text<'a>(args: &'a Value, name: &str) -> Result<&'a str, String> {
    args.get(name)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("缺少参数 {name}"))
}

fn optional<'a>(args: &'a Value, name: &str) -> Option<&'a str> {
    args.get(name)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// What an operation cannot do without, besides the host.
fn needed(op: &str) -> &'static [&'static str] {
    match op {
        "file_read" => &["path"],
        "exec" => &["command"],
        "file_write" => &["path", "content"],
        "upload" | "download" => &["local_path", "remote_path"],
        _ => &[],
    }
}

/// The operation as the record and the question to the user show it.
fn describe(op: &str, args: &Value) -> String {
    let of = |name| optional(args, name).unwrap_or("?");
    match op {
        "exec" => match optional(args, "cwd") {
            Some(dir) => format!("exec {}  （在 {dir}）", of("command")),
            None => format!("exec {}", of("command")),
        },
        "file_write" => format!(
            "file_write {}  （{} 字节）",
            of("path"),
            optional(args, "content").map_or(0, str::len)
        ),
        "upload" => format!("upload {} → {}", of("local_path"), of("remote_path")),
        "download" => format!("download {} → {}", of("remote_path"), of("local_path")),
        "file_list" => format!("file_list {}", optional(args, "path").unwrap_or("~")),
        "file_read" => format!("file_read {}", of("path")),
        other => other.to_owned(),
    }
}

async fn handle(app: &AppHandle, state: &AppState, request: &Request) -> Result<String, String> {
    let gate = &state.agent;
    let (client, op, args) = (request.client.as_str(), request.op.as_str(), &request.args);
    let hosts = lock(&state.hosts).list().to_vec();
    let (levels, paused) = {
        let policy = lock(&gate.policy);
        (policy.levels().clone(), policy.paused())
    };
    let level = |host: &Host| levels.get(&host.id).copied().unwrap_or_default();

    if paused {
        let why = "用户在 HoloShell 里暂停了 AI 接入，恢复之前什么都不能做";
        let host = optional(args, "host");
        gate.record(app, client, host, &describe(op, args), Outcome::Denied, Some(why.into()));
        return Err(why.into());
    }

    if op == "hosts_list" {
        let open: Vec<Value> = hosts
            .iter()
            .filter(|host| level(host) != Level::Closed)
            .map(|host| {
                json!({
                    "name": host.name,
                    "id": host.id,
                    "access": match level(host) {
                        Level::Read => "read: look only",
                        Level::Confirm => "confirm: changes are asked of the user one by one",
                        _ => "allow: changes are made without asking",
                    },
                })
            })
            .collect();
        let found = format!("{} 台", open.len());
        gate.record(app, client, None, op, Outcome::Done, Some(found));
        return Ok(serde_json::to_string_pretty(&open).unwrap_or_default());
    }

    let kind = match op {
        "monitor" | "file_list" | "file_read" | "download" => Kind::Look,
        "exec" | "file_write" | "upload" => Kind::Change,
        _ => return Err(format!("没有 {op} 这个操作")),
    };
    let wanted = text(args, "host")?;
    // Before anyone is asked: a call that cannot be carried out is not worth a question.
    for name in needed(op) {
        if args.get(*name).and_then(Value::as_str).is_none() {
            return Err(format!("缺少参数 {name}"));
        }
    }
    let action = describe(op, args);
    let turned_away = |outcome, why: &str| {
        gate.record(app, client, Some(wanted), &action, outcome, Some(why.to_owned()));
        Err(why.to_owned())
    };

    let host = match agent::find(&hosts, wanted, |h| &h.name, |h| &h.id, level) {
        Ok(Some(host)) => host,
        // A closed host and one that does not exist read the same.
        Ok(None) => {
            return turned_away(
                Outcome::Denied,
                "没有这台服务器，或者它没有对 AI 开放。可用的服务器见 hosts_list",
            )
        }
        Err(error) => return Err(error.to_string()),
    };
    match level(host).decide(kind) {
        Decision::Go => {}
        Decision::No => {
            return turned_away(
                Outcome::Denied,
                "这台服务器只开放了查看，不能执行命令或改动文件",
            )
        }
        Decision::Ask => {
            // Only a command can be agreed to for a session: the same words
            // do the same thing, where a file of the same name can hold anything.
            let again = request
                .session
                .as_deref()
                .filter(|_| op == "exec")
                .map(|session| format!("{session}\n{}\n{action}", host.id));
            let known = again
                .as_ref()
                .is_some_and(|key| lock(&gate.agreed).contains(key));
            if !known {
                let reason = optional(args, "reason").map(str::to_owned);
                let answer = ask(app, gate, client, host, &action, reason, again.is_some()).await;
                if !answer.allow {
                    return turned_away(Outcome::Refused, "用户没有允许这次操作");
                }
                if let Some(key) = again.filter(|_| answer.remember) {
                    lock(&gate.agreed).insert(key);
                }
            }
        }
    }

    let result = perform(app, state, host, op, args).await;
    let (outcome, detail) = match &result {
        Ok(_) => (Outcome::Done, None),
        // The first line: the rest can be all a command wrote before it was stopped.
        Err(error) => {
            let line = error.lines().next().unwrap_or_default();
            (Outcome::Failed, Some(line.chars().take(200).collect()))
        }
    };
    gate.record(app, client, Some(&host.name), &action, outcome, detail);
    result
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Ask {
    id: u64,
    client: String,
    host: String,
    address: String,
    action: String,
    /// What the AI tool says it is for: its own words, not checked.
    reason: Option<String>,
    seconds: u64,
    /// The user can agree to it for the rest of the tool's session.
    rememberable: bool,
}

async fn ask(
    app: &AppHandle,
    gate: &Gateway,
    client: &str,
    host: &Host,
    action: &str,
    reason: Option<String>,
    rememberable: bool,
) -> Answer {
    let id = gate.next_ask.fetch_add(1, Ordering::Relaxed);
    let (sender, receiver) = oneshot::channel();
    lock(&gate.asks).insert(id, sender);
    let sent = app.emit(
        "agent-ask",
        Ask {
            id,
            client: client.to_owned(),
            host: host.name.clone(),
            address: host.address.clone(),
            action: action.to_owned(),
            reason,
            seconds: ASK_TIMEOUT.as_secs(),
            rememberable,
        },
    );
    // The question is in the window: say so where the window is not in front.
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
    }
    let answer = match tokio::time::timeout(ASK_TIMEOUT, receiver).await {
        Ok(Ok(answer)) if sent.is_ok() => answer,
        // Nobody answered, or nobody could be asked.
        _ => Answer::default(),
    };
    lock(&gate.asks).remove(&id);
    answer
}

/// The user's own connection where there is one, else one made for AI tools.
/// That one is only made to a host whose key is already trusted: nobody is
/// at the window to compare a fingerprint.
async fn session(app: &AppHandle, state: &AppState, host: &Host) -> Result<Arc<Session>, String> {
    if let Ok(connection) = state.connection(&host.id) {
        return Ok(connection.session);
    }
    let mut sessions = state.agent.sessions.lock().await;
    if let Some(own) = sessions.get_mut(&host.id) {
        if !own.session.is_closed() {
            own.used = Instant::now();
            return Ok(own.session.clone());
        }
    }
    let secret = match host.auth {
        AuthMethod::Agent => None,
        _ => {
            let id = host.id.clone();
            tauri::async_runtime::spawn_blocking(move || secrets::get(&id))
                .await
                .map_err(fail)?
                .map_err(fail)?
        }
    };
    let policy = HostKeyPolicy {
        app_known_hosts: state.known_hosts.clone(),
        user_known_hosts: app
            .path()
            .home_dir()
            .ok()
            .map(|home| home.join(".ssh/known_hosts")),
        prompt: Arc::new(|_| Box::pin(async { false })),
    };
    let session = Session::connect(host, secret, policy)
        .await
        .map_err(|error| match error {
            Error::HostKeyRejected => {
                "这台服务器的主机密钥还没有被信任。请先在 HoloShell 里手动连接一次并核对指纹".into()
            }
            other => other.to_string(),
        })?;
    let session = Arc::new(session);
    sessions.insert(
        host.id.clone(),
        Own {
            session: session.clone(),
            used: Instant::now(),
        },
    );
    Ok(session)
}

/// `text` between single quotes, for the shell of the server.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn cut(text: &str, what: &str) -> String {
    if text.len() <= OUTPUT_LIMIT {
        return text.to_owned();
    }
    let mut end = OUTPUT_LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n[{what}共 {} 字节，只给出前 {} 字节]",
        &text[..end],
        text.len(),
        end
    )
}

fn absolute(path: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(path);
    if path.is_absolute() {
        Ok(path)
    } else {
        Err("本机路径要写完整，从根目录开始".into())
    }
}

async fn perform(
    app: &AppHandle,
    state: &AppState,
    host: &Host,
    op: &str,
    args: &Value,
) -> Result<String, String> {
    let session = session(app, state, host).await?;
    let never = AtomicBool::new(false);
    match op {
        "monitor" => {
            // Twice, a second apart: the rates are differences.
            let mut monitor = Monitor::default();
            let command = monitor::command();
            let first = session.exec(&command).await.map_err(fail)?;
            monitor.ingest(&first, Instant::now());
            tokio::time::sleep(Duration::from_secs(1)).await;
            let second = session.exec(&command).await.map_err(fail)?;
            let mut snapshot = monitor.ingest(&second, Instant::now());
            if !snapshot.supported {
                return Err("这台服务器不支持查看负载（需要 Linux）".into());
            }
            snapshot.processes.truncate(10);
            serde_json::to_string_pretty(&snapshot).map_err(fail)
        }
        "file_list" => {
            let path = optional(args, "path").unwrap_or(".");
            let mut listing = session.list_dir(path).await.map_err(fail)?;
            let all = listing.entries.len();
            listing.entries.truncate(ENTRIES_LIMIT);
            let mut text = serde_json::to_string_pretty(&listing).map_err(fail)?;
            if all > ENTRIES_LIMIT {
                text.push_str(&format!("\n[共 {all} 项，只给出前 {ENTRIES_LIMIT} 项]"));
            }
            Ok(text)
        }
        "file_read" => {
            let file = session
                .read_text(text(args, "path")?, None)
                .await
                .map_err(fail)?;
            Ok(cut(&file.text, "文件"))
        }
        "exec" => {
            let command = text(args, "command")?;
            let line = match optional(args, "cwd") {
                Some(dir) => format!("cd -- {} && {command}", quoted(dir)),
                None => command.to_owned(),
            };
            let seconds = args
                .get("timeout_seconds")
                .and_then(Value::as_u64)
                .unwrap_or(RUN_DEFAULT)
                .clamp(1, RUN_LONGEST);
            let ran = session
                .run(&line, OUTPUT_LIMIT, Duration::from_secs(seconds))
                .await
                .map_err(fail)?;
            let mut text = match (ran.timed_out, ran.status) {
                (true, _) => format!("运行超过 {seconds} 秒，已中止\n"),
                (false, Some(status)) => format!("exit status: {status}\n"),
                (false, None) => "exit status: unknown\n".to_owned(),
            };
            if !ran.stdout.is_empty() {
                text.push_str(&format!("--- stdout ---\n{}\n", ran.stdout.trim_end()));
            }
            if !ran.stderr.is_empty() {
                text.push_str(&format!("--- stderr ---\n{}\n", ran.stderr.trim_end()));
            }
            if ran.truncated {
                text.push_str(&format!("[输出过长，只保留了前 {OUTPUT_LIMIT} 字节]\n"));
            }
            // Stopped half way is not done: said so, with what it had written.
            if ran.timed_out {
                Err(text)
            } else {
                Ok(text)
            }
        }
        "file_write" => {
            let (path, content) = (text(args, "path")?, args.get("content"));
            let content = content
                .and_then(Value::as_str)
                .ok_or("缺少参数 content")?;
            // By way of a file here: an upload goes in under another name and
            // takes the place of the old file only when it is whole.
            let local = std::env::temp_dir().join(format!("holoshell-{}", agent::token()));
            tokio::fs::write(&local, content).await.map_err(fail)?;
            let sent = session.upload(&local, path, &never, |_, _| {}).await;
            let _ = tokio::fs::remove_file(&local).await;
            sent.map_err(fail)?;
            Ok(format!("已写入 {path}，{} 字节", content.len()))
        }
        "upload" => {
            let local = absolute(text(args, "local_path")?)?;
            let remote = text(args, "remote_path")?;
            let size = tokio::fs::metadata(&local).await.map_err(fail)?.len();
            session
                .upload(&local, remote, &never, |_, _| {})
                .await
                .map_err(fail)?;
            Ok(format!("已上传到 {remote}，{size} 字节"))
        }
        "download" => {
            let remote = text(args, "remote_path")?;
            let local = absolute(text(args, "local_path")?)?;
            session
                .download(remote, &local, &never, |_, _| {})
                .await
                .map_err(fail)?;
            let size = tokio::fs::metadata(&local).await.map_err(fail)?.len();
            Ok(format!("已下载到 {}，{size} 字节", local.display()))
        }
        _ => Err(format!("没有 {op} 这个操作")),
    }
}

// ---- what the panel asks ---------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Panel {
    /// AI tools can reach the app.
    listening: bool,
    /// The user stopped everything for now.
    paused: bool,
    /// An AI tool that finds the app closed may start it.
    autostart: bool,
    /// The level of each host that is open, by its id.
    levels: HashMap<String, Level>,
    /// Newest last.
    activity: Vec<Entry>,
    tools: Vec<Tool>,
    /// What any other tool is given to start: this program and its arguments.
    command: String,
    args: Vec<String>,
}

fn program() -> CommandResult<String> {
    Ok(std::env::current_exe()
        .map_err(fail)?
        .to_string_lossy()
        .into_owned())
}

fn home(app: &AppHandle) -> CommandResult<PathBuf> {
    app.path().home_dir().map_err(fail)
}

// These read and write files, some of them large: `async`, so that they run
// off the thread the window lives on.

#[tauri::command]
pub async fn agent_panel(app: AppHandle, state: State<'_, AppState>) -> CommandResult<Panel> {
    let program = program()?;
    let now = state.agent.standing();
    Ok(Panel {
        listening: now.listening,
        paused: now.paused,
        autostart: now.autostart,
        levels: now.levels,
        activity: now.activity,
        tools: integrations::tools(&home(&app)?, &program, &state.agent.dir),
        args: integrations::arguments("agent"),
        command: program,
    })
}

#[tauri::command]
pub async fn agent_set_level(
    state: State<'_, AppState>,
    host_id: String,
    level: Level,
) -> CommandResult<()> {
    lock(&state.hosts).get(&host_id).map_err(fail)?;
    lock(&state.agent.policy)
        .set(&host_id, level)
        .map_err(fail)?;
    if level == Level::Closed {
        state.agent.forget(&host_id).await;
    }
    Ok(())
}

/// Stops, or lets go on, everything AI tools do. Questions that are open are
/// answered with no.
#[tauri::command]
pub async fn agent_set_paused(state: State<'_, AppState>, paused: bool) -> CommandResult<()> {
    lock(&state.agent.policy).set_paused(paused).map_err(fail)?;
    if paused {
        for (_, sender) in lock(&state.agent.asks).drain() {
            let _ = sender.send(Answer::default());
        }
    }
    Ok(())
}

/// Whether an AI tool that finds the app closed may start it.
#[tauri::command]
pub async fn agent_set_autostart(state: State<'_, AppState>, autostart: bool) -> CommandResult<()> {
    lock(&state.agent.policy).set_autostart(autostart).map_err(fail)
}

#[tauri::command]
pub fn agent_answer(state: State<'_, AppState>, id: u64, allow: bool, remember: bool) {
    if let Some(sender) = lock(&state.agent.asks).remove(&id) {
        let _ = sender.send(Answer {
            allow,
            remember: allow && remember,
        });
    }
}

/// `part` is `server`, `skill` or `plugin`: the things that can be put into a tool.
#[tauri::command]
pub async fn agent_tool_preview(
    app: AppHandle,
    state: State<'_, AppState>,
    tool: String,
    part: String,
) -> CommandResult<Preview> {
    integrations::preview(&tool, &part, &home(&app)?, &program()?, &state.agent.dir)
}

#[tauri::command]
pub async fn agent_tool_install(
    app: AppHandle,
    state: State<'_, AppState>,
    tool: String,
    part: String,
) -> CommandResult<()> {
    integrations::install(&tool, &part, &home(&app)?, &program()?, &state.agent.dir)
}

#[tauri::command]
pub async fn agent_tool_remove(
    app: AppHandle,
    state: State<'_, AppState>,
    tool: String,
    part: String,
) -> CommandResult<()> {
    integrations::remove(&tool, &part, &home(&app)?, &state.agent.dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run on a thread of its own and given a second: a lock taken twice
    /// would wait for ever, and a test that waits for ever tells nobody.
    fn within_a_second<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || send.send(work()));
        receive
            .recv_timeout(Duration::from_secs(1))
            .expect("still waiting after a second: a lock is held twice")
    }

    #[test]
    fn how_things_stand_is_told_without_waiting_on_itself() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("settings");
        let now = within_a_second({
            let folder = folder.clone();
            move || Gateway::open(&folder).unwrap().standing()
        });
        assert!(!now.listening && !now.paused && now.autostart);
        assert!(now.levels.is_empty() && now.activity.is_empty());

        let now = within_a_second(move || {
            let gate = Gateway::open(&folder).unwrap();
            lock(&gate.policy).set("web", Level::Confirm).unwrap();
            lock(&gate.policy).set_paused(true).unwrap();
            lock(&gate.policy).set_autostart(false).unwrap();
            lock(&gate.audit).record("Codex", Some("web"), "exec id", Outcome::Refused, None);
            gate.port.store(4000, Ordering::Relaxed);
            // Asked twice, as the panel does each time it is opened.
            gate.standing();
            gate.standing()
        });
        assert!(now.listening && now.paused && !now.autostart);
        assert_eq!(now.levels.get("web"), Some(&Level::Confirm));
        assert_eq!(now.activity.len(), 1);
    }

    #[test]
    fn text_for_the_shell_is_quoted() {
        assert_eq!(quoted("/srv/app"), "'/srv/app'");
        assert_eq!(quoted("it's; rm -rf /"), r"'it'\''s; rm -rf /'");
    }

    #[test]
    fn long_output_is_cut_between_characters() {
        let long = "字".repeat(OUTPUT_LIMIT);
        let short = cut(&long, "文件");
        assert!(short.starts_with('字'));
        assert!(short.contains("只给出前"));
        assert!(short.len() < long.len());
        assert_eq!(cut("short", "文件"), "short");
    }

    #[test]
    fn operations_are_described_on_one_line() {
        let args = json!({ "command": "df -h", "cwd": "/srv", "path": "/etc/hosts", "content": "abc" });
        assert_eq!(describe("exec", &args), "exec df -h  （在 /srv）");
        assert_eq!(describe("file_write", &args), "file_write /etc/hosts  （3 字节）");
        assert_eq!(describe("file_read", &args), "file_read /etc/hosts");
    }

    #[test]
    fn what_an_operation_needs_is_known_before_anyone_is_asked() {
        assert_eq!(needed("exec"), ["command"]);
        assert_eq!(needed("file_write"), ["path", "content"]);
        assert!(needed("monitor").is_empty());
    }

    #[test]
    fn a_path_on_this_computer_is_whole() {
        assert!(absolute("notes.txt").is_err());
        assert!(absolute(if cfg!(windows) { r"C:\notes.txt" } else { "/tmp/notes.txt" }).is_ok());
    }
}
