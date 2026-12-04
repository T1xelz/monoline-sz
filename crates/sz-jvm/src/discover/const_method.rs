//! Members of `ConstMethod` that a class file needs: code, its size, the stack
//! limits, the flags of the tables after the code, and the stack map.
//!
//! - Code size: the protector keeps it encoded; its decoder is found in
//!   [`super::decoders`]. It gives 0 exactly for native and abstract methods.
//! - Size (in words) and the code start: a `ConstMethod` without code is at least
//!   the header, the smallest one is the header alone, and every `ConstMethod`
//!   holds the header and its code.
//! - Flags: when none is set, the `ConstMethod` ends with the code.
//! - Max locals and max stack: zero without code; max locals hold the parameters.
//! - Stack map: an `Array<u1>` that parses as `StackMapTable` frames inside the code.

use super::Discovery;
use super::klass::as_offset;
use crate::memory::{u16_at, u32_at, u64_at};
use crate::{Error, Result};

/// Bytes of a `ConstMethod` read: the header is shorter.
const HEADER_SCAN: usize = 0x100;

/// Longest code of a method (the class-file limit).
const CODE_LIMIT: u64 = 0xffff;

/// `ConstMethod` flags `HotSpot` defines; the protector keeps their meaning.
const KNOWN_FLAGS: u16 = 0x07ff;
const HAS_EXCEPTION_TABLE: u16 = 0x0008;

const ABSTRACT: u16 = 0x0400;
const NATIVE: u16 = 0x0100;

pub(super) struct ConstMethod {
    /// u32 size of the whole `ConstMethod` in 8-byte words.
    pub size: u32,
    /// Where the code starts: the size of the header.
    pub code: u32,
    pub flags: u32,
    pub max_stack: u32,
    pub max_locals: u32,
    /// `Array<u1>*` of the `StackMapTable` attribute, or null.
    pub stack_map: u32,
    /// Decoder of the code size (`RCX` = `Method*`), from the start of `jvm.dll`.
    pub code_size_decoder: u32,
}

/// One sampled method: what is known of it before the `ConstMethod` is measured.
struct Row {
    has_code: bool,
    parameters: u16,
    /// The start of its `ConstMethod`.
    bytes: Vec<u8>,
}

/// Members of `Method` and `ConstMethod` measured before this step.
pub(super) struct Known {
    pub const_method: u32,
    pub constants: u32,
    pub method_flags: u32,
    pub size_of_parameters: u32,
    pub name_decoder: u64,
}

