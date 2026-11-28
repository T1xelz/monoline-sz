//! Talks to `sz serve` (jvm-tools): one Python process that keeps the live
//! JavaRuntime, so selecting a class answers in milliseconds.
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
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
    dump: Option<String>,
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
            dump: None,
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
            dump: None,
        }
    }

    pub fn state(&self) -> &ServeState {
        &self.state
    }

    pub fn classes(&self) -> &[String] {
        &self.classes
    }

    pub fn details(&self) -> Option<&Result<ClassInfo, String>> {
        self.details.as_ref()
    }

    pub fn dump_status(&self) -> Option<&str> {
        self.dump.as_deref()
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
        self.dump = Some("выгрузка…".into());
        self.request(json!({"op": "dump", "names": names, "all": all, "output": output}), Pending::Dump);
    }

    pub fn poll(&mut self) {
        while let Ok(message) = self.messages.try_recv() {
            let Some(message) = message else {
                let error = self.stderr.try_recv().unwrap_or_default();
                let tail: Vec<&str> = error.lines().rev().take(3).collect();
                let reason = if tail.is_empty() { "процесс завершился".to_string() } else { tail.into_iter().rev().collect::<Vec<_>>().join(" | ") };
                self.state = ServeState::Failed(reason);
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
                let done = progress.first().and_then(Value::as_u64).unwrap_or(0);
                let total = progress.get(1).and_then(Value::as_u64).unwrap_or(0);
                self.dump = Some(format!("выгрузка: {done} из {total}"));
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
                    self.dump = Some(if ok {
                        let written = result.get("written").and_then(Value::as_u64).unwrap_or(0);
                        let failed = result.get("failed").and_then(Value::as_object).map_or(0, |map| map.len());
                        let output = result.get("output").and_then(Value::as_str).unwrap_or("");
                        format!("готово, классов: {written} -> {output}{}", if failed > 0 { format!(", не удалось: {failed}") } else { String::new() })
                    } else {
                        format!("ошибка выгрузки: {error}")
                    });
                }
            }
        }
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        self.stdin = None; // closing stdin ends the serve loop
        let _ = self.child.kill();
    }
}
