//! Format of the class records for one `jvm.dll` build, loaded from `data/formats/<sha256>.toml`.
//!
//! Everything that depends on the build lives in that file: custom opcodes, pool
//! masks, and the formulas that decode indices and counts. The decoder in this
//! module only holds the algorithm. The file layout and the formula syntax are
//! described in `docs/record-format.md`.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::{Error, Result};

use super::formula::{Formula, unsigned};

/// The decoded format description.
#[derive(Debug, Clone)]
pub struct Format {
    pub jvm_sha256: String,
    pub(crate) header: Header,
    pub(crate) pool: Pool,
    pub(crate) class: Class,
    pub(crate) fields: Fields,
    pub(crate) methods: Methods,
    pub(crate) code: Code,
    pub(crate) opcodes: Opcodes,
    pub(crate) transforms: Transforms,
    pub(crate) runtime: Runtime,
}

#[derive(Debug, Clone)]
pub(crate) struct Header {
    pub pool_count: Formula,
    pub major: Formula,
    pub minor: Formula,
}

#[derive(Debug, Clone)]
pub(crate) struct Pool {
    pub entry_xor: Mask,
    pub tags: Tags,
    pub integer: Formula,
    pub utf8_length: Formula,
    pub class: HashMap<u8, Formula>,
    pub string: HashMap<u8, Formula>,
    pub float: HashMap<u8, Formula>,
    pub pairs: HashMap<u16, Pair>,
    pub xors: HashMap<u16, Mask>,
    pub swaps: HashMap<u16, Swap>,
}

/// Custom constant pool tags.
#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) struct Tags {
    pub utf8: u8,
    pub integer: u8,
    pub float: u8,
    pub long: u8,
    pub double: u8,
    pub class: u8,
    pub string: u8,
}

/// A two-word pool entry (field, method and interface method refs, name and type).
#[derive(Debug, Clone)]
pub(crate) struct Pair {
    pub standard_tag: u8,

    /// For each output word: which input word it is made from (0 or 1) and how.
    pub outputs: [(usize, Formula); 2],
}

