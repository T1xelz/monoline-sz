//! `sz live`: read the running game. Only `patch --apply`, `restore` and `load` change it.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Subcommand;
use indicatif::{ProgressBar, ProgressStyle};
use sz_archive::Format;
use sz_jvm::{Jvm, Layout, Object, Origin, Value};
use sz_patch::Identity;
use sz_process::{LiveModule, Process};

use crate::outputs::{self, Outputs};
use crate::{patch, show};

/// Failed classes listed by `sz live dump`; the rest are only counted.
const FAILURES_SHOWN: usize = 20;

#[derive(Subcommand)]
pub enum Command {
    /// Where the JVM of this build keeps the members of its structures.
    Layout {
        #[command(flatten)]
        game: Game,

        /// Measure again even when a saved layout still reads the game.
        #[arg(long)]
        rediscover: bool,
    },

    /// Classes of the system class loader: the game's own classes.
    Classes {
        #[command(flatten)]
        game: Game,

        /// Show only names that contain this text.
        filter: Option<String>,
    },

    /// One class: superclasses and fields.
    Class {
        #[command(flatten)]
        game: Game,

        /// Class name (a.b.C or a/b/C) or Klass address (0x…).
        class: String,
    },

    /// Static fields of a class with their values; with a path, one value.
    Static {
        #[command(flatten)]
        game: Game,

        /// Class name (a.b.C or a/b/C) or Klass address (0x…).
        class: String,

        /// A static field, then instance fields: field.inner.inner.
        path: Option<String>,

        /// Show the fields of the object the path leads to.
        #[arg(short = 'x', long)]
        expand: bool,

        /// Array elements to show.
        #[arg(long, default_value_t = 32)]
        count: u32,
    },

    /// Class files of loaded classes, rebuilt from what the JVM keeps of them.
    Dump {
        #[command(flatten)]
        game: Game,

        /// The jar to write.
        output: PathBuf,

        /// Class names, or patterns with * and ? (org/lwjgl/*).
        classes: Vec<String>,

        /// Every class of the system loader.
        #[arg(long, conflicts_with = "classes")]
        all: bool,
    },

    /// One class to read: its javap listing and Java source.
    Show(show::Arguments),

    /// New bodies for methods of a loaded class, from an edited class file.
    Patch(patch::Arguments),

    /// Take a patch back, from the backup sz live patch --apply saved.
    Restore(patch::Restore),

    /// Load our own DLL into the game (the jvm-bridge probe) and wait until it has started.
    Load {
        #[command(flatten)]
        game: Game,

        /// The DLL. The game gets a copy with the time in its name, next to
        /// it: the build itself stays free to rebuild, and every run loads anew.
        dll: PathBuf,

        /// Seconds to wait for the DLL to start.
        #[arg(long, default_value_t = 60)]
        timeout: u64,
    },

    /// A Java object: its class and field values; strings and arrays too.
    Object {
        #[command(flatten)]
        game: Game,

        /// Address of the object (0x…).
        address: String,

        /// Follow instance fields first: field.inner.inner.
        path: Option<String>,

        /// Array elements to show.
        #[arg(long, default_value_t = 32)]
        count: u32,
    },
}

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Game {
    /// Id of the game process, when several are running.
    #[arg(long)]
    pid: Option<u32>,

    /// Executable name of the game.
    #[arg(long, default_value = "stalzonew.exe")]
    process: String,

    /// Project data folder with jvm-layout.json.
    #[arg(long, env = "SZ_DATA", default_value = "data")]
    data: PathBuf,
}

