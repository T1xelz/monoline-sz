//! A method body in a form that does not depend on its class file: constants
//! in place of constant pool indexes, instruction numbers in place of byte
//! offsets, frames as the full state of locals and stack. Two bodies are equal
//! when the JVM runs them the same. `nop`s are not counted: patches fill with
//! them, the dump keeps the ones in the game's code, compilers drop them.
//!
//! This is how the class in memory after a patch is checked against the
//! edited class: it covers the encoding and that the old exception table and
//! stack map fit the new code.

use cafebabe::MethodInfo;
use cafebabe::attributes::{AttributeData, CodeData, StackMapEntry, VerificationType};
use cafebabe::bytecode::Opcode;
use cafebabe::descriptors::{FieldDescriptor, FieldType};

/// One method, ready to compare.
#[derive(Debug, PartialEq, Eq)]
pub struct Body {
    pub instructions: Vec<String>,
    pub handlers: Vec<String>,
    pub frames: Vec<String>,
}

impl Body {
    /// The body of `method` of `class`; `None` without code.
    pub fn of(class: &str, method: &MethodInfo) -> Result<Option<Self>, String> {
        let Some(code) = code(method) else {
            return Ok(None);
        };
        let bytecode = code
            .bytecode
            .as_ref()
            .ok_or_else(|| format!("{}: bytecode not parsed", method.name))?;
        let opcodes = &bytecode.opcodes;
        // Number of each instruction without the nops; a nop gets the number
        // of the instruction after it, the code end the count.
        let mut numbers = Vec::with_capacity(opcodes.len() + 1);
        let mut counted = 0;
        for (_, opcode) in opcodes {
            numbers.push(counted);
            if !matches!(opcode, Opcode::Nop) {
                counted += 1;
            }
        }
        numbers.push(counted);
        let number = |offset: i64| -> Result<usize, String> {
            let offset = usize::try_from(offset).map_err(|_| format!("offset {offset}"))?;
            let index = if offset == code.code.len() {
                opcodes.len()
            } else {
                bytecode
                    .get_opcode_index(offset)
                    .ok_or_else(|| format!("offset {offset} is not an instruction"))?
            };
            Ok(numbers[index])
        };

        let instructions = opcodes
            .iter()
            .filter(|(_, opcode)| !matches!(opcode, Opcode::Nop))
            .map(|(offset, opcode)| instruction(opcode, *offset, &number))
            .collect::<Result<_, _>>()?;
        let handlers = code
            .exception_table
            .iter()
            .map(|entry| {
                Ok(format!(
                    "{}..{} -> {} {:?}",
                    number(entry.start_pc.into())?,
                    number(entry.end_pc.into())?,
                    number(entry.handler_pc.into())?,
                    entry.catch_type
                ))
            })
            .collect::<Result<_, String>>()?;
        let frames = frames(code, &initial_locals(class, method), &number)?;

        Ok(Some(Self {
            instructions,
            handlers,
            frames,
        }))
    }

    /// The first difference from `other`, for messages.
    #[must_use]
    pub fn difference(&self, other: &Self) -> Option<String> {
        let parts = [
            ("instruction", &self.instructions, &other.instructions),
            ("exception handler", &self.handlers, &other.handlers),
            ("stack map frame", &self.frames, &other.frames),
        ];
        parts.into_iter().find_map(|(what, mine, theirs)| {
            let at =
                (0..mine.len().max(theirs.len())).find(|&at| mine.get(at) != theirs.get(at))?;
            Some(format!(
                "{what} {at}: {:?} instead of {:?}",
                mine.get(at),
                theirs.get(at)
            ))
        })
    }
}

pub fn code<'m, 'a>(method: &'m MethodInfo<'a>) -> Option<&'m CodeData<'a>> {
    method
        .attributes
        .iter()
        .find_map(|attribute| match &attribute.data {
            AttributeData::Code(code) => Some(code),
            _ => None,
        })
}

/// The instruction with its jump targets as instruction numbers. `ldc_w` and
/// `ldc` are the same; wide and narrow forms already are.
fn instruction(
    opcode: &Opcode,
    offset: usize,
    number: &impl Fn(i64) -> Result<usize, String>,
) -> Result<String, String> {
    let mut opcode = opcode.clone();
    let mut jumps: Vec<&mut i32> = Vec::new();
    match &mut opcode {
        Opcode::Goto(jump)
        | Opcode::IfAcmpeq(jump)
        | Opcode::IfAcmpne(jump)
        | Opcode::IfIcmpeq(jump)
        | Opcode::IfIcmpge(jump)
        | Opcode::IfIcmpgt(jump)
        | Opcode::IfIcmple(jump)
        | Opcode::IfIcmplt(jump)
        | Opcode::IfIcmpne(jump)
        | Opcode::Ifeq(jump)
        | Opcode::Ifge(jump)
        | Opcode::Ifgt(jump)
        | Opcode::Ifle(jump)
        | Opcode::Iflt(jump)
        | Opcode::Ifne(jump)
        | Opcode::Ifnonnull(jump)
        | Opcode::Ifnull(jump)
        | Opcode::Jsr(jump) => jumps.push(jump),
        Opcode::Lookupswitch(table) => {
            jumps.push(&mut table.default);
            jumps.extend(table.match_offsets.iter_mut().map(|(_, jump)| jump));
        }
        Opcode::Tableswitch(table) => {
            jumps.push(&mut table.default);
            jumps.extend(table.jumps.iter_mut());
        }
        _ => {}
    }
    let base = i64::try_from(offset).expect("code offsets are small");
    let mut targets = Vec::with_capacity(jumps.len());
    for jump in jumps {
        targets.push(number(base + i64::from(*jump))?);
        *jump = 0;
    }

    let text = format!("{opcode:?}");
    let text = text
        .strip_prefix("LdcW(")
        .map_or(text.clone(), |rest| format!("Ldc({rest}"));
    Ok(if targets.is_empty() {
        text
    } else {
        format!("{text} -> {targets:?}")
    })
}

