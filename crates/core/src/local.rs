//! A shell on this computer, for the "local" terminal tab.

use std::io::{Read, Write};
use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;

use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};

use crate::{Error, Result};

pub struct LocalShell {
    master: Mutex<Box<dyn MasterPty + Send>>,
    /// Input goes through a thread: writing blocks while the shell is busy, and
    /// must not hold up the caller.
    input: Sender<Vec<u8>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        cols,
        rows,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn pty_error(error: impl std::fmt::Display) -> Error {
    Error::Other(format!("本地终端错误：{error}"))
}

impl LocalShell {
    /// `on_data` and `on_exit` are called from a background thread.
    pub fn spawn(
        cols: u16,
        rows: u16,
        mut on_data: impl FnMut(Vec<u8>) + Send + 'static,
        on_exit: impl FnOnce() + Send + 'static,
    ) -> Result<Self> {
        let pair = native_pty_system()
            .openpty(size(cols, rows))
            .map_err(pty_error)?;

        let mut command = CommandBuilder::new_default_prog();
        command.env("TERM", "xterm-256color");
        // Applications started from Finder have no locale set.
        if std::env::var_os("LANG").is_none() {
            command.env("LANG", "en_US.UTF-8");
        }
        if let Some(home) = std::env::var_os("HOME") {
            command.cwd(home);
        }
        let mut child = pair.slave.spawn_command(command).map_err(pty_error)?;
        let killer = child.clone_killer();
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().map_err(pty_error)?;
        let mut writer = pair.master.take_writer().map_err(pty_error)?;
        let (input, inputs) = channel::<Vec<u8>>();
        std::thread::spawn(move || {
            // Ends when the sender is dropped with the shell.
            for data in inputs {
                if writer
                    .write_all(&data)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        std::thread::spawn(move || {
            let mut buffer = vec![0; 64 * 1024];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => on_data(buffer[..n].to_vec()),
                }
            }
            let _ = child.wait();
            on_exit();
        });

        Ok(Self {
            master: Mutex::new(pair.master),
            input,
            killer: Mutex::new(killer),
        })
    }

    pub fn write(&self, data: &[u8]) -> Result<()> {
        self.input.send(data.to_vec()).map_err(pty_error)
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        self.master
            .lock()
            .map_err(pty_error)?
            .resize(size(cols, rows))
            .map_err(pty_error)
    }
}

impl Drop for LocalShell {
    fn drop(&mut self) {
        if let Ok(mut killer) = self.killer.lock() {
            let _ = killer.kill();
        }
    }
}