pub fn run(command: &Command) -> Result<()> {
    match command {
        Command::Layout { game, rediscover } => {
            let Opened { layout, origin, .. } = game.open(*rediscover)?;
            let origin = match origin {
                Origin::Saved => "saved",
                Origin::Measured => "measured now and saved",
            };
            println!("layout: {origin}");
            println!("{}", serde_json::to_string_pretty(&layout)?);
            Ok(())
        }
        Command::Classes { game, filter } => {
            let jvm = game.jvm()?;
            let shown = jvm.classes().iter().filter(|class| {
                filter
                    .as_ref()
                    .is_none_or(|text| class.name.contains(text.as_str()))
            });
            for class in shown {
                println!("{:#014x} {}", class.address, class.name);
            }
            eprintln!("{} classes", jvm.classes().len());
            Ok(())
        }
        Command::Class { game, class } => {
            let jvm = game.jvm()?;
            show_class(&jvm, jvm.find_class(class)?)
        }
        Command::Static {
            game,
            class,
            path,
            expand,
            count,
        } => {
            let jvm = game.jvm()?;
            let klass = jvm.find_class(class)?;
            match path {
                Some(path) => {
                    let (field, rest) = path.split_once('.').unwrap_or((path, ""));
                    let value = jvm.follow(jvm.read_static(klass, field)?, rest)?;
                    match value {
                        Value::Object(object) if *expand => show_object(&jvm, object, *count),
                        _ => {
                            println!("{}", show(&jvm, &value));
                            Ok(())
                        }
                    }
                }
                None => show_statics(&jvm, klass),
            }
        }
        Command::Dump {
            game,
            output,
            classes,
            all,
        } => dump(game, output, classes, *all),
        Command::Object {
            game,
            address,
            path,
            count,
        } => {
            let jvm = game.jvm()?;
            let address = parse_address(address)?;
            let object = jvm
                .object(address)?
                .ok_or_else(|| anyhow::anyhow!("null reference"))?;
            match jvm.follow(Value::Object(object), path.as_deref().unwrap_or(""))? {
                Value::Object(object) => show_object(&jvm, object, *count),
                value => {
                    println!("{}", show(&jvm, &value));
                    Ok(())
                }
            }
        }
        Command::Show(arguments) => show::run(arguments),
        Command::Patch(arguments) => patch::run(arguments),
        Command::Restore(arguments) => patch::restore(arguments),
        Command::Load { game, dll, timeout } => load(game, dll, *timeout),
    }
}

fn load(game: &Game, dll: &std::path::Path, timeout: u64) -> Result<()> {
    let process = game.process()?;
    let copy = loaded_copy(dll)?;
    let name = copy
        .file_name()
        .context("the DLL path has no file name")?
        .to_string_lossy()
        .into_owned();

    sz_process::load_library(
        process.pid(),
        &copy,
        std::time::Duration::from_secs(timeout),
    )?;
    let module = process.module(&name).with_context(|| {
        format!(
            "{name} did not load: it or one of its imports is missing, or DllMain returned false"
        )
    })?;
    println!(
        "{name} loaded at {:#x} in process {}",
        module.base(),
        process.pid()
    );
    Ok(())
}

/// `<folder>/<stem>-<seconds since 1970>.dll`, a copy of `dll`: Windows keeps a
/// loaded DLL locked, and loads a name it already has only once.
fn loaded_copy(dll: &std::path::Path) -> Result<PathBuf> {
    let dll = std::path::absolute(dll)?;
    let stem = dll
        .file_stem()
        .with_context(|| format!("{} has no file name", dll.display()))?
        .to_string_lossy();
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let copy = dll.with_file_name(format!("{stem}-{seconds}.dll"));
    std::fs::copy(&dll, &copy)
        .with_context(|| format!("cannot copy {} to {}", dll.display(), copy.display()))?;
    Ok(copy)
}

fn dump(game: &Game, output: &std::path::Path, patterns: &[String], all: bool) -> Result<()> {
    if patterns.is_empty() && !all {
        anyhow::bail!("give class names or patterns, or --all");
    }
    let (jvm, format) = game.jvm_and_format()?;
    let names = chosen_classes(&jvm, patterns, all)?;
    let dumped = dump_classes(&jvm, &format, &names)?;

    sz_archive::jar::write(
        output,
        dumped
            .classes
            .iter()
            .map(|(name, bytes)| (format!("{name}.class"), bytes.as_slice())),
    )?;
    println!(
        "wrote {} classes to {}",
        dumped.classes.len(),
        output.display()
    );
    dumped.show_failures();
    if !dumped.failed.is_empty() {
        anyhow::bail!("{} classes failed", dumped.failed.len());
    }
    Ok(())
}

/// Class files rebuilt from the running game, and the classes that failed.
pub struct Dumped {
    /// Class name (`a/b/C`) and class file.
    pub classes: Vec<(String, Vec<u8>)>,
    /// `name: error`.
    pub failed: Vec<String>,
}

impl Dumped {
    pub fn show_failures(&self) {
        for failure in self.failed.iter().take(FAILURES_SHOWN) {
            eprintln!("  failed {failure}");
        }
        if self.failed.len() > FAILURES_SHOWN {
            eprintln!("  … {} more", self.failed.len() - FAILURES_SHOWN);
        }
    }
}

