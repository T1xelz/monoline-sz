//! The running game, read on a thread of its own: `Jvm` caches what it read
//! and is not shared between threads, and reading can emulate the JVM's code
//! for a while. The window sends [`Request`]s and draws the [`Reply`]s.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use eframe::egui;
use sz_archive::Format;
use sz_jvm::{Field, Jvm, LoadedClass, Object, Value};
use sz_process::Process;

/// Array elements an object view reads.
const ELEMENTS: u32 = 256;

pub enum Request {
    /// One class: superclasses, fields with static values, methods.
    Class(u64),
    /// One object, string or array.
    Object(u64),
    /// Class files of `names` into the jar `output`.
    Dump { names: Vec<String>, output: PathBuf },
}

pub enum Reply {
    /// The game is read: the classes of the system loader.
    Opened(Vec<LoadedClass>),
    /// The game cannot be read; the thread has stopped.
    Failed(String),
    Class(Result<ClassView, String>),
    Object(Result<ObjectView, String>),
    Progress {
        done: usize,
        total: usize,
    },
    /// Classes written, and `name: error` for each that failed.
    Dumped(Result<(usize, Vec<String>), String>),
}

/// The thread reading one run of the game. Dropping it ends the thread after
/// the request it is on.
pub struct Session {
    pub pid: u32,
    requests: Sender<Request>,
    replies: Receiver<Reply>,
}

impl Session {
    pub fn start(pid: u32, data: PathBuf, ctx: egui::Context) -> Self {
        let (requests, inbox) = mpsc::channel();
        let (outbox, replies) = mpsc::channel();
        thread::Builder::new()
            .name(format!("game {pid}"))
            .spawn(move || {
                serve(pid, &data, &inbox, &|reply| {
                    // The window is gone when nobody receives; the loop ends on the next request.
                    let _ = outbox.send(reply);
                    ctx.request_repaint();
                });
            })
            .expect("a thread can be started");
        Self {
            pid,
            requests,
            replies,
        }
    }

    pub fn send(&self, request: Request) {
        // A stopped thread has already sent `Failed`.
        let _ = self.requests.send(request);
    }

    pub fn replies(&self) -> Vec<Reply> {
        self.replies.try_iter().collect()
    }
}

fn serve(pid: u32, data: &Path, inbox: &Receiver<Request>, send: &dyn Fn(Reply)) {
    let opened = Process::open(pid)
        .map_err(sz_jvm::Error::from)
        .and_then(|process| sz_jvm::attach(process, data));
    let (jvm, format) = match opened {
        Ok(opened) => opened,
        Err(error) => return send(Reply::Failed(error.to_string())),
    };
    send(Reply::Opened(jvm.classes().to_vec()));

    for request in inbox {
        let text = |error: sz_jvm::Error| error.to_string();
        send(match request {
            Request::Class(klass) => Reply::Class(class_view(&jvm, klass).map_err(text)),
            Request::Object(address) => Reply::Object(object_view(&jvm, address).map_err(text)),
            Request::Dump { names, output } => {
                Reply::Dumped(dump(&jvm, &format, &names, &output, send))
            }
        });
    }
}

/// A value on one line, and the object it refers to, if any.
#[derive(Clone)]
pub struct Shown {
    pub text: String,
    pub object: Option<u64>,
}

impl Shown {
    fn of(jvm: &Jvm, value: &Value) -> Self {
        match value {
            Value::Object(object) => Self {
                text: format!("{:#x}  {}", object.address, jvm.class_label(object.klass)),
                object: Some(object.address),
            },
            value => Self {
                text: value.to_string(),
                object: None,
            },
        }
    }

    fn error(error: &sz_jvm::Error) -> Self {
        Self {
            text: format!("<{error}>"),
            object: None,
        }
    }
}

pub struct FieldRow {
    pub field: Field,
    /// The value: of a static in a class view, of the object's field in an object view.
    pub value: Option<Shown>,
}

pub struct MethodRow {
    pub flags: u16,
    pub name: String,
    pub descriptor: String,
    /// Code length, stack, locals, handlers; `None` without code.
    pub code: Option<String>,
}

pub struct ClassView {
    pub klass: u64,
    pub name: String,
    /// Superclasses, nearest first: name and `Klass`.
    pub supers: Vec<(String, u64)>,
    pub fields: Vec<FieldRow>,
    pub methods: Vec<MethodRow>,
}

pub struct ObjectView {
    pub address: u64,
    pub klass: u64,
    pub class: String,
    pub body: Body,
}

