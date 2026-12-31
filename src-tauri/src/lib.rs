//! Tauri commands: the bridge between the web UI and `holoshell-core`.

mod cli;
mod gateway;
mod integrations;
mod mcp;
mod picker;
mod update;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use holoshell_core::edit::{Charset, TextFile};
use holoshell_core::geo::{self, HostPlace, PublicLocation};
use holoshell_core::hosts::{AuthMethod, Host, HostStore, Location};
use holoshell_core::local::LocalShell;
use holoshell_core::monitor::{self, Monitor, Snapshot};
use holoshell_core::output::Outbox;
use holoshell_core::session::{HostKeyInfo, HostKeyPolicy, HostKeyPrompt, Session};
use holoshell_core::sftp::{Contents, FolderProgress, FolderSummary, Listing};
use holoshell_core::{search, secrets, Error};
use russh::ChannelMsg;
use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{mpsc, oneshot};

const PROMPT_TIMEOUT: Duration = Duration::from_secs(90);

type CommandResult<T> = Result<T, String>;

fn fail(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while holding one of these locks leaves the map usable.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Clone)]
struct Connection {
    session: Arc<Session>,
    monitor: Arc<Mutex<Monitor>>,
}

enum Input {
    Data(Vec<u8>),
    Resize(u16, u16),
}

/// Output of a terminal; given up when the terminal is forgotten.
struct Output(Arc<Outbox>);

impl Drop for Output {
    fn drop(&mut self) {
        self.0.abandon();
    }
}

enum Terminal {
    Local(Arc<LocalShell>, Output),
    Remote {
        host_id: String,
        /// The order shells were asked for, which is the order they started in.
        order: u64,
        input: mpsc::UnboundedSender<Input>,
        output: Output,
    },
}

struct AppState {
    hosts: Mutex<HostStore>,
    known_hosts: PathBuf,
    connections: Mutex<HashMap<String, Connection>>,
    connecting: Mutex<HashMap<String, oneshot::Sender<()>>>,
    prompts: Arc<Mutex<HashMap<u64, oneshot::Sender<bool>>>>,
    next_prompt: Arc<AtomicU64>,
    terminals: Mutex<HashMap<String, Terminal>>,
    next_terminal: AtomicU64,
    transfers: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// What AI tools may do, and their way in.
    agent: gateway::Gateway,
}

impl AppState {
    fn connection(&self, host_id: &str) -> CommandResult<Connection> {
        lock(&self.connections)
            .get(host_id)
            .filter(|c| !c.session.is_closed())
            .cloned()
            .ok_or_else(|| "主机未连接".into())
    }

    /// Forgets a connection and closes its terminals.
    fn drop_connection(&self, host_id: &str) -> Option<Connection> {
        lock(&self.terminals).retain(|_, terminal| {
            !matches!(terminal, Terminal::Remote { host_id: owner, .. } if owner == host_id)
        });
        lock(&self.connections).remove(host_id)
    }
}

#[tauri::command]
async fn locate_self() -> CommandResult<PublicLocation> {
    geo::locate().await.map_err(fail)
}

// ---- hosts ---------------------------------------------------------------

#[tauri::command]
fn list_hosts(state: State<'_, AppState>) -> Vec<Host> {
    lock(&state.hosts).list().to_vec()
}

/// `secret`: `None` keeps the stored one, an empty string removes it.
#[tauri::command]
async fn save_host(
    state: State<'_, AppState>,
    host: Host,
    secret: Option<String>,
) -> CommandResult<Host> {
    let previous = lock(&state.hosts).get(&host.id).ok().cloned();
    let saved = lock(&state.hosts).save(host).map_err(fail)?;
    // Its address or account may have changed: AI tools get a new connection.
    state.agent.forget(&saved.id).await;
    let auth_changed = previous
        .is_some_and(|p| std::mem::discriminant(&p.auth) != std::mem::discriminant(&saved.auth));
    match secret.as_deref() {
        _ if saved.auth == AuthMethod::Agent => secrets::delete(&saved.id),
        Some("") => secrets::delete(&saved.id),
        Some(value) => secrets::set(&saved.id, value),
        None if auth_changed => secrets::delete(&saved.id),
        None => Ok(()),
    }
    .map_err(fail)?;
    Ok(saved)
}

