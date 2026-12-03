//! `sz live`: read the running game. Nothing is written to it.

use std::path::PathBuf;

use anyhow::Result;
use clap::Subcommand;
use sz_jvm::{Jvm, Layout, Object, Origin, Value};
use sz_process::{LiveModule, Process};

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
            let (_, _, layout, origin) = game.open(*rediscover)?;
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

impl Game {
    /// The game process, its `jvm.dll` and the layout of that build.
    fn open(&self, rediscover: bool) -> Result<(Process, LiveModule, Layout, Origin)> {
        let process = match self.pid {
            Some(pid) => Process::open(pid)?,
            None => Process::find(&self.process)?,
        };
        let jvm = process.module("jvm.dll")?;
        let jvm_sha256 = crate::sha256_file(&jvm.path)?;
        eprintln!("process {}, jvm.dll {jvm_sha256}", process.pid());

        let (layout, origin) = sz_jvm::layout(
            &process,
            &jvm,
            &jvm_sha256,
            &self.data.join("jvm-layout.json"),
            rediscover,
        )?;
        Ok((process, jvm, layout, origin))
    }

    /// The game's JVM, ready to read classes and values.
    fn jvm(&self) -> Result<Jvm> {
        let (process, module, layout, _) = self.open(false)?;
        Ok(Jvm::open(process, &module, layout)?)
    }
}
