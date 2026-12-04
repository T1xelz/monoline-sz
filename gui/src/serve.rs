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

#[derive(Deserialize, Clone)]
pub struct InspectedValue {
    pub display: String,
    pub address: Option<String>,
    pub class_name: Option<String>,
}

#[derive(Deserialize, Clone)]
pub struct InspectedField {
    pub name: String,
    pub descriptor: String,
    pub declaring_class: String,
    pub value: Option<InspectedValue>,
    pub error: Option<String>,
}

#[derive(Deserialize, Clone)]
pub struct Inspection {
    pub name: String,
    pub address: Option<String>,
    pub fields: Vec<InspectedField>,
    pub length: Option<u64>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Deserialize, Clone)]
pub struct Preview {
    pub text: String,
    pub kind: String,
    pub method: Option<String>,
    pub descriptor: Option<String>,
}

#[derive(Deserialize, Clone)]
pub struct PatchMethod {
    pub method: String,
    pub descriptor: String,
    pub status: String,
    pub reason: Option<String>,
    pub old_length: Option<u64>,
    pub core_length: Option<u64>,
}

#[derive(Deserialize, Clone)]
pub struct PatchPlan {
    pub token: Option<String>,
    pub ready: bool,
    pub methods: Vec<PatchMethod>,
    #[serde(default)]
    pub verification: Value,
    pub verification_error: Option<String>,
}

#[derive(Deserialize, Clone)]
pub struct PatchResult {
    pub applied: bool,
    pub restored: bool,
    pub changed: u64,
    pub verified: bool,
    pub backup: Option<String>,
}

#[derive(Default)]
struct PatchState {
    id: Option<u64>,
    target: Option<(String, String, Option<String>, Option<String>)>,
    plan: Option<Result<PatchPlan, String>>,
    result: Option<Result<PatchResult, String>>,
    backup: Option<String>,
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
    Statics(String),
    Object(String),
    Preview(String),
    PatchPlan(String),
    PatchWrite,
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
    statics: Option<Result<Inspection, String>>,
    object: Option<Result<Inspection, String>>,
    preview: Option<Result<Preview, String>>,
    wanted_object: Option<String>,
    preview_id: Option<u64>,
    statics_id: Option<u64>,
    object_id: Option<u64>,
    preview_target: Option<(String, Option<String>, Option<String>)>,
    patch: PatchState,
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
            statics: None,
            object: None,
            preview: None,
            wanted_object: None,
            preview_id: None,
            statics_id: None,
            object_id: None,
            preview_target: None,
            patch: PatchState::default(),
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
            statics: None,
            object: None,
            preview: None,
            wanted_object: None,
            preview_id: None,
            statics_id: None,
            object_id: None,
            preview_target: None,
            patch: PatchState::default(),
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

    pub fn statics(&self) -> Option<&Result<Inspection, String>> {
        self.statics.as_ref()
    }

    pub fn object(&self) -> Option<&Result<Inspection, String>> {
        self.object.as_ref()
    }

    pub fn preview_for(&self, kind: &str, method: Option<&str>, descriptor: Option<&str>) -> Option<&Result<Preview, String>> {
        self.preview_target.as_ref().filter(|target| target.0 == kind && target.1.as_deref() == method && target.2.as_deref() == descriptor)
            .and(self.preview.as_ref())
    }

    pub fn statics_loading(&self) -> bool {
        self.statics_id.is_some_and(|id| self.pending.contains_key(&id))
    }

    pub fn preview_loading(&self) -> bool {
        self.preview_id.is_some_and(|id| self.pending.contains_key(&id))
    }

    pub fn object_loading(&self) -> bool {
        self.object_id.is_some_and(|id| self.pending.contains_key(&id))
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
        self.clear_patch();
        self.request(json!({"op": "refresh"}), Pending::Classes);
    }

    pub fn request_class(&mut self, name: &str) {
        self.clear_patch();
        self.wanted = Some(name.to_string());
        self.details = None;
        self.statics = None;
        self.preview = None;
        self.preview_id = None;
        self.preview_target = None;
        self.statics_id = None;
        self.request(json!({"op": "class", "name": name}), Pending::Class(name.to_string()));
    }

    pub fn request_statics(&mut self, name: &str) {
        self.statics = None;
        self.statics_id = Some(self.next_id);
        self.request(json!({"op": "statics", "name": name}), Pending::Statics(name.to_string()));
    }

