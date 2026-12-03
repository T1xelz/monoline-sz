//! Long steps as `sz` commands in their own process: one after another, with
//! their output as a live log and a way to stop them with everything they
//! started (the Java tools).

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;

/// `CREATE_NO_WINDOW`: no console window pops up behind the command.
const NO_WINDOW: u32 = 0x0800_0000;

/// Lines kept in the log; older ones are dropped.
const LOG_LIMIT: usize = 20_000;

/// One `sz` command.
pub struct Step {
    pub title: String,
    pub arguments: Vec<String>,
}

/// How the last chain of steps ended.
pub enum Outcome {
    Done,
    Failed(String),
    Stopped,
}

pub struct Jobs {
    /// `sz.exe`, next to this window's executable.
    sz: PathBuf,
    /// Where commands run: the repository, for `data/` and the tools.
    root: PathBuf,
    queue: VecDeque<Step>,
    current: Option<Current>,
    lines: Sender<String>,
    received: Receiver<String>,
    pub log: Vec<String>,
    pub outcome: Option<Outcome>,
}

struct Current {
    title: String,
    child: Child,
    started: Instant,
}

impl Jobs {
    pub fn new(root: &Path) -> Self {
        let sz = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|folder| folder.join("sz.exe")))
            .unwrap_or_else(|| PathBuf::from("sz.exe"));
        let (lines, received) = channel();
        Self {
            sz,
            root: root.to_owned(),
            queue: VecDeque::new(),
            current: None,
            lines,
            received,
            log: Vec::new(),
            outcome: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.current.is_some()
    }

    /// The running step and how long it runs.
    pub fn running(&self) -> Option<(&str, Duration)> {
        self.current
            .as_ref()
            .map(|current| (current.title.as_str(), current.started.elapsed()))
    }

    /// Run `steps` one after another; the log starts anew.
    pub fn start(&mut self, steps: Vec<Step>, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        self.log.clear();
        self.outcome = None;
        self.queue = steps.into();
        self.next(ctx);
    }

    /// Stop the running step with every process it started; drop the rest.
    pub fn stop(&mut self) {
        self.queue.clear();
        if let Some(mut current) = self.current.take() {
            // taskkill /T ends the whole tree: sz and the Java tools under it.
            let _ = Command::new("taskkill")
                .args(["/T", "/F", "/PID", &current.child.id().to_string()])
                .creation_flags(NO_WINDOW)
                .output();
            let _ = current.child.wait();
            self.log.push("— остановлено".to_owned());
            self.outcome = Some(Outcome::Stopped);
        }
    }

    /// Take new log lines and move on when a step ends. Returns `true` when a
    /// chain of steps has just ended, so the caller reads its results again.
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        self.log.extend(self.received.try_iter());
        if self.log.len() > LOG_LIMIT {
            self.log.drain(..self.log.len() - LOG_LIMIT);
        }
        let Some(current) = &mut self.current else {
            return false;
        };
        let status = match current.child.try_wait() {
            Ok(None) => {
                // Keep the elapsed time ticking.
                ctx.request_repaint_after(Duration::from_millis(500));
                return false;
            }
            Ok(Some(status)) => status,
            Err(error) => {
                let message = format!("{}: {error}", current.title);
                self.fail(message);
                return true;
            }
        };
        // The readers may still hold the last lines.
        thread::sleep(Duration::from_millis(50));
        self.log.extend(self.received.try_iter());

        let title = current.title.clone();
        self.current = None;
        if status.success() {
            if self.queue.is_empty() {
                self.log.push(format!("— {title}: готово"));
                self.outcome = Some(Outcome::Done);
                return true;
            }
            self.next(ctx);
            false
        } else {
            self.fail(format!("{title}: ошибка ({status})"));
            true
        }
    }

    fn fail(&mut self, message: String) {
        self.queue.clear();
        self.current = None;
        self.log.push(format!("— {message}"));
        self.outcome = Some(Outcome::Failed(message));
    }

    fn next(&mut self, ctx: &egui::Context) {
        let Some(step) = self.queue.pop_front() else {
            return;
        };
        self.log
            .push(format!("— {}: sz {}", step.title, step.arguments.join(" ")));
        let spawned = Command::new(&self.sz)
            .args(&step.arguments)
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(NO_WINDOW)
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                self.fail(format!(
                    "не запускается {}: {error} (cargo build --release -p sz-cli)",
                    self.sz.display()
                ));
                return;
            }
        };
        if let Some(stdout) = child.stdout.take() {
            self.read(stdout, ctx);
        }
        if let Some(stderr) = child.stderr.take() {
            self.read(stderr, ctx);
        }
        self.current = Some(Current {
            title: step.title,
            child,
            started: Instant::now(),
        });
    }

    /// Send each line of `stream` to the log, waking the window.
    fn read(&self, stream: impl Read + Send + 'static, ctx: &egui::Context) {
        let lines = self.lines.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            for line in BufReader::new(stream).split(b'\n').map_while(Result::ok) {
                let text = String::from_utf8_lossy(&line).trim_end().to_owned();
                if lines.send(text).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        self.stop();
    }
}