/// Each frame of the stack map with its instruction number and the full
/// locals and stack, whatever compressed form it is written in.
fn frames(
    code: &CodeData,
    initial: &[String],
    number: &impl Fn(i64) -> Result<usize, String>,
) -> Result<Vec<String>, String> {
    let Some(entries) = code
        .attributes
        .iter()
        .find_map(|attribute| match &attribute.data {
            AttributeData::StackMapTable(entries) => Some(entries),
            _ => None,
        })
    else {
        return Ok(Vec::new());
    };

    let types = |types: &[VerificationType]| -> Result<Vec<String>, String> {
        types
            .iter()
            .map(|kind| verification_type(kind, number))
            .collect()
    };
    let mut locals = initial.to_vec();
    let mut offset = -1_i64;
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let (delta, stack) = match entry {
            StackMapEntry::Same { offset_delta } => (offset_delta, Vec::new()),
            StackMapEntry::SameLocals1StackItem {
                offset_delta,
                stack,
            } => (offset_delta, types(std::slice::from_ref(stack))?),
            StackMapEntry::Chop {
                offset_delta,
                chop_count,
            } => {
                let kept = locals
                    .len()
                    .checked_sub(usize::from(*chop_count))
                    .ok_or("a frame chops more locals than there are")?;
                locals.truncate(kept);
                (offset_delta, Vec::new())
            }
            StackMapEntry::Append {
                offset_delta,
                locals: added,
            } => {
                locals.extend(types(added)?);
                (offset_delta, Vec::new())
            }
            StackMapEntry::FullFrame {
                offset_delta,
                locals: all,
                stack,
            } => {
                locals = types(all)?;
                (offset_delta, types(stack)?)
            }
        };
        offset += i64::from(*delta) + 1;
        out.push(format!(
            "{}: locals {locals:?} stack {stack:?}",
            number(offset)?
        ));
    }
    Ok(out)
}

/// A verification type as a descriptor, the way [`initial_locals`] writes them.
fn verification_type(
    kind: &VerificationType,
    number: &impl Fn(i64) -> Result<usize, String>,
) -> Result<String, String> {
    Ok(match kind {
        VerificationType::Top => "top".to_owned(),
        VerificationType::Integer => "I".to_owned(),
        VerificationType::Float => "F".to_owned(),
        VerificationType::Long => "J".to_owned(),
        VerificationType::Double => "D".to_owned(),
        VerificationType::Null => "null".to_owned(),
        VerificationType::UninitializedThis => "uninitialized this".to_owned(),
        VerificationType::Object { class_name } => object(class_name),
        VerificationType::Uninitialized { code_offset } => {
            format!("uninitialized {}", number(i64::from(*code_offset))?)
        }
    })
}

/// Locals on entry: `this`, then the parameters.
fn initial_locals(class: &str, method: &MethodInfo) -> Vec<String> {
    let mut locals = Vec::new();
    if !method
        .access_flags
        .contains(cafebabe::MethodAccessFlags::STATIC)
    {
        locals.push(if method.name == "<init>" && class != "java/lang/Object" {
            "uninitialized this".to_owned()
        } else {
            object(class)
        });
    }
    locals.extend(method.descriptor.parameters.iter().map(parameter));
    locals
}

fn parameter(parameter: &FieldDescriptor) -> String {
    if parameter.dimensions > 0 {
        return parameter.to_string();
    }
    match &parameter.field_type {
        FieldType::Byte
        | FieldType::Char
        | FieldType::Short
        | FieldType::Boolean
        | FieldType::Integer => "I".to_owned(),
        FieldType::Float => "F".to_owned(),
        FieldType::Long => "J".to_owned(),
        FieldType::Double => "D".to_owned(),
        FieldType::Object(name) => object(&name.to_string()),
    }
}

/// An object type by its class name; array classes are named by their descriptor.
fn object(name: &str) -> String {
    if name.starts_with('[') {
        name.to_owned()
    } else {
        format!("L{name};")
    }
}

#[cfg(test)]
mod tests;