/// The class files of `names`; one class that fails does not stop the others.
pub fn dump_classes(jvm: &Jvm, format: &Format, names: &[String]) -> Result<Dumped> {
    let progress = ProgressBar::new(names.len() as u64)
        .with_style(ProgressStyle::with_template("{bar:40} {pos}/{len} {msg}")?);
    let mut dumped = Dumped {
        classes: Vec::new(),
        failed: Vec::new(),
    };
    for name in names {
        progress.inc(1);
        let class_file = jvm
            .find_class(name)
            .and_then(|klass| jvm.class_file(klass, format));
        match class_file {
            Ok(bytes) => dumped.classes.push((name.clone(), bytes)),
            Err(error) => dumped.failed.push(format!("{name}: {error}")),
        }
    }
    progress.finish_and_clear();
    Ok(dumped)
}

/// Names (`a/b/C`) of loaded classes, arrays aside, that `patterns` name; all with `all`.
pub fn chosen_classes(jvm: &Jvm, patterns: &[String], all: bool) -> Result<Vec<String>> {
    let loaded: Vec<String> = jvm
        .classes()
        .iter()
        .filter(|class| !class.name.starts_with('['))
        .map(|class| class.name.replace('.', "/"))
        .collect();
    if all {
        return Ok(loaded);
    }

    let mut names: Vec<String> = Vec::new();
    for pattern in patterns {
        let pattern = pattern.replace('.', "/");
        if !pattern.contains(['*', '?']) {
            names.push(pattern);
            continue;
        }
        let matched: Vec<&String> = loaded
            .iter()
            .filter(|name| matches_pattern(&pattern, name))
            .collect();
        if matched.is_empty() {
            anyhow::bail!("no loaded class matches {pattern}");
        }
        names.extend(matched.into_iter().cloned());
    }
    let mut seen = std::collections::HashSet::new();
    names.retain(|name| seen.insert(name.clone()));
    Ok(names)
}

/// `*` stands for any text, `?` for one character.
fn matches_pattern(pattern: &str, text: &str) -> bool {
    match pattern.chars().next() {
        None => text.is_empty(),
        Some('*') => {
            let rest = &pattern[1..];
            text.char_indices()
                .map(|(at, _)| at)
                .chain([text.len()])
                .any(|at| matches_pattern(rest, &text[at..]))
        }
        Some(first) => text.chars().next().is_some_and(|next| {
            (first == '?' || first == next)
                && matches_pattern(&pattern[first.len_utf8()..], &text[next.len_utf8()..])
        }),
    }
}

fn show_class(jvm: &Jvm, klass: u64) -> Result<()> {
    let chain = jvm.superclasses(klass);
    let names: Vec<String> = chain.iter().map(|&class| jvm.class_label(class)).collect();
    println!("{}  (Klass {klass:#x})", names[0]);
    println!("  extends     {}", none_if_empty(&names[1..].join(" -> ")));

    let mut fields = jvm.declared_fields(klass)?.to_vec();
    fields.sort_by_key(|field| (!field.is_static(), field.offset));
    println!("  fields      {}", fields.len());
    for field in &fields {
        let kind = if field.is_static() {
            "static"
        } else {
            "      "
        };
        println!(
            "    +{:<#6x} {:04x} {kind} {:<28} {}",
            field.offset, field.flags, field.descriptor, field.name
        );
    }

    let methods = jvm.declared_methods(klass)?;
    println!("  methods     {}", methods.len());
    for method in &methods {
        let code = method.code.as_ref().map_or(String::new(), |code| {
            format!(
                "  [code {}, stack {}, locals {}, handlers {}, stack map {}]",
                code.bytes.len(),
                code.max_stack,
                code.max_locals,
                code.handlers.len(),
                code.stack_map.len()
            )
        });
        println!(
            "    {:04x}  {}{}{code}",
            method.flags, method.name, method.descriptor
        );
    }
    Ok(())
}

fn show_statics(jvm: &Jvm, klass: u64) -> Result<()> {
    let mirror = jvm.mirror(klass)?;
    let mut fields = jvm.declared_fields(klass)?.to_vec();
    fields.sort_by_key(|field| field.offset);

    for field in fields.iter().filter(|field| field.is_static()) {
        let value = jvm.value_at(mirror + u64::from(field.offset), &field.descriptor)?;
        println!(
            "  +{:<#6x} {:<28} {:<24} = {}",
            field.offset,
            field.descriptor,
            field.name,
            show(jvm, &value)
        );
    }
    Ok(())
}

