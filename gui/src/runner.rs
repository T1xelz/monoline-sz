//! A command whose output is collected line by line on background threads.
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// CREATE_NO_WINDOW: no console window flashes up for the child.
pub const NO_WINDOW: u32 = 0x0800_0000;
const MAX_LINES: usize = 5000;

pub struct Job {
    child: Mutex<Child>,
    lines: Arc<Mutex<Vec<String>>>,
    exit: Mutex<Option<i32>>,
    started: Instant,
    finished: Mutex<Option<Duration>>,
    readers: Vec<std::thread::JoinHandle<()>>,
}

impl Job {
    pub fn start(root: &Path, program: &str, args: &[&str]) -> Job {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let spawned = Command::new(program)
            .args(args)
            .current_dir(root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(NO_WINDOW)
            .spawn();
        let mut readers = Vec::new();
        let child = match spawned {
            Ok(mut child) => {
                readers.extend(collect(child.stdout.take(), &lines));
                readers.extend(collect(child.stderr.take(), &lines));
                child
            }
            Err(error) => {
                lines.lock().unwrap().push(format!("cannot start {program}: {error}"));
                // A finished stand-in, so the job reports a failure instead of running forever.
                Command::new("cmd").args(["/C", "exit 1"]).creation_flags(NO_WINDOW).spawn().expect("cmd")
            }
        };
        Job {
            child: Mutex::new(child),
            lines,
            exit: Mutex::new(None),
            started: Instant::now(),
            finished: Mutex::new(None),
            readers,
        }
    }

    pub fn lines(&self) -> MutexGuard<'_, Vec<String>> {
        self.lines.lock().unwrap()
    }

    pub fn exit_code(&self) -> Option<i32> {
        let mut exit = self.exit.lock().unwrap();
        if exit.is_none() {
            if let Ok(Some(status)) = self.child.lock().unwrap().try_wait() {
                *exit = Some(status.code().unwrap_or(-1));
                *self.finished.lock().unwrap() = Some(self.started.elapsed());
            }
        }
        // A finished process can still have unread pipe data, including a dialog result.
        exit.filter(|_| self.readers.iter().all(std::thread::JoinHandle::is_finished))
    }

    pub fn running(&self) -> bool {
        self.exit_code().is_none()
    }

    pub fn elapsed(&self) -> Duration {
        self.finished.lock().unwrap().unwrap_or_else(|| self.started.elapsed())
    }

    /// Stops the whole tree: sz.cmd starts PowerShell, which starts Python or Java.
    pub fn kill(&self) {
        let pid = self.child.lock().unwrap().id().to_string();
        let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &pid]).creation_flags(NO_WINDOW).status();
    }
}

/// Reads a pipe on its own thread; `\r` (progress counters) also ends a line.
fn collect(pipe: Option<impl Read + Send + 'static>, lines: &Arc<Mutex<Vec<String>>>) -> Option<std::thread::JoinHandle<()>> {
    let mut pipe = pipe?;
    let lines = Arc::clone(lines);
    Some(std::thread::spawn(move || {
        let mut buffer = [0u8; 4096];
        let mut pending = Vec::new();
        loop {
            let read = match pipe.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            for &byte in &buffer[..read] {
                if byte == b'\n' || byte == b'\r' {
                    push(&lines, &mut pending);
                } else {
                    pending.push(byte);
                }
            }
        }
        push(&lines, &mut pending);
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_job_has_collected_its_last_output_line() {
        let job = Job::start(Path::new("."), "cmd", &["/C", "echo dialog-result"]);
        let deadline = Instant::now() + Duration::from_secs(10);
        while job.running() {
            assert!(Instant::now() < deadline, "job did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(job.exit_code(), Some(0));
        assert_eq!(*job.lines(), vec!["dialog-result"]);
    }
}

fn push(lines: &Mutex<Vec<String>>, pending: &mut Vec<u8>) {
    if pending.iter().all(u8::is_ascii_whitespace) {
        pending.clear();
        return;
    }
    let text = String::from_utf8_lossy(pending).into_owned();
    pending.clear();
    let mut lines = lines.lock().unwrap();
    // A counter like "  1200/30692" replaces the previous one instead of piling up.
    let counter = |line: &str| line.trim().split('/').all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
    if counter(&text) && lines.last().is_some_and(|last| counter(last)) {
        lines.pop();
    }
    lines.push(text);
    let excess = lines.len().saturating_sub(MAX_LINES);
    lines.drain(..excess);
}