#[tauri::command]
async fn delete_host(state: State<'_, AppState>, id: String) -> CommandResult<()> {
    if let Some(connection) = state.drop_connection(&id) {
        let _ = connection.session.disconnect().await;
    }
    lock(&state.hosts).delete(&id).map_err(fail)?;
    state.agent.close(&id);
    state.agent.forget(&id).await;
    secrets::delete(&id).map_err(fail)
}

/// Looks up where a host's address is and stores the answer.
#[tauri::command]
async fn locate_host(state: State<'_, AppState>, id: String) -> CommandResult<Host> {
    let address = lock(&state.hosts).get(&id).map_err(fail)?.address.clone();
    let place = geo::locate_host(&address).await.map_err(fail)?;
    let lan = place == HostPlace::Lan;
    let location = match place {
        HostPlace::City { name, lat, lon } => Some(Location {
            code: name.clone(),
            name,
            lat,
            lon,
        }),
        HostPlace::Lan | HostPlace::Unknown => None,
    };
    lock(&state.hosts)
        .set_location(&id, &address, location, lan)
        .map_err(fail)
}

// ---- connections ---------------------------------------------------------

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct PromptEvent {
    id: u64,
    host_id: String,
    #[serde(flatten)]
    key: HostKeyInfo,
}

fn host_key_prompt(app: AppHandle, state: &AppState, host_id: String) -> HostKeyPrompt {
    let prompts = state.prompts.clone();
    let next = state.next_prompt.clone();
    Arc::new(move |key| {
        let (app, prompts, host_id) = (app.clone(), prompts.clone(), host_id.clone());
        let id = next.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            let (sender, receiver) = oneshot::channel();
            lock(&prompts).insert(id, sender);
            let sent = app.emit("hostkey-prompt", PromptEvent { id, host_id, key });
            let accepted = sent.is_ok()
                && matches!(
                    tokio::time::timeout(PROMPT_TIMEOUT, receiver).await,
                    Ok(Ok(true))
                );
            lock(&prompts).remove(&id);
            accepted
        })
    })
}

#[tauri::command]
fn answer_host_key(state: State<'_, AppState>, id: u64, accept: bool) {
    if let Some(sender) = lock(&state.prompts).remove(&id) {
        let _ = sender.send(accept);
    }
}

#[tauri::command]
async fn connect(app: AppHandle, state: State<'_, AppState>, host_id: String) -> CommandResult<()> {
    if state.connection(&host_id).is_ok() {
        return Ok(());
    }
    let host = lock(&state.hosts).get(&host_id).map_err(fail)?.clone();
    let secret = match host.auth {
        AuthMethod::Agent => None,
        // The keychain may put up a prompt: keep that off the async workers.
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
            .map(|h| h.join(".ssh/known_hosts")),
        prompt: host_key_prompt(app.clone(), &state, host_id.clone()),
    };

    let (cancel, cancelled) = oneshot::channel();
    lock(&state.connecting).insert(host_id.clone(), cancel);
    let result = tokio::select! {
        result = Session::connect(&host, secret, policy) => result,
        _ = cancelled => Err(Error::Cancelled),
    };
    lock(&state.connecting).remove(&host_id);

    let session = Arc::new(result.map_err(fail)?);
    // Terminals of a previous, dead connection to this host are stale.
    state.drop_connection(&host_id);
    lock(&state.connections).insert(
        host_id,
        Connection {
            session,
            monitor: Arc::default(),
        },
    );
    Ok(())
}