    pub fn request_object(&mut self, address: &str, limit: u32) {
        self.object = None;
        self.object_id = Some(self.next_id);
        self.wanted_object = Some(address.to_string());
        self.request(json!({"op": "object", "address": address, "limit": limit}), Pending::Object(address.to_string()));
    }

    pub fn request_preview(&mut self, name: &str, kind: &str, method: Option<&str>, descriptor: Option<&str>) {
        self.preview = None;
        self.preview_id = Some(self.next_id);
        self.preview_target = Some((kind.to_string(), method.map(str::to_string), descriptor.map(str::to_string)));
        self.request(json!({"op": "preview", "name": name, "kind": kind, "method": method, "descriptor": descriptor}), Pending::Preview(name.to_string()));
    }

    pub fn clear_patch(&mut self) {
        self.patch.id = None;
        self.patch.target = None;
        self.patch.plan = None;
    }

    pub fn patch_for(&self, name: &str, source: &str, method: Option<&str>, descriptor: Option<&str>) -> Option<&Result<PatchPlan, String>> {
        self.patch.target.as_ref().filter(|target| target.0 == name && target.1 == source
            && target.2.as_deref() == method && target.3.as_deref() == descriptor)
            .and(self.patch.plan.as_ref())
    }

    pub fn patch_loading(&self) -> bool {
        self.patch.id.is_some_and(|id| self.pending.contains_key(&id))
    }

    pub fn patch_writing(&self) -> bool {
        self.pending.values().any(|kind| matches!(kind, Pending::PatchWrite))
    }

    pub fn patch_result(&self) -> Option<&Result<PatchResult, String>> {
        self.patch.result.as_ref()
    }

    pub fn patch_backup(&self) -> Option<&str> {
        self.patch.backup.as_deref()
    }

    pub fn request_patch_plan(&mut self, name: &str, source: &str, method: Option<&str>, descriptor: Option<&str>) {
        if self.busy() {
            return;
        }
        self.clear_patch();
        self.patch.result = None;
        self.patch.id = Some(self.next_id);
        self.patch.target = Some((name.to_string(), source.to_string(), method.map(str::to_string), descriptor.map(str::to_string)));
        self.request(json!({"op": "patch_plan", "name": name, "source": source,
            "method": method, "descriptor": descriptor}), Pending::PatchPlan(name.to_string()));
    }

    pub fn request_patch_apply(&mut self, token: &str) {
        if self.busy() {
            return;
        }
        let Some(Ok(plan)) = &mut self.patch.plan else { return };
        if !plan.ready || plan.token.as_deref() != Some(token) {
            return;
        }
        plan.token = None;
        self.patch.result = None;
        self.request(json!({"op": "patch_apply", "token": token}), Pending::PatchWrite);
    }

