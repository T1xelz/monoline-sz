//! The plan of a patch: which method bodies change and the bytes to write,
//! checked against the class in memory. Nothing is written here.

use std::collections::{BTreeSet, HashMap};

use cafebabe::{ClassFile, MethodInfo};
use sz_archive::Format;
use sz_archive::record::Pool;
use sz_archive::record::encode::encode;
use sz_jvm::{CodePool, Jvm, Method};

use crate::compare::{Body, code};
use crate::{Error, Result};

/// What to patch.
pub struct Request<'r> {
    /// Name of the loaded class (`a/b/C` or `a.b.C`).
    pub class: &'r str,
    /// The edited class file.
    pub edited: &'r [u8],
    /// Only this method, and only this overload.
    pub method: Option<&'r str>,
    pub descriptor: Option<&'r str>,
}

pub struct Plan {
    pub class: String,
    /// The `Klass` in the game's memory.
    pub klass: u64,
    pub methods: Vec<MethodPlan>,
    /// The class file as it is now.
    pub before: Vec<u8>,
    /// The class file as it will be after the patch; `None` when nothing is
    /// ready or something is blocked.
    pub after: Option<Vec<u8>>,
}

impl Plan {
    /// Every chosen method is unchanged or ready.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        !self
            .methods
            .iter()
            .any(|method| matches!(method.status, Status::Blocked(_)))
    }

    pub fn writes(&self) -> impl Iterator<Item = &Write> {
        self.methods
            .iter()
            .filter_map(|method| match &method.status {
                Status::Ready(write) => Some(write),
                _ => None,
            })
    }
}

pub struct MethodPlan {
    pub name: String,
    pub descriptor: String,
    pub status: Status,
}

pub enum Status {
    Unchanged,
    Ready(Write),
    /// Why this body cannot be patched.
    Blocked(String),
}

/// New code over the old, of the same length.
pub struct Write {
    /// The `Method` in the game's memory.
    pub method: u64,
    /// Where its code is.
    pub address: u64,
    pub original: Vec<u8>,
    pub patch: Vec<u8>,
}

/// Plan `request` against the class in the game.
///
/// # Errors
///
/// The class is not loaded, the edited class differs from it in more than
/// method bodies, or the class after the patch would not hold the edited bodies.
pub fn plan(jvm: &Jvm, format: &Format, request: &Request) -> Result<Plan> {
    let klass = jvm.find_class(request.class)?;
    let current_bytes = jvm.class_file(klass, format)?;
    let current = parse(&current_bytes, "the class in memory")?;
    let edited = parse(request.edited, "the edited class")?;
    let class = current.this_class.to_string();
    same_shape(&edited, &current)?;

    let pool = jvm.code_pool(klass)?;
    let remap = remapping(&Pool::of_class(request.edited)?, &pool);
    let live: HashMap<(String, String), Method> = jvm
        .declared_methods(klass)?
        .into_iter()
        .map(|method| ((method.name.clone(), method.descriptor.clone()), method))
        .collect();
    let current_methods: HashMap<(String, String), &MethodInfo> = current
        .methods
        .iter()
        .map(|method| (key(method), method))
        .collect();

    let mut methods = Vec::new();
    for method in chosen(&edited, request)? {
        let key = key(method);
        let status = status(
            &class,
            method,
            current_methods[&key],
            &live[&key],
            &Target {
                pool: &pool,
                format,
                remap: &remap,
            },
        )?;
        methods.push(MethodPlan {
            name: key.0,
            descriptor: key.1,
            status,
        });
    }

    let mut plan = Plan {
        class,
        klass,
        methods,
        before: Vec::new(),
        after: None,
    };
    let bodies: HashMap<u64, Vec<u8>> = plan
        .writes()
        .map(|write| (write.method, write.patch.clone()))
        .collect();
    if plan.is_ready() && !bodies.is_empty() {
        let after = jvm
            .class_file_with(klass, format, &bodies)
            .map_err(|error| Error::Refused(format!("the class after the patch: {error}")))?;
        check_after(&plan, &edited, &after)?;
        plan.after = Some(after);
    }
    plan.before = current_bytes;
    Ok(plan)
}

/// The constant pool and caches the new code is encoded against.
struct Target<'t> {
    pool: &'t CodePool,
    format: &'t Format,
    /// Index in the edited pool → index in the pool in memory.
    remap: &'t HashMap<u16, u16>,
}

fn status(
    class: &str,
    edited: &MethodInfo,
    current: &MethodInfo,
    live: &Method,
    target: &Target,
) -> Result<Status> {
    let blocked = |reason: String| Ok(Status::Blocked(reason));
    let edited_body = Body::of(class, edited).map_err(Error::Refused)?;
    let current_body = Body::of(class, current).map_err(Error::Refused)?;
    if edited_body == current_body {
        return Ok(Status::Unchanged);
    }
    let (Some(source), Some(old)) = (code(edited), &live.code) else {
        return blocked("code added or removed".to_owned());
    };
    if source.max_stack > old.max_stack || source.max_locals > old.max_locals {
        return blocked(format!(
            "needs max_stack {} and max_locals {}, the method has {} and {}",
            source.max_stack, source.max_locals, old.max_stack, old.max_locals
        ));
    }

    let encoded = |padding: usize| {
        encode(
            source.code,
            &target.pool.pool,
            target.format,
            target.pool.linked.as_ref(),
            |index| target.remap.get(&index).copied(),
            padding,
        )
    };
    // Nops in front fill the rest; they can change the padding of a switch,
    // so the length is counted again until it settles.
    let length = old.bytes.len();
    let mut padding = 0;
    for _ in 0..4 {
        let patch = match encoded(padding) {
            Ok(patch) => patch,
            Err(error) => return blocked(error.to_string()),
        };
        if patch.len() == length {
            return Ok(Status::Ready(Write {
                method: live.address,
                address: old.address,
                original: old.bytes.clone(),
                patch,
            }));
        }
        let core = patch.len() - padding;
        if core > length {
            return blocked(format!("new code is {core} bytes, the method has {length}"));
        }
        padding = length - core;
    }
    blocked(format!("new code does not settle at {length} bytes"))
}