/// Round trip time to a connected host, in milliseconds.
#[tauri::command]
async fn ping(state: State<'_, AppState>, host_id: String) -> CommandResult<u64> {
    let connection = state.connection(&host_id)?;
    let latency = connection.session.ping().await.map_err(fail)?;
    Ok(latency.as_millis() as u64)
}

#[tauri::command]
fn cancel_connect(state: State<'_, AppState>, host_id: String) {
    if let Some(cancel) = lock(&state.connecting).remove(&host_id) {
        let _ = cancel.send(());
    }
}

#[tauri::command]
async fn disconnect(state: State<'_, AppState>, host_id: String) -> CommandResult<()> {
    if let Some(connection) = state.drop_connection(&host_id) {
        if !connection.session.is_closed() {
            connection.session.disconnect().await.map_err(fail)?;
        }
    }
    Ok(())
}

#[tauri::command]
async fn monitor_sample(state: State<'_, AppState>, host_id: String) -> CommandResult<Snapshot> {
    let connection = state.connection(&host_id)?;
    let output = connection
        .session
        .exec(&monitor::command())
        .await
        .map_err(fail)?;
    let snapshot = lock(&connection.monitor).ingest(&output, Instant::now());
    Ok(snapshot)
}

// ---- terminals -----------------------------------------------------------