impl Discovery<'_> {
    pub(super) fn const_method(&self, methods: &[u64], known: &Known) -> Result<ConstMethod> {
        let unreadable = || Error::Layout("sampled methods cannot be read".into());
        let mut rows = Vec::new();
        for &method in methods {
            let flags = self
                .memory
                .u16(method + u64::from(known.method_flags))
                .ok_or_else(unreadable)?;
            let address = self
                .memory
                .u64(method + u64::from(known.const_method))
                .ok_or_else(unreadable)?;
            let bytes = self
                .memory
                .read(address, HEADER_SCAN)
                .ok_or_else(unreadable)?;
            rows.push(Row {
                has_code: flags & (ABSTRACT | NATIVE) == 0,
                parameters: u16_at(&bytes, known.size_of_parameters as usize),
                bytes,
            });
        }

        let has_code: Vec<bool> = rows.iter().map(|row| row.has_code).collect();
        let (decoder, lengths) = self.code_size_decoder(known.name_decoder, methods, &has_code)?;
        let header_end = (known.constants + 8).max(known.size_of_parameters + 2) as usize;
        let (size, code) = size_and_code(&rows, &lengths, header_end)?;

        let mut taken: Vec<usize> = vec![
            known.constants as usize,
            known.size_of_parameters as usize,
            size,
            size + 2,
        ];
        let flags = flags(&rows, &lengths, (size, code), &taken)?;
        taken.push(flags);
        let max_locals = max_locals(&rows, code, &taken)?;
        taken.push(max_locals);
        let max_stack = max_stack(&rows, &lengths, code, &taken)?;
        let stack_map = self.stack_map(&rows, &lengths, code)?;

        Ok(ConstMethod {
            size: as_offset(size),
            code: as_offset(code),
            flags: as_offset(flags),
            max_stack: as_offset(max_stack),
            max_locals: as_offset(max_locals),
            stack_map: as_offset(stack_map),
            code_size_decoder: u32::try_from(decoder - self.code.start)
                .expect("inside jvm.dll, whose size is a u32"),
        })
    }

    /// The `Array<u1>*` that parses as a stack map of the code on every method that
    /// has one, and is null on every method without code.
    fn stack_map(&self, rows: &[Row], lengths: &[u64], code: usize) -> Result<usize> {
        let found: Vec<usize> = (0..code)
            .step_by(8)
            .filter(|&offset| {
                let mut seen = 0;
                let all = rows.iter().zip(lengths).all(|(row, &length)| {
                    let address = u64_at(&row.bytes, offset);
                    if address == 0 {
                        return true;
                    }
                    seen += 1;
                    row.has_code
                        && address.is_multiple_of(8)
                        && self.memory.u32(address).is_some_and(|size| {
                            size <= 0x10000
                                && self
                                    .memory
                                    .read(address + 4, size as usize)
                                    .is_some_and(|table| is_stack_map(&table, length))
                        })
                });
                all && seen > 0
            })
            .collect();
        one("stack map", &found)
    }
}

/// `(size, code start)`: the u32 for which the smallest `ConstMethod` without code
/// is a header of at least `header_end` bytes, and every `ConstMethod` holds the
/// header and its code.
fn size_and_code(rows: &[Row], lengths: &[u64], header_end: usize) -> Result<(usize, usize)> {
    let found: Vec<(usize, usize)> = (0..header_end)
        .step_by(4)
        .filter_map(|offset| {
            let bytes = |row: &Row| 8 * u64::from(u32_at(&row.bytes, offset));
            let header = rows.iter().filter(|row| !row.has_code).map(bytes).min()?;
            let fits = (header_end as u64..=HEADER_SCAN as u64).contains(&header)
                && rows.iter().zip(lengths).all(|(row, &length)| {
                    let size = bytes(row);
                    header + length <= size && size - header - length <= CODE_LIMIT
                });
            let header = usize::try_from(header).ok()?;
            fits.then_some((offset, header))
        })
        .collect();
    one("ConstMethod size", &found)
}

/// The u16 that, when zero, means the `ConstMethod` ends with the code (aligned
/// to a word), has only known flags, and never marks an exception table without code.
fn flags(
    rows: &[Row],
    lengths: &[u64],
    (size, code): (usize, usize),
    taken: &[usize],
) -> Result<usize> {
    let found = (0..code)
        .step_by(2)
        .filter(|offset| !taken.contains(offset))
        .filter(|&offset| {
            let mut set = 0;
            let all = rows.iter().zip(lengths).all(|(row, &length)| {
                let flags = u16_at(&row.bytes, offset);
                if flags == 0 {
                    let end = (code as u64 + length).next_multiple_of(8);
                    return 8 * u64::from(u32_at(&row.bytes, size)) == end;
                }
                set += 1;
                flags & !KNOWN_FLAGS == 0 && (row.has_code || flags & HAS_EXCEPTION_TABLE == 0)
            });
            all && set > 0
        });
    one("ConstMethod flags", &found.collect::<Vec<_>>())
}

/// The u16 that is zero without code and holds at least the parameters with code.
fn max_locals(rows: &[Row], code: usize, taken: &[usize]) -> Result<usize> {
    let found = (0..code)
        .step_by(2)
        .filter(|offset| !taken.contains(offset))
        .filter(|&offset| {
            rows.iter().all(|row| {
                let value = u16_at(&row.bytes, offset);
                if row.has_code {
                    value >= row.parameters
                } else {
                    value == 0
                }
            })
        });
    one("max locals", &found.collect::<Vec<_>>())
}