/// After the patch the class in memory holds the edited bodies.
fn check_after(plan: &Plan, edited: &ClassFile, after: &[u8]) -> Result<()> {
    let after = parse(after, "the class after the patch")?;
    let after_methods: HashMap<(String, String), &MethodInfo> = after
        .methods
        .iter()
        .map(|method| (key(method), method))
        .collect();
    for method in &edited.methods {
        let key = key(method);
        let ready = plan.methods.iter().any(|planned| {
            planned.name == key.0
                && planned.descriptor == key.1
                && matches!(planned.status, Status::Ready(_))
        });
        if !ready {
            continue;
        }
        let expected = Body::of(&plan.class, method).map_err(Error::Refused)?;
        let found = Body::of(&plan.class, after_methods[&key]).map_err(Error::Refused)?;
        if let (Some(expected), Some(found)) = (&expected, &found)
            && let Some(difference) = found.difference(expected)
        {
            return Err(Error::Refused(format!(
                "{}{} after the patch: {difference}",
                key.0, key.1
            )));
        }
    }
    Ok(())
}

/// The edited class is the class in memory but for method bodies.
fn same_shape(edited: &ClassFile, current: &ClassFile) -> Result<()> {
    let differs = |what: &str| Err(Error::Refused(format!("the edited class changes {what}")));
    if (edited.major_version, edited.minor_version)
        != (current.major_version, current.minor_version)
    {
        return differs("the class-file version");
    }
    if edited.access_flags != current.access_flags {
        return differs("the class modifiers");
    }
    if edited.this_class != current.this_class || edited.super_class != current.super_class {
        return differs("the class name or superclass");
    }
    let interfaces = |class: &ClassFile| -> BTreeSet<String> {
        class.interfaces.iter().map(ToString::to_string).collect()
    };
    if interfaces(edited) != interfaces(current) {
        return differs("the interfaces");
    }
    if fields(edited) != fields(current) {
        return differs("fields or their constant values");
    }
    let methods = |class: &ClassFile| -> BTreeSet<(String, String, u16)> {
        class
            .methods
            .iter()
            .map(|method| {
                let (name, descriptor) = key(method);
                (name, descriptor, method.access_flags.bits())
            })
            .collect()
    };
    if methods(edited) != methods(current) {
        return differs("the set of methods or their modifiers");
    }
    Ok(())
}

/// Name, descriptor, modifiers and constant value of each field.
fn fields(class: &ClassFile) -> BTreeSet<(String, String, u16, String)> {
    class
        .fields
        .iter()
        .map(|field| {
            let constant = field
                .attributes
                .iter()
                .find_map(|attribute| match &attribute.data {
                    cafebabe::attributes::AttributeData::ConstantValue(value) => {
                        Some(format!("{value:?}"))
                    }
                    _ => None,
                });
            (
                field.name.to_string(),
                field.descriptor.to_string(),
                field.access_flags.bits(),
                constant.unwrap_or_default(),
            )
        })
        .collect()
}

/// The methods of the edited class the request names.
fn chosen<'c, 'a>(edited: &'c ClassFile<'a>, request: &Request) -> Result<Vec<&'c MethodInfo<'a>>> {
    let chosen: Vec<&MethodInfo> = edited
        .methods
        .iter()
        .filter(|method| request.method.is_none_or(|name| method.name == name))
        .filter(|method| {
            request
                .descriptor
                .is_none_or(|descriptor| method.descriptor.to_string() == descriptor)
        })
        .collect();
    if chosen.is_empty() {
        return Err(Error::Refused(
            "no method of the edited class matches".to_owned(),
        ));
    }
    if request.method.is_some() && request.descriptor.is_none() && chosen.len() > 1 {
        return Err(Error::Refused(
            "the method is overloaded: give its descriptor".to_owned(),
        ));
    }
    Ok(chosen)
}

/// Each index of the edited pool whose constant the pool in memory holds.
fn remapping(edited: &Pool, target: &CodePool) -> HashMap<u16, u16> {
    let mut live = HashMap::new();
    for index in 1..target.live_entries {
        if let Some(key) = target.pool.key(index) {
            live.entry(key).or_insert(index);
        }
    }
    (1..=u16::try_from(edited.count() - 1).unwrap_or(u16::MAX))
        .filter_map(|index| {
            let found = live.get(&edited.key(index)?)?;
            Some((index, *found))
        })
        .collect()
}

fn key(method: &MethodInfo) -> (String, String) {
    (method.name.to_string(), method.descriptor.to_string())
}

fn parse<'b>(bytes: &'b [u8], what: &str) -> Result<ClassFile<'b>> {
    cafebabe::parse_class(bytes).map_err(|error| Error::Refused(format!("{what}: {error}")))
}