/// Opens a shell on `host_id`, or on this computer when it is `None`.
/// Output arrives on `on_data` as raw bytes; `term-exit` carries the id.
#[tauri::command]
async fn term_open(
    app: AppHandle,
    state: State<'_, AppState>,
    term_id: String,
    host_id: Option<String>,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
) -> CommandResult<()> {
    let outbox = Arc::new(Outbox::default());
    // Sends what the screen can take, then reports the end of the terminal.
    let deliver = {
        let (outbox, app, exit_id) = (outbox.clone(), app.clone(), term_id.clone());
        async move {
            while let Some(batch) = outbox.next().await {
                let _ = on_data.send(InvokeResponseBody::Raw(batch));
            }
            lock(&app.state::<AppState>().terminals).remove(&exit_id);
            let _ = app.emit("term-exit", exit_id);
        }
    };

    let Some(host_id) = host_id else {
        let (data, end) = (outbox.clone(), outbox.clone());
        let shell = LocalShell::spawn(
            cols,
            rows,
            move |bytes| data.push(&bytes),
            move || end.close(),
        )
        .map_err(fail)?;
        lock(&state.terminals).insert(term_id, Terminal::Local(Arc::new(shell), Output(outbox)));
        tauri::async_runtime::spawn(deliver);
        return Ok(());
    };

    let connection = state.connection(&host_id)?;
    let order = state.next_terminal.fetch_add(1, Ordering::Relaxed);
    let channel = connection
        .session
        .shell(cols.into(), rows.into())
        .await
        .map_err(fail)?;
    let (mut reader, writer) = channel.split();
    let (input, mut inputs) = mpsc::unbounded_channel();
    lock(&state.terminals).insert(
        term_id,
        Terminal::Remote {
            host_id,
            order,
            input,
            output: Output(outbox.clone()),
        },
    );
    tauri::async_runtime::spawn(deliver);

    // Writing and reading are separate tasks: a paste larger than the SSH
    // window must not stop the output from being drained.
    tauri::async_runtime::spawn(async move {
        while let Some(input) = inputs.recv().await {
            let sent = match input {
                Input::Data(data) => writer.data_bytes(data).await,
                Input::Resize(cols, rows) => {
                    writer.window_change(cols.into(), rows.into(), 0, 0).await
                }
            };
            if sent.is_err() {
                break;
            }
        }
        let _ = writer.close().await;
    });
    tauri::async_runtime::spawn(async move {
        while let Some(message) = reader.wait().await {
            match message {
                ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                    outbox.push(&data)
                }
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        outbox.close();
    });
    Ok(())
}

/// The screen has taken in this much of a terminal's output.
#[tauri::command]
fn term_shown(state: State<'_, AppState>, term_id: String, bytes: usize) {
    if let Some(
        Terminal::Local(_, output) | Terminal::Remote { output, .. },
    ) = lock(&state.terminals).get(&term_id)
    {
        output.0.shown(bytes);
    }
}

/// The directory the shell of an SSH terminal is in. `None` while it cannot be
/// told apart, for one while a new shell is still starting.
#[tauri::command]
async fn term_cwd(state: State<'_, AppState>, term_id: String) -> CommandResult<Option<String>> {
    let (host_id, rank, open) = {
        let terminals = lock(&state.terminals);
        let Some(Terminal::Remote { host_id, order, .. }) = terminals.get(&term_id) else {
            return Ok(None);
        };
        let mut orders: Vec<u64> = terminals
            .values()
            .filter_map(|t| match t {
                Terminal::Remote {
                    host_id: owner,
                    order,
                    ..
                } if owner == host_id => Some(*order),
                _ => None,
            })
            .collect();
        orders.sort_unstable();
        let rank = orders.partition_point(|o| o < order);
        (host_id.clone(), rank, orders.len())
    };
    let connection = state.connection(&host_id)?;
    let directories = connection
        .session
        .shell_directories()
        .await
        .map_err(fail)?
        .ok_or("目录跟随仅支持 Linux 服务器")?;
    // With a shell missing or extra, the ranks would point at the wrong one.
    Ok((directories.len() == open).then(|| directories[rank].clone()))
}

// Synchronous on purpose: these run one after another in the order the UI sent
// them, so keystrokes cannot overtake each other.
#[tauri::command]
fn term_write(state: State<'_, AppState>, term_id: String, data: String) -> CommandResult<()> {
    let local = match lock(&state.terminals).get(&term_id) {
        Some(Terminal::Local(shell, _)) => shell.clone(),
        Some(Terminal::Remote { input, .. }) => {
            return input.send(Input::Data(data.into_bytes())).map_err(fail);
        }
        None => return Ok(()),
    };
    local.write(data.as_bytes()).map_err(fail)
}

#[tauri::command]
fn term_resize(
    state: State<'_, AppState>,
    term_id: String,
    cols: u16,
    rows: u16,
) -> CommandResult<()> {
    match lock(&state.terminals).get(&term_id) {
        Some(Terminal::Local(shell, _)) => shell.resize(cols, rows).map_err(fail),
        Some(Terminal::Remote { input, .. }) => input.send(Input::Resize(cols, rows)).map_err(fail),
        None => Ok(()),
    }
}

#[tauri::command]
fn term_close(state: State<'_, AppState>, term_id: String) {
    lock(&state.terminals).remove(&term_id);
}

// ---- files ---------------------------------------------------------------

#[derive(Serialize, Clone)]
struct Progress {
    done: u64,
    total: u64,
}

fn progress_reporter(channel: Channel<Progress>) -> impl FnMut(u64, u64) + Send {
    let mut last = Instant::now();
    move |done, total| {
        if done == 0 || done >= total || last.elapsed() >= Duration::from_millis(80) {
            last = Instant::now();
            let _ = channel.send(Progress { done, total });
        }
    }
}

fn folder_reporter(channel: Channel<FolderProgress>) -> impl FnMut(&FolderProgress) + Send {
    let mut last: Option<Instant> = None;
    move |progress| {
        let finished = progress.files_done >= progress.files;
        if finished || last.is_none_or(|at| at.elapsed() >= Duration::from_millis(80)) {
            last = Some(Instant::now());
            let _ = channel.send(progress.clone());
        }
    }
}

#[tauri::command]
async fn sftp_list(
    state: State<'_, AppState>,
    host_id: String,
    path: String,
) -> CommandResult<Listing> {
    let connection = state.connection(&host_id)?;
    connection.session.list_dir(&path).await.map_err(fail)
}

/// Stopped with `sftp_cancel`, keeping what was found until then.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn sftp_search(
    state: State<'_, AppState>,
    host_id: String,
    search_id: String,
    path: String,
    query: String,
    recursive: bool,
    content: bool,
    on_update: Channel<search::Update>,
) -> CommandResult<search::Summary> {
    let connection = state.connection(&host_id)?;
    let cancel = Arc::new(AtomicBool::new(false));
    lock(&state.transfers).insert(search_id.clone(), cancel.clone());
    let result = connection
        .session
        .search(&path, &query, recursive, content, &cancel, |update| {
            let _ = on_update.send(update);
        })
        .await;
    lock(&state.transfers).remove(&search_id);
    result.map_err(fail)
}

