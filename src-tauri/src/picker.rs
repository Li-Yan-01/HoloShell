//! A file chooser that accepts either a file or a folder.
//!
//! The dialog plugin only offers one or the other, so on macOS the open panel
//! is set up here directly.

use std::path::PathBuf;

use tauri::WebviewWindow;
#[cfg(target_os = "macos")]
use tokio::sync::oneshot;

/// Shows the panel as a sheet of `window`. `None` means it was cancelled.
#[cfg(target_os = "macos")]
pub async fn file_or_folder(window: WebviewWindow) -> Result<Option<PathBuf>, String> {
    let (sender, receiver) = oneshot::channel();
    let parent = window.clone();
    // AppKit may only be used from the main thread.
    window
        .run_on_main_thread(move || {
            if let Err(error) = mac::show(&parent, sender) {
                eprintln!("open panel: {error}");
            }
        })
        .map_err(|e| e.to_string())?;
    receiver.await.map_err(|_| "无法打开文件选择窗口".into())
}

#[cfg(not(target_os = "macos"))]
pub async fn file_or_folder(_: WebviewWindow) -> Result<Option<PathBuf>, String> {
    Err("当前系统的选择窗口不能同时选文件和文件夹".into())
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::Cell;

    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponse, NSModalResponseOK, NSOpenPanel, NSWindow};
    use objc2_foundation::NSString;

    use super::*;

    pub fn show(
        window: &WebviewWindow,
        sender: oneshot::Sender<Option<PathBuf>>,
    ) -> Result<(), String> {
        let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
        let pointer = window.ns_window().map_err(|e| e.to_string())?;
        // SAFETY: Tauri returns the live NSWindow behind `window`, and this
        // runs on the main thread, where AppKit objects are used.
        let parent = unsafe { pointer.cast::<NSWindow>().as_ref() }.ok_or("window is gone")?;

        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(true);
        panel.setAllowsMultipleSelection(false);
        panel.setMessage(Some(&NSString::from_str("选择要上传的文件或文件夹")));
        panel.setPrompt(Some(&NSString::from_str("上传")));

        let chosen = panel.clone();
        let sender = Cell::new(Some(sender));
        let done = RcBlock::new(move |response: NSModalResponse| {
            let path = (response == NSModalResponseOK)
                .then(|| chosen.URL().and_then(|url| url.path()))
                .flatten()
                .map(|path| PathBuf::from(path.to_string()));
            if let Some(sender) = sender.take() {
                let _ = sender.send(path);
            }
        });
        panel.beginSheetModalForWindow_completionHandler(parent, &done);
        Ok(())
    }
}
