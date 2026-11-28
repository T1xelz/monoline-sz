//! Talks to `sz serve` (jvm-tools): one Python process that keeps the live
//! JavaRuntime, so selecting a class answers in milliseconds.
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::runner::NO_WINDOW;

#[derive(Deserialize, Clone)]
pub struct Field {
    pub name: String,
    pub descriptor: String,
    pub flags: u32,
    pub offset: u64,
    #[serde(rename = "static")]
    pub r#static: bool,
}

#[derive(Deserialize, Clone)]
pub struct Method {
    pub name: String,
    pub descriptor: String,
    pub flags: u32,
}

#[derive(Deserialize, Clone)]
pub struct ClassInfo {
    pub name: String,
    pub klass: String,
    pub flags: u32,
    pub modifiers: Vec<String>,
    pub version: String,
    pub superclasses: Vec<String>,
    pub interfaces: Vec<String>,
    pub fields: Vec<Field>,
    pub methods: Vec<Method>,
}

pub enum ServeState {
    Starting,
    Ready,
    Failed(String),
}

enum Pending {
    Classes,
    Class(String),
    Dump,
}

#[derive(Default)]
struct DumpState {
    status: Option<String>,
    progress: Option<(u64, u64)>,
    output: Option<PathBuf>,
    errors: Vec<(String, String)>,
}

impl DumpState {
    fn start(&mut self) {
        *self = Self {
            status: Some("выгрузка…".into()),
            ..Self::default()
        };
    }

    fn finish(&mut self, result: &Value, error: Option<&str>) {
        self.progress = None;
        self.output = None;
        self.errors.clear();
        if let Some(error) = error {
            self.status = Some(format!("ошибка выгрузки: {error}"));
            return;
        }
        let written = result.get("written").and_then(Value::as_u64).unwrap_or(0);
        let output = result.get("output").and_then(Value::as_str).unwrap_or("");
        if written > 0 && !output.is_empty() {
            self.output = Some(PathBuf::from(output));
        }
        if let Some(failed) = result.get("failed").and_then(Value::as_object) {
            self.errors = failed.iter().map(|(name, error)| {
                (name.clone(), error.as_str().map(str::to_string).unwrap_or_else(|| error.to_string()))
            }).collect();
        }
        self.status = Some(format!(
            "готово, классов: {written}{}{}",
            self.output.as_ref().map(|path| format!(" -> {}", path.display())).unwrap_or_default(),
            if self.errors.is_empty() { String::new() } else { format!(", не удалось: {}", self.errors.len()) },
        ));
    }
}

pub struct Serve {
    child: Child,
    stdin: Option<ChildStdin>,
    messages: Receiver<Option<Value>>,
    stderr: Receiver<String>,
    state: ServeState,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    classes: Vec<String>,
    wanted: Option<String>,
    details: Option<Result<ClassInfo, String>>,
    dump: DumpState,
}