#[tauri::command]
async fn sftp_read_text(
    state: State<'_, AppState>,
    host_id: String,
    path: String,
    encoding: Option<Charset>,
) -> CommandResult<TextFile> {
    let connection = state.connection(&host_id)?;
    connection
        .session
        .read_text(&path, encoding)
        .await
        .map_err(fail)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn sftp_write_text(
    state: State<'_, AppState>,
    host_id: String,
    path: String,
    text: String,
    encoding: Charset,
    bom: bool,
    crlf: bool,
    expected: Option<String>,
    backup: Option<String>,
) -> CommandResult<String> {
    let connection = state.connection(&host_id)?;
    connection
        .session
        .write_text(
            &path,
            &text,
            encoding,
            bom,
            crlf,
            expected.as_deref(),
            backup.as_deref(),
        )
        .await
        .map_err(fail)
}

#[tauri::command]
async fn sftp_exists(
    state: State<'_, AppState>,
    host_id: String,
    path: String,
) -> CommandResult<bool> {
    let connection = state.connection(&host_id)?;
    connection.session.remote_exists(&path).await.map_err(fail)
}

#[tauri::command]
async fn sftp_download(
    state: State<'_, AppState>,
    host_id: String,
    transfer_id: String,
    remote: String,
    local: PathBuf,
    on_progress: Channel<Progress>,
) -> CommandResult<()> {
    let connection = state.connection(&host_id)?;
    let cancel = Arc::new(AtomicBool::new(false));
    lock(&state.transfers).insert(transfer_id.clone(), cancel.clone());
    let result = connection
        .session
        .download(&remote, &local, &cancel, progress_reporter(on_progress))
        .await;
    lock(&state.transfers).remove(&transfer_id);
    result.map_err(fail)
}

#[tauri::command]
async fn sftp_upload(
    state: State<'_, AppState>,
    host_id: String,
    transfer_id: String,
    local: PathBuf,
    remote: String,
    on_progress: Channel<Progress>,
) -> CommandResult<()> {
    let connection = state.connection(&host_id)?;
    let cancel = Arc::new(AtomicBool::new(false));
    lock(&state.transfers).insert(transfer_id.clone(), cancel.clone());
    let result = connection
        .session
        .upload(&local, &remote, &cancel, progress_reporter(on_progress))
        .await;
    lock(&state.transfers).remove(&transfer_id);
    result.map_err(fail)
}

#[tauri::command]
async fn sftp_upload_folder(
    state: State<'_, AppState>,
    host_id: String,
    transfer_id: String,
    local: PathBuf,
    remote: String,
    on_progress: Channel<FolderProgress>,
) -> CommandResult<FolderSummary> {
    let connection = state.connection(&host_id)?;
    let cancel = Arc::new(AtomicBool::new(false));
    lock(&state.transfers).insert(transfer_id.clone(), cancel.clone());
    let result = connection
        .session
        .upload_folder(&local, &remote, &cancel, folder_reporter(on_progress))
        .await;
    lock(&state.transfers).remove(&transfer_id);
    result.map_err(fail)
}

#[tauri::command]
async fn sftp_download_folder(
    state: State<'_, AppState>,
    host_id: String,
    transfer_id: String,
    remote: String,
    local: PathBuf,
    on_progress: Channel<FolderProgress>,
) -> CommandResult<FolderSummary> {
    let connection = state.connection(&host_id)?;
    let cancel = Arc::new(AtomicBool::new(false));
    lock(&state.transfers).insert(transfer_id.clone(), cancel.clone());
    let result = connection
        .session
        .download_folder(&remote, &local, &cancel, folder_reporter(on_progress))
        .await;
    lock(&state.transfers).remove(&transfer_id);
    result.map_err(fail)
}

#[tauri::command]
async fn sftp_inspect(
    state: State<'_, AppState>,
    host_id: String,
    transfer_id: String,
    path: String,
) -> CommandResult<Contents> {
    let connection = state.connection(&host_id)?;
    let cancel = Arc::new(AtomicBool::new(false));
    lock(&state.transfers).insert(transfer_id.clone(), cancel.clone());
    let result = connection.session.inspect(&path, &cancel).await;
    lock(&state.transfers).remove(&transfer_id);
    result.map_err(fail)
}

#[tauri::command]
async fn sftp_remove(
    state: State<'_, AppState>,
    host_id: String,
    transfer_id: String,
    path: String,
    on_progress: Channel<FolderProgress>,
) -> CommandResult<()> {
    let connection = state.connection(&host_id)?;
    let cancel = Arc::new(AtomicBool::new(false));
    lock(&state.transfers).insert(transfer_id.clone(), cancel.clone());
    let result = connection
        .session
        .remove(&path, &cancel, folder_reporter(on_progress))
        .await;
    lock(&state.transfers).remove(&transfer_id);
    result.map_err(fail)
}

#[tauri::command]
fn local_exists(path: PathBuf) -> bool {
    path.exists()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Picked {
    path: PathBuf,
    is_dir: bool,
}

/// Asks for one local file or folder to upload.
#[tauri::command]
async fn pick_upload(window: tauri::WebviewWindow) -> CommandResult<Option<Picked>> {
    let path = picker::file_or_folder(window).await?;
    Ok(path.map(|path| Picked {
        is_dir: path.is_dir(),
        path,
    }))
}

#[tauri::command]
fn sftp_cancel(state: State<'_, AppState>, transfer_id: String) {
    if let Some(cancel) = lock(&state.transfers).get(&transfer_id) {
        cancel.store(true, Ordering::Relaxed);
    }
}

/// The menu bar of the Mac: the app's own menu and Window.
///
/// The commands of the usual Edit menu are kept, a level down in the app's
/// menu: ⌘C, ⌘V and the like are shortcuts of menu items, and with the items
/// gone they would do nothing in the terminal and the editor. Full screen and
/// closing the window, from the View and File menus, are under Window.
#[cfg(target_os = "macos")]
fn menu(app: &AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{
        AboutMetadata, Menu, PredefinedMenuItem as Item, Submenu, WINDOW_SUBMENU_ID,
    };

    let package = app.package_info();
    let about = AboutMetadata {
        name: Some(package.name.clone()),
        version: Some(package.version.to_string()),
        ..Default::default()
    };
    let edit = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &Item::undo(app, None)?,
            &Item::redo(app, None)?,
            &Item::separator(app)?,
            &Item::cut(app, None)?,
            &Item::copy(app, None)?,
            &Item::paste(app, None)?,
            &Item::select_all(app, None)?,
        ],
    )?;
    let application = Submenu::with_items(
        app,
        package.name.clone(),
        true,
        &[
            &Item::about(app, None, Some(about))?,
            &Item::separator(app)?,
            &edit,
            &Item::separator(app)?,
            &Item::services(app, None)?,
            &Item::separator(app)?,
            &Item::hide(app, None)?,
            &Item::hide_others(app, None)?,
            &Item::separator(app)?,
            &Item::quit(app, None)?,
        ],
    )?;
    // Under this name the system adds the list of windows to it.
    let window = Submenu::with_id_and_items(
        app,
        WINDOW_SUBMENU_ID,
        "Window",
        true,
        &[
            &Item::minimize(app, None)?,
            &Item::maximize(app, None)?,
            &Item::fullscreen(app, None)?,
            &Item::separator(app)?,
            &Item::close_window(app, None)?,
        ],
    )?;
    Menu::with_items(app, &[&application, &window])
}

pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder.menu(menu);
    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .on_window_event(|window, event| {
            // As Mac apps do: closing the window only puts the app away, with
            // its connections and unsaved text. The Dock icon brings it back
            // and ⌘Q quits.
            #[cfg(target_os = "macos")]
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                // Hiding the app, not the window, also works in full screen.
                let _ = window.app_handle().hide();
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (window, event);
        })
        .setup(|app| {
            let dir = app.path().app_config_dir()?;
            app.manage(AppState {
                hosts: Mutex::new(HostStore::open(dir.join("hosts.json"))?),
                known_hosts: dir.join("known_hosts"),
                connections: Mutex::default(),
                connecting: Mutex::default(),
                prompts: Arc::default(),
                next_prompt: Arc::default(),
                terminals: Mutex::default(),
                next_terminal: AtomicU64::default(),
                transfers: Mutex::default(),
                agent: gateway::Gateway::open(&dir)?,
            });
            gateway::start(app.handle().clone());
            // Started by an AI tool that found the app closed: the window is
            // put away, for the user to bring up when they want it.
            if std::env::args().any(|arg| arg == "--background") {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.minimize();
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            locate_self,
            list_hosts,
            save_host,
            delete_host,
            locate_host,
            answer_host_key,
            connect,
            cancel_connect,
            ping,
            disconnect,
            monitor_sample,
            term_open,
            term_cwd,
            term_write,
            term_resize,
            term_close,
            term_shown,
            sftp_list,
            sftp_search,
            sftp_read_text,
            sftp_write_text,
            sftp_exists,
            sftp_download,
            sftp_upload,
            sftp_upload_folder,
            pick_upload,
            sftp_download_folder,
            sftp_inspect,
            sftp_remove,
            local_exists,
            sftp_cancel,
            update::update_check,
            update::update_install,
            gateway::agent_panel,
            gateway::agent_set_level,
            gateway::agent_answer,
            gateway::agent_set_paused,
            gateway::agent_set_autostart,
            gateway::agent_tool_preview,
            gateway::agent_tool_install,
            gateway::agent_tool_remove,
        ])
        .run(context())
        .expect("error while running HoloShell");
}

/// The app as it was built: its settings, name and pages.
fn context() -> tauri::Context {
    tauri::generate_context!()
}

/// What the program was started to do other than show its window: `mcp`, the
/// server an AI tool starts, or one of the commands of `cli.rs`. Gives the
/// status to end with, or `None` where the window is what is wanted.
pub fn command_line(args: &[String]) -> Option<i32> {
    let (client, rest) = match args {
        [flag, name, rest @ ..] if flag == "--client" => (Some(name.as_str()), rest),
        _ => (None, args),
    };
    let (command, rest) = rest.split_first()?;
    let known = command == "mcp" || cli::COMMANDS.contains(&command.as_str());
    if !known {
        return None;
    }
    // Where the running app says how to reach it: its settings folder.
    let identifier = context().config().identifier.clone();
    let Some(dir) = dirs::config_dir().map(|dir| dir.join(identifier)) else {
        eprintln!("holoshell: no settings folder on this system");
        return Some(1);
    };
    Some(if command == "mcp" {
        mcp::run(&dir, client, rest)
    } else {
        cli::run(&dir, client, command, rest)
    })
}
