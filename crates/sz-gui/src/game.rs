//! Whether the game is running, and which client: polled on a thread so the
//! window does not wait on the process list.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use sz_process::Process;

use crate::client::Client;

const EXECUTABLE: &str = "stalzonew.exe";
const PERIOD: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Running {
    pub pid: u32,
    pub executable: PathBuf,
    /// `None` when the executable is outside `bin_global` and `bin_ru`.
    pub client: Option<Client>,
}

/// The last state seen; the thread asks the window to repaint when it changes.
#[derive(Clone)]
pub struct Watcher(Arc<Mutex<Option<Running>>>);

impl Watcher {
    pub fn start(ctx: eframe::egui::Context) -> Self {
        let state = Arc::new(Mutex::new(None));
        let shared = Arc::clone(&state);
        thread::Builder::new()
            .name("game watcher".into())
            .spawn(move || {
                loop {
                    let now = probe();
                    let mut last = shared.lock().expect("watcher state");
                    if *last != now {
                        *last = now;
                        ctx.request_repaint();
                    }
                    drop(last);
                    thread::sleep(PERIOD);
                }
            })
            .expect("a thread can be started");
        Self(state)
    }

    pub fn running(&self) -> Option<Running> {
        self.0.lock().expect("watcher state").clone()
    }
}

fn probe() -> Option<Running> {
    let process = Process::find(EXECUTABLE).ok()?;
    let executable = process.module(EXECUTABLE).ok()?.path;
    Some(Running {
        pid: process.pid(),
        client: Client::of_path(&executable),
        executable,
    })
}