impl Serve {
    pub fn start(root: &Path) -> Serve {
        let tools = root.join("jvm-tools");
        let python = tools.join(".venv").join("Scripts").join("python.exe");
        let (send, messages) = channel();
        let (send_err, stderr) = channel();
        let spawned = Command::new(&python)
            .arg(tools.join("sz.py"))
            .arg("serve")
            .current_dir(&tools)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(NO_WINDOW)
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                let failed = format!("{} не запускается ({error}); выполните установку", python.display());
                let child = Command::new("cmd").args(["/C", "exit 1"]).creation_flags(NO_WINDOW).spawn().expect("cmd");
                return Serve::failed(child, failed);
            }
        };
        let stdout = child.stdout.take().expect("piped stdout");
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Ok(value) = serde_json::from_str::<Value>(&line) {
                    if send.send(Some(value)).is_err() {
                        break;
                    }
                }
            }
            let _ = send.send(None); // the process is gone
        });
        let mut pipe = child.stderr.take().expect("piped stderr");
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = pipe.read_to_string(&mut text);
            let _ = send_err.send(text);
        });
        Serve {
            stdin: child.stdin.take(),
            child,
            messages,
            stderr,
            state: ServeState::Starting,
            next_id: 1,
            pending: HashMap::new(),
            classes: Vec::new(),
            wanted: None,
            details: None,
            dump: DumpState::default(),
        }
    }

    fn failed(child: Child, error: String) -> Serve {
        let (_, messages) = channel();
        let (_, stderr) = channel();
        Serve {
            child,
            stdin: None,
            messages,
            stderr,
            state: ServeState::Failed(error),
            next_id: 1,
            pending: HashMap::new(),
            classes: Vec::new(),
            wanted: None,
            details: None,
            dump: DumpState::default(),
        }
    }

    pub fn state(&self) -> &ServeState {
        &self.state
    }

    pub fn classes(&self) -> &[String] {
        &self.classes
    }

    pub fn classes_loading(&self) -> bool {
        matches!(self.state, ServeState::Starting)
            || self.pending.values().any(|kind| matches!(kind, Pending::Classes))
    }

    pub fn details(&self) -> Option<&Result<ClassInfo, String>> {
        self.details.as_ref()
    }

    pub fn dump_status(&self) -> Option<&str> {
        self.dump.status.as_deref()
    }

    pub fn dump_progress(&self) -> Option<(u64, u64)> {
        self.dump.progress
    }

    pub fn dump_output(&self) -> Option<&Path> {
        self.dump.output.as_deref()
    }

    pub fn dump_errors(&self) -> &[(String, String)] {
        &self.dump.errors
    }

    pub fn dumping(&self) -> bool {
        self.pending.values().any(|kind| matches!(kind, Pending::Dump))
    }

    pub fn busy(&self) -> bool {
        matches!(self.state, ServeState::Starting) || !self.pending.is_empty()
    }

    fn request(&mut self, mut body: Value, kind: Pending) {
        let id = self.next_id;
        self.next_id += 1;
        body["id"] = json!(id);
        let sent = self.stdin.as_mut().is_some_and(|stdin| writeln!(stdin, "{body}").and_then(|_| stdin.flush()).is_ok());
        if sent {
            self.pending.insert(id, kind);
        } else {
            self.state = ServeState::Failed("процесс sz serve завершился".into());
        }
    }

    pub fn refresh(&mut self) {
        self.request(json!({"op": "refresh"}), Pending::Classes);
    }

    pub fn request_class(&mut self, name: &str) {
        self.wanted = Some(name.to_string());
        self.details = None;
        self.request(json!({"op": "class", "name": name}), Pending::Class(name.to_string()));
    }

    pub fn dump(&mut self, names: Vec<String>, all: bool, output: &str) {
        if self.dumping() {
            return;
        }
        self.dump.start();
        self.request(json!({"op": "dump", "names": names, "all": all, "output": output}), Pending::Dump);
    }

    pub fn poll(&mut self) {
        while let Ok(message) = self.messages.try_recv() {
            let Some(message) = message else {
                let error = self.stderr.try_recv().unwrap_or_default();
                let tail: Vec<&str> = error.lines().rev().take(3).collect();
                let reason = if tail.is_empty() { "процесс завершился".to_string() } else { tail.into_iter().rev().collect::<Vec<_>>().join(" | ") };
                self.state = ServeState::Failed(reason);
                if self.dumping() {
                    self.dump.finish(&Value::Null, Some("процесс завершился"));
                }
                self.pending.clear();
                return;
            };
            if message.get("ready").is_some() {
                self.state = ServeState::Ready;
                self.request(json!({"op": "classes"}), Pending::Classes);
                continue;
            }
            let Some(id) = message.get("id").and_then(Value::as_u64) else { continue };
            if let Some(progress) = message.get("progress").and_then(Value::as_array) {
                if !matches!(self.pending.get(&id), Some(Pending::Dump)) {
                    continue;
                }
                let done = progress.first().and_then(Value::as_u64).unwrap_or(0);
                let total = progress.get(1).and_then(Value::as_u64).unwrap_or(0);
                self.dump.progress = Some((done, total));
                self.dump.status = Some(format!("выгрузка: {done} из {total}"));
                continue;
            }
            let Some(kind) = self.pending.remove(&id) else { continue };
            let ok = message.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let error = message.get("error").and_then(Value::as_str).unwrap_or("ошибка").to_string();
            let result = message.get("result").cloned().unwrap_or(Value::Null);
            match kind {
                Pending::Classes if ok => {
                    if result.is_array() {
                        let mut names: Vec<String> = result.as_array().into_iter().flatten()
                            .filter_map(|item| item.get("name").and_then(Value::as_str).map(str::to_string))
                            .filter(|name| !name.starts_with('['))
                            .collect();
                        names.sort();
                        self.classes = names;
                    } else {
                        // refresh answered; fetch the new list
                        self.request(json!({"op": "classes"}), Pending::Classes);
                    }
                }
                Pending::Classes => self.state = ServeState::Failed(error),
                Pending::Class(name) => {
                    if self.wanted.as_deref() == Some(name.as_str()) {
                        self.details = Some(if ok { serde_json::from_value(result).map_err(|e| e.to_string()) } else { Err(error) });
                    }
                }
                Pending::Dump => {
                    self.dump.finish(&result, (!ok).then_some(error.as_str()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_dump_keeps_every_error_and_written_output() {
        let mut dump = DumpState::default();
        dump.finish(&json!({
            "written": 1,
            "output": "classes.jar",
            "failed": {"a/B": "missing metadata", "c/D": "unsupported bytecode"},
        }), None);
        assert_eq!(dump.output.as_deref(), Some(Path::new("classes.jar")));
        assert_eq!(dump.errors, vec![
            ("a/B".into(), "missing metadata".into()),
            ("c/D".into(), "unsupported bytecode".into()),
        ]);
    }

    #[test]
    fn zero_written_classes_does_not_offer_an_output() {
        let mut dump = DumpState::default();
        dump.finish(&json!({"written": 0, "output": "classes.jar", "failed": {"a/B": "failed"}}), None);
        assert!(dump.output.is_none());
        assert!(!dump.status.as_deref().unwrap().contains(" -> "));
        assert_eq!(dump.errors.len(), 1);
    }

    #[test]
    fn next_dump_clears_previous_result_and_progress() {
        let mut dump = DumpState::default();
        dump.finish(&json!({"written": 1, "output": "classes.jar", "failed": {"a/B": "failed"}}), None);
        dump.progress = Some((1, 2));
        dump.start();
        assert!(dump.output.is_none());
        assert!(dump.errors.is_empty());
        assert!(dump.progress.is_none());
        assert_eq!(dump.status.as_deref(), Some("выгрузка…"));
    }

    #[test]
    fn failed_dump_clears_progress_and_reports_error() {
        let mut dump = DumpState::default();
        dump.progress = Some((1, 2));
        dump.finish(&Value::Null, Some("disk full"));
        assert!(dump.progress.is_none());
        assert!(dump.output.is_none());
        assert_eq!(dump.status.as_deref(), Some("ошибка выгрузки: disk full"));
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        self.stdin = None; // closing stdin ends the serve loop
        let _ = self.child.kill();
    }
}