    pub fn request_patch_restore(&mut self, backup: &str) {
        if self.busy() || self.patch.backup.as_deref() != Some(backup) {
            return;
        }
        self.clear_patch();
        self.patch.result = None;
        self.request(json!({"op": "patch_restore", "backup": backup}), Pending::PatchWrite);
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
                self.clear_patch();
                if self.patch_writing() {
                    self.patch.result = Some(Err("Соединение прервано; проверьте резервную копию в jvm-tools/out/patches.".into()));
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
                Pending::Statics(name) => {
                    if self.wanted.as_deref() == Some(name.as_str()) && self.statics_id == Some(id) {
                        self.statics = Some(if ok { serde_json::from_value(result).map_err(|e| e.to_string()) } else { Err(error) });
                    }
                }
                Pending::Object(address) => {
                    if self.wanted_object.as_deref() == Some(address.as_str()) && self.object_id == Some(id) {
                        self.object = Some(if ok { serde_json::from_value(result).map_err(|e| e.to_string()) } else { Err(error) });
                    }
                }
                Pending::Preview(name) => {
                    if self.wanted.as_deref() == Some(name.as_str()) && self.preview_id == Some(id) {
                        self.preview = Some(if ok { serde_json::from_value(result).map_err(|e| e.to_string()) } else { Err(error) });
                    }
                }
                Pending::PatchPlan(name) => {
                    if self.wanted.as_deref() == Some(name.as_str()) && self.patch.id == Some(id) {
                        self.patch.plan = Some(if ok { serde_json::from_value(result).map_err(|e| e.to_string()) } else { Err(error) });
                    }
                }
                Pending::PatchWrite => {
                    let outcome = if ok { serde_json::from_value::<PatchResult>(result).map_err(|e| e.to_string()) } else { Err(error) };
                    if let Ok(result) = &outcome {
                        if result.applied && result.verified {
                            self.patch.backup = result.backup.clone();
                        } else if result.restored && result.verified {
                            self.patch.backup = None;
                        }
                    }
                    self.patch.result = Some(outcome);
                    self.preview = None;
                    self.preview_id = None;
                    self.preview_target = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch_plan(token: &str) -> Value {
        json!({"ready": true, "token": token, "methods": [
            {"method": "run", "descriptor": "()V", "status": "ready", "old_length": 12, "core_length": 10}
        ], "verification": {"asm": "ok", "hotspot": "ok"}})
    }

    #[test]
    fn stale_patch_answers_never_restore_an_invalidated_token() {
        let child = Command::new("cmd").args(["/C", "exit 0"]).creation_flags(NO_WINDOW).spawn().unwrap();
        let mut serve = Serve::failed(child, "test".into());
        let (send, messages) = channel();
        serve.messages = messages;
        serve.wanted = Some("a/A".into());
        serve.patch.id = Some(2);
        serve.patch.target = Some(("a/A".into(), "new.class".into(), Some("run".into()), Some("()V".into())));
        serve.pending.insert(1, Pending::PatchPlan("a/A".into()));
        serve.pending.insert(2, Pending::PatchPlan("a/A".into()));
        send.send(Some(json!({"id": 1, "ok": true, "result": patch_plan("old")}))).unwrap();
        serve.poll();
        assert!(serve.patch.plan.is_none());
        send.send(Some(json!({"id": 2, "ok": true, "result": patch_plan("new")}))).unwrap();
        serve.poll();
        let plan = serve.patch_for("a/A", "new.class", Some("run"), Some("()V")).unwrap().as_ref().unwrap();
        assert_eq!(plan.token.as_deref(), Some("new"));
        assert!(serve.patch_for("a/A", "old.class", Some("run"), Some("()V")).is_none());
        assert!(serve.patch_for("a/A", "new.class", Some("run"), Some("(I)V")).is_none());
        serve.pending.insert(3, Pending::PatchPlan("a/A".into()));
        serve.clear_patch();
        send.send(Some(json!({"id": 3, "ok": true, "result": patch_plan("late")}))).unwrap();
        serve.poll();
        assert!(serve.patch.plan.is_none());
    }

    #[test]
    fn mismatched_or_blocked_plan_cannot_send_apply() {
        let child = Command::new("cmd").args(["/C", "exit 0"]).creation_flags(NO_WINDOW).spawn().unwrap();
        let mut serve = Serve::failed(child, "test".into());
        serve.state = ServeState::Ready;
        serve.patch.plan = Some(Ok(serde_json::from_value(patch_plan("current")).unwrap()));
        serve.request_patch_apply("stale");
        assert!(matches!(serve.state, ServeState::Ready));
        assert!(serve.pending.is_empty());
        serve.patch.plan.as_mut().unwrap().as_mut().unwrap().ready = false;
        serve.request_patch_apply("current");
        assert!(matches!(serve.state, ServeState::Ready));
        assert!(serve.pending.is_empty());
        assert_eq!(serve.patch.plan.as_ref().unwrap().as_ref().unwrap().token.as_deref(), Some("current"));
    }

    #[test]
    fn verified_apply_keeps_backup_and_restore_clears_it() {
        let child = Command::new("cmd").args(["/C", "exit 0"]).creation_flags(NO_WINDOW).spawn().unwrap();
        let mut serve = Serve::failed(child, "test".into());
        let (send, messages) = channel();
        serve.messages = messages;
        serve.pending.insert(1, Pending::PatchWrite);
        assert!(serve.patch_writing());
        send.send(Some(json!({"id": 1, "ok": true, "result": {
            "applied": true, "restored": false, "changed": 2, "verified": true, "backup": "copy.json"
        }}))).unwrap();
        serve.poll();
        assert_eq!(serve.patch_backup(), Some("copy.json"));
        assert!(!serve.patch_writing());
        serve.pending.insert(2, Pending::PatchWrite);
        send.send(Some(json!({"id": 2, "ok": true, "result": {
            "applied": false, "restored": true, "changed": 2, "verified": true, "backup": "copy.json"
        }}))).unwrap();
        serve.poll();
        assert!(serve.patch_backup().is_none());
        assert!(serve.patch_result().unwrap().as_ref().unwrap().restored);
    }

    #[test]
    fn disconnect_invalidates_plan_and_reports_uncertain_write() {
        let child = Command::new("cmd").args(["/C", "exit 0"]).creation_flags(NO_WINDOW).spawn().unwrap();
        let mut serve = Serve::failed(child, "test".into());
        let (send, messages) = channel();
        serve.messages = messages;
        serve.patch.plan = Some(Ok(serde_json::from_value(patch_plan("current")).unwrap()));
        serve.pending.insert(1, Pending::PatchWrite);
        send.send(None).unwrap();
        serve.poll();
        assert!(serve.patch.plan.is_none());
        assert!(serve.patch_result().unwrap().is_err());
        assert!(serve.pending.is_empty());
    }

    #[test]
    fn late_inspection_and_preview_answers_do_not_replace_the_current_selection() {
        let child = Command::new("cmd").args(["/C", "exit 0"]).creation_flags(NO_WINDOW).spawn().unwrap();
        let mut serve = Serve::failed(child, "test".into());
        let (send, messages) = channel();
        serve.messages = messages;
        serve.state = ServeState::Ready;
        serve.wanted = Some("a/New".into());
        serve.wanted_object = Some("0x20000".into());
        serve.preview_id = Some(4);
        serve.pending.insert(1, Pending::Statics("a/Old".into()));
        serve.pending.insert(2, Pending::Object("0x10000".into()));
        serve.pending.insert(3, Pending::Preview("a/New".into()));
        serve.pending.insert(4, Pending::Preview("a/New".into()));
        send.send(Some(json!({"id": 1, "ok": true, "result": {"name": "a/Old", "fields": []}}))).unwrap();
        send.send(Some(json!({"id": 2, "ok": true, "result": {"name": "Old object", "fields": []}}))).unwrap();
        send.send(Some(json!({"id": 3, "ok": true, "result": {"kind": "bytecode", "text": "old code"}}))).unwrap();
        serve.poll();
        assert!(serve.statics().is_none());
        assert!(serve.object().is_none());
        assert!(serve.preview.is_none());
        send.send(Some(json!({"id": 4, "ok": true, "result": {"kind": "decompile", "text": "new code"}}))).unwrap();
        serve.poll();
        assert_eq!(serve.preview.as_ref().unwrap().as_ref().unwrap().text, "new code");
        assert!(!serve.preview_loading());
    }

    #[test]
    fn preview_errors_are_bound_to_kind_and_overload() {
        let child = Command::new("cmd").args(["/C", "exit 0"]).creation_flags(NO_WINDOW).spawn().unwrap();
        let mut serve = Serve::failed(child, "test".into());
        serve.preview = Some(Err("broken method".into()));
        serve.preview_target = Some(("bytecode".into(), Some("run".into()), Some("()V".into())));
        assert!(serve.preview_for("bytecode", Some("run"), Some("()V")).unwrap().is_err());
        assert!(serve.preview_for("bytecode", Some("run"), Some("(I)V")).is_none());
        assert!(serve.preview_for("decompile", None, None).is_none());
    }

    #[test]
    fn reselecting_same_class_does_not_accept_old_static_values() {
        let child = Command::new("cmd").args(["/C", "exit 0"]).creation_flags(NO_WINDOW).spawn().unwrap();
        let mut serve = Serve::failed(child, "test".into());
        let (send, messages) = channel();
        serve.messages = messages;
        serve.wanted = Some("a/A".into());
        serve.statics_id = Some(2);
        serve.pending.insert(1, Pending::Statics("a/A".into()));
        send.send(Some(json!({"id": 1, "ok": true, "result": {"name": "a/A", "fields": []}}))).unwrap();
        serve.poll();
        assert!(serve.statics.is_none());
    }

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
        // Let an in-flight write finish or roll back before stdin EOF ends the server.
        if !self.patch_writing() {
            let _ = self.child.kill();
        }
    }
}