#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "RawMask")]
pub(crate) struct Mask {
    pub offset: usize,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) struct Swap {
    #[serde(default)]
    pub offset: usize,
    pub left: usize,
    pub right: usize,
    pub width: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct Class {
    pub hierarchy: Window,
    pub this_word: u16,
    pub interface_word: u16,
    pub flags: Formula,
    pub super_index: Formula,
    pub interface: Formula,
    pub attribute_count: Formula,
    pub attribute_length: Formula,
    pub attribute_name: Formula,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) struct Window {
    pub offset: usize,
    pub width: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct Fields {
    pub count: Formula,
    pub swap: Swap,
    pub attributes: Formula,
    pub descriptor: Formula,
    pub name: Formula,
    pub access: Formula,
    pub attribute_length: Formula,
    pub attribute_name: Formula,
}

#[derive(Debug, Clone)]
pub(crate) struct Methods {
    pub count: Formula,
    pub xor: Mask,
    pub attributes: Formula,
    pub descriptor: Formula,
    pub flags: Formula,
    pub name: Formula,
    pub attribute_name: Formula,
    pub attribute_length: Formula,
}

#[derive(Debug, Clone)]
pub(crate) struct Code {
    pub size: Formula,
    pub max_locals: Formula,
}

#[derive(Debug, Clone)]
pub(crate) struct Opcodes {
    /// Custom opcode → (width with the opcode byte, standard opcode).
    pub instructions: [Option<(u8, u8)>; 256],

    /// Custom opcode → standard branch.
    pub branches: [Option<u8>; 256],

    /// Custom opcode → `tableswitch` or `lookupswitch`.
    pub switches: [Option<u8>; 256],

    pub wide_prefix: u8,
    pub wide_iinc: u8,
    pub wide_operations: [bool; 256],
}

/// Opcodes only the game's interpreter writes, into the code of a class it links.
#[derive(Debug, Clone)]
pub(crate) struct Runtime {
    /// Custom opcode → (width with the opcode byte, standard opcode); these come
    /// before [`Opcodes::instructions`].
    pub instructions: [Option<(u8, u8)>; 256],

    /// `ldc` of a string: u1 resolved reference index.
    pub fast_aldc: u8,

    /// `ldc_w` of a string: u2 resolved reference index, little-endian.
    pub fast_aldc_w: u8,

    /// Two `iload` in one: u1 local, the second opcode, u1 local.
    pub iload_pair: u8,

    /// `aload_0` and `getfield` in one: the second opcode, u2 cache index, little-endian.
    pub aload_getfield: Vec<u8>,
}

/// Opcodes that stand for a chain of arithmetic on the value on the stack.
#[derive(Debug, Clone)]
pub(crate) struct Transforms {
    /// Custom opcode → kind and chain per selector byte.
    pub by_opcode: HashMap<u8, (TransformKind, BTreeMap<u8, Chain>)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransformKind {
    Integer,
    Short,
    Long,
}

/// Arithmetic emitted as bytecode: `add`, `sub` or `xor` with a constant.
pub(crate) type Chain = Vec<(Arithmetic, i128)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arithmetic {
    Add,
    Sub,
    Xor,
}

impl Format {
    /// Load the format of one `jvm.dll` build from `<folder>/<sha256>.toml`.
    ///
    /// # Errors
    ///
    /// The file is missing, is not valid TOML, or describes another build.
    pub fn load(folder: &Path, jvm_sha256: &str) -> Result<Self> {
        let path = folder.join(format!("{jvm_sha256}.toml"));
        let text = fs::read_to_string(&path).map_err(|source| Error::Io {
            path: path.clone(),
            source,
        })?;

        let format = Self::parse(&text).map_err(|error| match error {
            Error::InvalidFormat { name, problem } => Error::InvalidFormat {
                name: format!("{}: {name}", path.display()),
                problem,
            },
            other => other,
        })?;

        if format.jvm_sha256 != jvm_sha256 {
            return Err(invalid(
                "jvm_sha256",
                format!("is {}, the file name says {jvm_sha256}", format.jvm_sha256),
            ));
        }

        Ok(format)
    }

    /// Parse a format description.
    ///
    /// # Errors
    ///
    /// The text is not valid TOML or a value is out of range.
    pub fn parse(text: &str) -> Result<Self> {
        let raw: RawFormat =
            toml::from_str(text).map_err(|error| invalid("file", error.to_string()))?;

        Ok(Self {
            jvm_sha256: raw.jvm_sha256,
            header: Header {
                pool_count: formula("header.pool_count", &raw.header.pool_count)?,
                major: formula("header.major", &raw.header.major)?,
                minor: formula("header.minor", &raw.header.minor)?,
            },
            pool: parse_pool(raw.pool)?,
            class: Class {
                hierarchy: raw.class.hierarchy,
                this_word: raw.class.this_word,
                interface_word: raw.class.interface_word,
                flags: formula("class.flags", &raw.class.flags)?,
                super_index: formula("class.super", &raw.class.super_index)?,
                interface: formula("class.interface", &raw.class.interface)?,
                attribute_count: formula("class.attribute_count", &raw.class.attribute_count)?,
                attribute_length: formula("class.attribute_length", &raw.class.attribute_length)?,
                attribute_name: formula("class.attribute_name", &raw.class.attribute_name)?,
            },
            fields: Fields {
                count: formula("fields.count", &raw.fields.count)?,
                swap: raw.fields.swap,
                attributes: formula("fields.attributes", &raw.fields.attributes)?,
                descriptor: formula("fields.descriptor", &raw.fields.descriptor)?,
                name: formula("fields.name", &raw.fields.name)?,
                access: formula("fields.access", &raw.fields.access)?,
                attribute_length: formula("fields.attribute_length", &raw.fields.attribute_length)?,
                attribute_name: formula("fields.attribute_name", &raw.fields.attribute_name)?,
            },
            methods: Methods {
                count: formula("methods.count", &raw.methods.count)?,
                xor: raw.methods.xor,
                attributes: formula("methods.attributes", &raw.methods.attributes)?,
                descriptor: formula("methods.descriptor", &raw.methods.descriptor)?,
                flags: formula("methods.flags", &raw.methods.flags)?,
                name: formula("methods.name", &raw.methods.name)?,
                attribute_name: formula("methods.attribute_name", &raw.methods.attribute_name)?,
                attribute_length: formula(
                    "methods.attribute_length",
                    &raw.methods.attribute_length,
                )?,
            },
            code: Code {
                size: formula("code.size", &raw.code.size)?,
                max_locals: formula("code.max_locals", &raw.code.max_locals)?,
            },
            opcodes: parse_opcodes(&raw.opcodes)?,
            transforms: parse_transforms(raw.transforms)?,
            runtime: Runtime {
                instructions: instructions("runtime.instructions", &raw.runtime.instructions)?,
                fast_aldc: raw.runtime.fast_aldc,
                fast_aldc_w: raw.runtime.fast_aldc_w,
                iload_pair: raw.runtime.iload_pair,
                aload_getfield: raw.runtime.aload_getfield,
            },
        })
    }
}

fn parse_pool(raw: RawPool) -> Result<Pool> {
    let mut pairs = HashMap::new();
    for (key, [first, second]) in &raw.pairs {
        let name = format!("pool.pairs.{key}");
        let key = number::<u16>(&name, key)?;
        let tag = u8::try_from(key >> 8).expect("high byte of a u16");

        let standard_tag = raw
            .pair_tags
            .iter()
            .find(|(pair_tag, _)| number::<u8>(&name, pair_tag).ok() == Some(tag))
            .map(|(_, &standard)| standard)
            .ok_or_else(|| invalid(&name, format!("tag {tag:#04x} is not in pool.pair_tags")))?;

        let outputs = [pair_output(&name, first)?, pair_output(&name, second)?];
        pairs.insert(
            key,
            Pair {
                standard_tag,
                outputs,
            },
        );
    }

    Ok(Pool {
        entry_xor: raw.entry_xor,
        tags: raw.tags,
        integer: formula("pool.integer", &raw.integer)?,
        utf8_length: formula("pool.utf8_length", &raw.utf8_length)?,
        class: formulas("pool.class", &raw.class)?,
        string: formulas("pool.string", &raw.string)?,
        float: formulas("pool.float", &raw.float)?,
        pairs,
        xors: keyed("pool.xors", raw.xors)?,
        swaps: keyed("pool.swaps", raw.swaps)?,
    })
}

/// `"b: rotl 5, xor 0x3be"` → (1, formula).
fn pair_output(name: &str, text: &str) -> Result<(usize, Formula)> {
    let (source, chain) = text
        .split_once(':')
        .ok_or_else(|| invalid(name, format!("{text:?} does not start with `a:` or `b:`")))?;

    let source = match source.trim() {
        "a" => 0,
        "b" => 1,
        other => {
            return Err(invalid(
                name,
                format!("source word {other:?} is not `a` or `b`"),
            ));
        }
    };

    Ok((source, formula(name, chain)?))
}

fn parse_opcodes(raw: &RawOpcodes) -> Result<Opcodes> {
    let mut wide_operations = [false; 256];
    for &operation in &raw.wide.operations {
        wide_operations[usize::from(operation)] = true;
    }

    Ok(Opcodes {
        instructions: instructions("opcodes", &raw.instructions)?,
        branches: by_byte("opcodes.branches", &raw.branches)?,
        switches: by_byte("opcodes.switches", &raw.switches)?,
        wide_prefix: raw.wide.prefix,
        wide_iinc: raw.wide.iinc,
        wide_operations,
    })
}

fn parse_transforms(raw: RawTransforms) -> Result<Transforms> {
    let mut by_opcode = HashMap::new();

    for (kind, section, name) in [
        (TransformKind::Integer, raw.integer, "transforms.integer"),
        (TransformKind::Short, raw.short, "transforms.short"),
    ] {
        by_opcode.insert(section.opcode, (kind, chains(name, &section.selectors)?));
    }

    for (opcode, selectors) in &raw.long {
        let name = format!("transforms.long.{opcode}");
        let opcode = number::<u8>(&name, opcode)?;
        by_opcode.insert(opcode, (TransformKind::Long, chains(&name, selectors)?));
    }

    Ok(Transforms { by_opcode })
}

/// Selector → chain like `"add 0x4953912f, xor 0x69c42b23"`.
fn chains(name: &str, selectors: &BTreeMap<String, String>) -> Result<BTreeMap<u8, Chain>> {
    let mut parsed = BTreeMap::new();

    for (selector, text) in selectors {
        let name = format!("{name}.{selector}");
        let mut chain = Chain::new();

        for step in text.split(',') {
            let (operation, value) = step
                .trim()
                .split_once(' ')
                .ok_or_else(|| invalid(&name, format!("{step:?} is not `operation value`")))?;

            let operation = match operation {
                "add" => Arithmetic::Add,
                "sub" => Arithmetic::Sub,
                "xor" => Arithmetic::Xor,
                other => return Err(invalid(&name, format!("{other:?} is not add, sub or xor"))),
            };
            chain.push((operation, signed(&name, value.trim())?));
        }

        parsed.insert(number::<u8>(&name, selector)?, chain);
    }

    Ok(parsed)
}

// ---------------------------------------------------------------- file layout

#[derive(Deserialize)]
struct RawFormat {
    jvm_sha256: String,
    header: RawHeader,
    pool: RawPool,
    class: RawClass,
    fields: RawFields,
    methods: RawMethods,
    code: RawCode,
    opcodes: RawOpcodes,
    transforms: RawTransforms,
    runtime: RawRuntime,
}

#[derive(Deserialize)]
struct RawHeader {
    pool_count: String,
    major: String,
    minor: String,
}

#[derive(Deserialize)]
struct RawPool {
    entry_xor: Mask,
    tags: Tags,
    integer: String,
    utf8_length: String,
    class: BTreeMap<String, String>,
    string: BTreeMap<String, String>,
    float: BTreeMap<String, String>,
    pair_tags: BTreeMap<String, u8>,
    pairs: BTreeMap<String, [String; 2]>,
    xors: BTreeMap<String, Mask>,
    swaps: BTreeMap<String, Swap>,
}

#[derive(Deserialize)]
struct RawMask {
    offset: usize,
    mask: String,
}

impl TryFrom<RawMask> for Mask {
    type Error = String;

    fn try_from(raw: RawMask) -> std::result::Result<Self, String> {
        let bytes = hex::decode(&raw.mask)
            .map_err(|error| format!("mask {:?} is not hex: {error}", raw.mask))?;
        Ok(Self {
            offset: raw.offset,
            bytes,
        })
    }
}

#[derive(Deserialize)]
struct RawClass {
    hierarchy: Window,
    this_word: u16,
    interface_word: u16,
    flags: String,
    #[serde(rename = "super")]
    super_index: String,
    interface: String,
    attribute_count: String,
    attribute_length: String,
    attribute_name: String,
}

#[derive(Deserialize)]
struct RawFields {
    count: String,
    swap: Swap,
    attributes: String,
    descriptor: String,
    name: String,
    access: String,
    attribute_length: String,
    attribute_name: String,
}

#[derive(Deserialize)]
struct RawMethods {
    count: String,
    xor: Mask,
    attributes: String,
    descriptor: String,
    flags: String,
    name: String,
    attribute_name: String,
    attribute_length: String,
}

#[derive(Deserialize)]
struct RawCode {
    size: String,
    max_locals: String,
}

#[derive(Deserialize)]
struct RawOpcodes {
    branches: BTreeMap<String, u8>,
    switches: BTreeMap<String, u8>,
    wide: RawWide,
    #[serde(flatten)]
    instructions: BTreeMap<String, [u8; 2]>,
}

#[derive(Deserialize)]
struct RawWide {
    prefix: u8,
    iinc: u8,
    operations: Vec<u8>,
}

#[derive(Deserialize)]
struct RawRuntime {
    fast_aldc: u8,
    fast_aldc_w: u8,
    iload_pair: u8,
    aload_getfield: Vec<u8>,
    instructions: BTreeMap<String, [u8; 2]>,
}

#[derive(Deserialize)]
struct RawTransforms {
    integer: RawTransform,
    short: RawTransform,
    long: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Deserialize)]
struct RawTransform {
    opcode: u8,
    #[serde(flatten)]
    selectors: BTreeMap<String, String>,
}

// ---------------------------------------------------------------- helpers

fn formula(name: &str, text: &str) -> Result<Formula> {
    Formula::parse(text).map_err(|problem| invalid(name, problem))
}

fn formulas(name: &str, raw: &BTreeMap<String, String>) -> Result<HashMap<u8, Formula>> {
    raw.iter()
        .map(|(key, text)| {
            let name = format!("{name}.{key}");
            Ok((number::<u8>(&name, key)?, formula(&name, text)?))
        })
        .collect()
}

fn keyed<T>(name: &str, raw: BTreeMap<String, T>) -> Result<HashMap<u16, T>> {
    raw.into_iter()
        .map(|(key, value)| Ok((number::<u16>(&format!("{name}.{key}"), &key)?, value)))
        .collect()
}

/// Opcode → `[width with the opcode, standard opcode]`.
fn instructions(name: &str, raw: &BTreeMap<String, [u8; 2]>) -> Result<[Option<(u8, u8)>; 256]> {
    let mut table = [None; 256];
    for (key, [width, standard]) in raw {
        let opcode = number::<u8>(&format!("{name}.{key}"), key)?;
        table[usize::from(opcode)] = Some((*width, *standard));
    }
    Ok(table)
}

fn by_byte(name: &str, raw: &BTreeMap<String, u8>) -> Result<[Option<u8>; 256]> {
    let mut table = [None; 256];
    for (key, &value) in raw {
        table[usize::from(number::<u8>(&format!("{name}.{key}"), key)?)] = Some(value);
    }
    Ok(table)
}

/// `"0x6976"` → 0x6976, checked against the target type.
fn number<T: TryFrom<u64>>(name: &str, text: &str) -> Result<T> {
    let value = unsigned(text).map_err(|problem| invalid(name, problem))?;
    T::try_from(value).map_err(|_| invalid(name, format!("{text} is out of range")))
}

/// A constant of a transform chain: may be negative (`-0x456e`) or a full u64.
fn signed(name: &str, text: &str) -> Result<i128> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };

    let value = i128::from(unsigned(digits).map_err(|problem| invalid(name, problem))?);
    Ok(if negative { -value } else { value })
}

fn invalid(name: &str, problem: impl Into<String>) -> Error {
    Error::InvalidFormat {
        name: name.to_owned(),
        problem: problem.into(),
    }
}