pub enum Body {
    String(String),
    Array {
        length: u32,
        elements: Vec<Shown>,
    },
    /// Instance fields, grouped by the class that declares them, the object's own class first.
    Fields(Vec<(String, Vec<FieldRow>)>),
}

fn class_view(jvm: &Jvm, klass: u64) -> sz_jvm::Result<ClassView> {
    let mut fields = jvm.declared_fields(klass)?.to_vec();
    fields.sort_by_key(|field| (!field.is_static(), field.offset));
    let mirror = jvm.mirror(klass);
    let fields = fields
        .into_iter()
        .map(|field| {
            let value = field.is_static().then(|| match &mirror {
                Ok(mirror) => jvm
                    .value_at(mirror + u64::from(field.offset), &field.descriptor)
                    .map_or_else(|error| Shown::error(&error), |value| Shown::of(jvm, &value)),
                Err(error) => Shown::error(error),
            });
            FieldRow { field, value }
        })
        .collect();

    let methods = jvm
        .declared_methods(klass)?
        .into_iter()
        .map(|method| MethodRow {
            code: method.code.as_ref().map(|code| {
                format!(
                    "код {}, стек {}, локальные {}, обработчики {}",
                    code.bytes.len(),
                    code.max_stack,
                    code.max_locals,
                    code.handlers.len()
                )
            }),
            flags: method.flags,
            name: method.name,
            descriptor: method.descriptor,
        })
        .collect();

    let supers = jvm
        .superclasses(klass)
        .into_iter()
        .skip(1)
        .map(|class| (jvm.class_label(class), class))
        .collect();
    Ok(ClassView {
        klass,
        name: jvm.class_label(klass),
        supers,
        fields,
        methods,
    })
}

fn object_view(jvm: &Jvm, address: u64) -> sz_jvm::Result<ObjectView> {
    let object = jvm
        .object(address)?
        .ok_or_else(|| sz_jvm::Error::Classes(format!("{address:#x} is null")))?;
    let class = jvm.class_label(object.klass);
    let body = if class == "java/lang/String" {
        Body::String(jvm.read_string(object)?)
    } else if let Some(element) = class.strip_prefix('[') {
        let length = jvm.array_length(object)?;
        let elements = (0..length.min(ELEMENTS))
            .map(|index| {
                jvm.array_element(object, element, index)
                    .map_or_else(|error| Shown::error(&error), |value| Shown::of(jvm, &value))
            })
            .collect();
        Body::Array { length, elements }
    } else {
        Body::Fields(instance_fields(jvm, object)?)
    };
    Ok(ObjectView {
        address,
        klass: object.klass,
        class,
        body,
    })
}

fn instance_fields(jvm: &Jvm, object: Object) -> sz_jvm::Result<Vec<(String, Vec<FieldRow>)>> {
    let mut groups = Vec::new();
    for class in jvm.superclasses(object.klass) {
        let mut fields: Vec<Field> = jvm
            .declared_fields(class)?
            .iter()
            .filter(|field| !field.is_static())
            .cloned()
            .collect();
        if fields.is_empty() {
            continue;
        }
        fields.sort_by_key(|field| field.offset);
        let rows = fields
            .into_iter()
            .map(|field| {
                let value = jvm
                    .value_at(object.address + u64::from(field.offset), &field.descriptor)
                    .map_or_else(|error| Shown::error(&error), |value| Shown::of(jvm, &value));
                FieldRow {
                    field,
                    value: Some(value),
                }
            })
            .collect();
        groups.push((jvm.class_label(class), rows));
    }
    Ok(groups)
}

/// Like `sz live dump`: one class that fails does not stop the others.
fn dump(
    jvm: &Jvm,
    format: &Format,
    names: &[String],
    output: &Path,
    send: &dyn Fn(Reply),
) -> Result<(usize, Vec<String>), String> {
    let mut classes = Vec::new();
    let mut failed = Vec::new();
    for (done, name) in names.iter().enumerate() {
        if done % 50 == 0 {
            send(Reply::Progress {
                done,
                total: names.len(),
            });
        }
        let class_file = jvm
            .find_class(name)
            .and_then(|klass| jvm.class_file(klass, format));
        match class_file {
            Ok(bytes) => classes.push((format!("{name}.class"), bytes)),
            Err(error) => failed.push(format!("{name}: {error}")),
        }
    }
    sz_archive::jar::write(
        output,
        classes
            .iter()
            .map(|(name, bytes)| (name.clone(), bytes.as_slice())),
    )
    .map_err(|error| error.to_string())?;
    Ok((classes.len(), failed))
}
