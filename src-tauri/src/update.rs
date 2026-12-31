//! Updates: asks the project's releases whether there is a newer version and,
//! when told to, downloads it, replaces this app with it and starts it.
//!
//! What is downloaded is used only if it carries the signature of the key
//! whose public half is in `tauri.conf.json`: a release someone else managed
//! to publish is refused.

use std::time::Duration;

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::AppHandle;
use tauri_plugin_updater::UpdaterExt;

/// The question is small; with no answer in this time, there is no network to speak of.
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Serialize)]
pub struct Available {
    version: String,
}

#[derive(Clone, Serialize)]
pub struct Progress {
    done: u64,
    /// Missing when the server does not say how much there is.
    total: Option<u64>,
}

fn fail(error: tauri_plugin_updater::Error) -> String {
    format!("更新失败：{error}")
}

/// The newer version, if there is one.
#[tauri::command]
pub async fn update_check(app: AppHandle) -> Result<Option<Available>, String> {
    let updater = app
        .updater_builder()
        .timeout(CHECK_TIMEOUT)
        .build()
        .map_err(fail)?;
    let update = updater.check().await.map_err(fail)?;
    Ok(update.map(|update| Available {
        version: update.version,
    }))
}

/// Downloads the newer version, puts it in place of this one and starts it.
/// Returns only if that could not be done: open connections end with the app.
#[tauri::command]
pub async fn update_install(app: AppHandle, on_progress: Channel<Progress>) -> Result<(), String> {
    let update = app
        .updater()
        .map_err(fail)?
        .check()
        .await
        .map_err(fail)?
        .ok_or("已经是最新版本")?;
    let mut done = 0;
    update
        .download_and_install(
            |chunk, total| {
                done += chunk as u64;
                let _ = on_progress.send(Progress { done, total });
            },
            || {},
        )
        .await
        .map_err(fail)?;
    app.restart()
}