/// An object, a string or an array, with its contents.
fn show_object(jvm: &Jvm, object: Object, count: u32) -> Result<()> {
    let name = jvm.class_label(object.klass);
    println!("{:#x}  {name}  (Klass {:#x})", object.address, object.klass);

    if name == "java/lang/String" {
        println!("  = {:?}", jvm.read_string(object)?);
        return Ok(());
    }

    if let Some(element) = name.strip_prefix('[') {
        let length = jvm.array_length(object)?;
        println!("  length {length}");
        for index in 0..length.min(count) {
            let value = jvm.array_element(object, element, index)?;
            println!("  [{index}] {}", show(jvm, &value));
        }
        if length > count {
            println!("  ... {} more (--count)", length - count);
        }
        return Ok(());
    }

    for class in jvm.superclasses(object.klass) {
        let mut fields: Vec<_> = jvm
            .declared_fields(class)?
            .iter()
            .filter(|field| !field.is_static())
            .cloned()
            .collect();
        if fields.is_empty() {
            continue;
        }
        fields.sort_by_key(|field| field.offset);

        println!("  -- {}", jvm.class_label(class));
        for field in &fields {
            let value =
                jvm.value_at(object.address + u64::from(field.offset), &field.descriptor)?;
            println!(
                "  +{:<#6x} {:<28} {:<24} = {}",
                field.offset,
                field.descriptor,
                field.name,
                show(jvm, &value)
            );
        }
    }
    Ok(())
}

/// A value on one line; objects with their class.
fn show(jvm: &Jvm, value: &Value) -> String {
    match value {
        Value::Object(object) => {
            format!("{:#x}  {}", object.address, jvm.class_label(object.klass))
        }
        value => value.to_string(),
    }
}

fn none_if_empty(text: &str) -> &str {
    if text.is_empty() { "-" } else { text }
}

fn parse_address(text: &str) -> Result<u64> {
    let digits = text.strip_prefix("0x").unwrap_or(text);
    u64::from_str_radix(digits, 16).map_err(|_| anyhow::anyhow!("{text} is not a hex address"))
}

/// The game process, its `jvm.dll` and the layout of that build.
struct Opened {
    process: Process,
    module: LiveModule,
    jvm_sha256: String,
    layout: Layout,
    origin: Origin,
}

impl Game {
    pub fn new(pid: Option<u32>, process: String, data: PathBuf) -> Self {
        Self { pid, process, data }
    }

    /// The results folders of this game's client, told by where it runs from.
    pub fn outputs(&self) -> Result<Outputs> {
        let client = outputs::running(self.pid, &self.process)
            .context("the game does not run from bin_global or bin_ru: pass the folders")?;
        Ok(Outputs::of(client))
    }

    fn process(&self) -> Result<Process> {
        Ok(match self.pid {
            Some(pid) => Process::open(pid)?,
            None => Process::find(&self.process)?,
        })
    }

    fn open(&self, rediscover: bool) -> Result<Opened> {
        let process = self.process()?;
        let module = process.module("jvm.dll")?;
        let jvm_sha256 = crate::sha256_file(&module.path)?;
        eprintln!("process {}, jvm.dll {jvm_sha256}", process.pid());

        let (layout, origin) = sz_jvm::layout(
            &process,
            &module,
            &jvm_sha256,
            &self.data.join("jvm-layout.json"),
            rediscover,
        )?;
        Ok(Opened {
            process,
            module,
            jvm_sha256,
            layout,
            origin,
        })
    }

    /// The game's JVM and the record format of its `jvm.dll`: the interpreter runs its opcodes.
    pub fn jvm_and_format(&self) -> Result<(Jvm, Format)> {
        let (jvm, format, _) = self.session()?;
        Ok((jvm, format))
    }

    /// As [`Self::jvm_and_format`], with the run of the game that addresses belong to.
    pub fn session(&self) -> Result<(Jvm, Format, Identity)> {
        let opened = self.open(false)?;
        let format = Format::load(&self.data.join("formats"), &opened.jvm_sha256)?;
        let identity = Identity {
            pid: opened.process.pid(),
            created: opened.process.created()?,
            jvm_sha256: opened.jvm_sha256,
            jvm_base: opened.module.base(),
        };
        let jvm = Jvm::open(opened.process, &opened.module, opened.layout)?;
        Ok((jvm, format, identity))
    }

    fn jvm(&self) -> Result<Jvm> {
        let opened = self.open(false)?;
        Ok(Jvm::open(opened.process, &opened.module, opened.layout)?)
    }
}

#[cfg(test)]
mod tests {
    use super::matches_pattern;

    #[test]
    fn patterns_match_like_shell_globs() {
        assert!(matches_pattern("org/lwjgl/*", "org/lwjgl/opengl/GL11"));
        assert!(matches_pattern("a/?/C", "a/b/C"));
        assert!(!matches_pattern("a/?/C", "a/bb/C"));
        assert!(matches_pattern("*Impl", "kotlin/KPropertyImpl"));
        assert!(!matches_pattern("org/*", "com/org/A"));
    }
}