/// The u16 that is zero without code, set on most methods with code, and never
/// more than two slots per byte of code (`lconst_0` pushes two with one byte).
fn max_stack(rows: &[Row], lengths: &[u64], code: usize, taken: &[usize]) -> Result<usize> {
    let with_code = rows.iter().filter(|row| row.has_code).count();
    let found = (0..code)
        .step_by(2)
        .filter(|offset| !taken.contains(offset))
        .filter(|&offset| {
            let mut set = 0;
            let all = rows.iter().zip(lengths).all(|(row, &length)| {
                let value = u64::from(u16_at(&row.bytes, offset));
                set += usize::from(value != 0);
                if row.has_code {
                    value <= 2 * length
                } else {
                    value == 0
                }
            });
            all && set * 2 >= with_code
        });
    one("max stack", &found.collect::<Vec<_>>())
}

/// `table` is a `StackMapTable` (u2 count, then frames) whose frames lie inside
/// `length` bytes of code.
fn is_stack_map(table: &[u8], length: u64) -> bool {
    let mut reader = Reader {
        bytes: table,
        at: 0,
    };
    let Some(count) = reader.u16() else {
        return false;
    };

    let mut position: i64 = -1;
    for _ in 0..count {
        let Some(frame) = reader.u8() else {
            return false;
        };
        let delta = match frame {
            0..=63 => Some(u16::from(frame)),
            64..=127 => reader.types(1).then_some(u16::from(frame - 64)),
            247 => reader.u16().filter(|_| reader.types(1)),
            248..=251 => reader.u16(),
            252..=254 => reader
                .u16()
                .filter(|_| reader.types(usize::from(frame - 251))),
            255 => reader.u16().filter(|_| {
                let locals = reader.u16();
                locals.is_some_and(|locals| reader.types(usize::from(locals)))
                    && reader
                        .u16()
                        .is_some_and(|stack| reader.types(usize::from(stack)))
            }),
            _ => None,
        };
        let Some(delta) = delta else {
            return false;
        };
        position += i64::from(delta) + 1;
        if position >= i64::try_from(length).unwrap_or(i64::MAX) {
            return false;
        }
    }
    reader.at == table.len()
}

/// Reads a `StackMapTable` (big-endian).
struct Reader<'b> {
    bytes: &'b [u8],
    at: usize,
}

impl Reader<'_> {
    fn u8(&mut self) -> Option<u8> {
        let byte = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(byte)
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes([self.u8()?, self.u8()?]))
    }

    /// `count` verification types: a tag, and two more bytes for objects and
    /// uninitialized values.
    fn types(&mut self, count: usize) -> bool {
        (0..count).all(|_| match self.u8() {
            Some(0..=6) => true,
            Some(7 | 8) => self.u16().is_some(),
            _ => false,
        })
    }
}

/// The one candidate, or an error that names all.
fn one<T: std::fmt::Debug + Copy>(what: &str, found: &[T]) -> Result<T> {
    match found {
        [one] => Ok(*one),
        _ => Err(Error::Layout(format!(
            "{what} offset is ambiguous: {found:x?}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::is_stack_map;

    #[test]
    fn stack_maps_parse_inside_the_code() {
        // Two frames: same (delta 5), then full (delta 3) with an int local and an Object on the stack.
        let table = [0, 2, 5, 255, 0, 3, 0, 1, 1, 0, 1, 7, 0, 9];
        assert!(is_stack_map(&table, 10));
        assert!(!is_stack_map(&table, 9), "the second frame is at 9");
        assert!(!is_stack_map(&table[..13], 10), "cut short");
        assert!(!is_stack_map(&[0, 1, 5, 0], 10), "a byte left over");
        assert!(!is_stack_map(&[0, 1, 200], 10), "unknown frame type");
    }
}
