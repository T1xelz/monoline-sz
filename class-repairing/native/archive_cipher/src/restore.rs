//! Protected record -> standard class file: the Rust build of restore_class() in
//! szdeob/decoder/restore_class.py, which stays the reference.
//!
//! Only the successful path is implemented. Anything unusual (a record the Python
//! decoder rejects, or a corner of its semantics such as a negative Utf8 length)
//! returns `Fail` and the caller reruns the Python decoder, whose answer counts.
//! So a success here must equal the Python result byte for byte; everything else
//! just costs a fallback. All tables (opcodes, transforms, operand formulas as
//! 65536-entry lookups, pool mutations) come from Python in one blob.

use std::collections::HashSet;

pub struct Fail;
type R<T> = Result<T, Fail>;

macro_rules! ensure {
    ($cond:expr) => {
        if !($cond) {
            return Err(Fail);
        }
    };
}

// ---------------------------------------------------------------- tables

struct Transform {
    bytes: Vec<u8>,
    standard: u8,
    extra: u8,
}

struct Pair {
    standard: u8,
    source: [u8; 2], // 0: first word (a), 1: second word (b)
    table: [Vec<u16>; 2],
}

pub struct Config {
    table: [u8; 16],
    hierarchy: Option<Vec<u8>>,
    instructions: Vec<Option<(u8, u8)>>, // width, standard
    branches: Vec<Option<u8>>,
    switches: Vec<Option<u8>>,
    wide: Vec<bool>,
    ref_tags: Vec<u8>,
    terminal: Vec<bool>,
    transforms: Vec<Option<Vec<Transform>>>, // per opcode, 256 selectors
    xors: Vec<Option<(usize, Vec<u8>)>>,      // per tag << 8 | variant
    swaps: Vec<Option<(usize, usize, usize)>>,
    substitutions: Vec<Option<(usize, usize, Vec<u8>)>>,
    class_ops: Vec<Option<Vec<u16>>>,
    string_ops: Vec<Option<Vec<u16>>>,
    float_ops: Vec<bool>,
    pairs: Vec<Option<Pair>>,
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> R<&'a [u8]> {
        ensure!(self.at + n <= self.data.len());
        let out = &self.data[self.at..self.at + n];
        self.at += n;
        Ok(out)
    }
    fn u8(&mut self) -> R<u8> {
        Ok(self.bytes(1)?[0])
    }
    fn u16(&mut self) -> R<u16> {
        let b = self.bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> R<u32> {
        let b = self.bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn table16(&mut self) -> R<Vec<u16>> {
        let b = self.bytes(2 * 65536)?;
        Ok(b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect())
    }
}

const FLOAT_VARIANTS: [u8; 5] = [0x00, 0xe7, 0xef, 0xf7, 0xff];

impl Config {
    /// Parse the blob written by restore_class._native_tables().
    pub fn parse(blob: &[u8]) -> R<Config> {
        let mut r = Reader { data: blob, at: 0 };
        ensure!(r.bytes(6)? == b"SZRC01");
        let mut table = [0u8; 16];
        table.copy_from_slice(r.bytes(16)?);
        let hierarchy = if r.u8()? == 1 { Some(r.bytes(256)?.to_vec()) } else { None };
        let mut instructions = Vec::with_capacity(256);
        for _ in 0..256 {
            let (present, width, standard) = (r.u8()?, r.u8()?, r.u8()?);
            instructions.push(if present == 1 { Some((width, standard)) } else { None });
        }
        let opt_table = |r: &mut Reader| -> R<Vec<Option<u8>>> {
            let mut out = Vec::with_capacity(256);
            for _ in 0..256 {
                let (present, value) = (r.u8()?, r.u8()?);
                out.push(if present == 1 { Some(value) } else { None });
            }
            Ok(out)
        };
        let branches = opt_table(&mut r)?;
        let switches = opt_table(&mut r)?;
        let wide = r.bytes(256)?.iter().map(|&b| b == 1).collect();
        let ref_tags = r.bytes(256)?.to_vec();
        let terminal = r.bytes(256)?.iter().map(|&b| b == 1).collect();

        let mut transforms: Vec<Option<Vec<Transform>>> = (0..256).map(|_| None).collect();
        for _ in 0..r.u8()? {
            let opcode = r.u8()? as usize;
            let mut list = Vec::with_capacity(256);
            for _ in 0..256 {
                let (standard, extra) = (r.u8()?, r.u8()?);
                let len = r.u16()? as usize;
                list.push(Transform { bytes: r.bytes(len)?.to_vec(), standard, extra });
            }
            transforms[opcode] = Some(list);
        }

        let mut xors: Vec<Option<(usize, Vec<u8>)>> = (0..65536).map(|_| None).collect();
        for _ in 0..r.u16()? {
            let key = r.u16()? as usize;
            let offset = r.u16()? as usize;
            let len = r.u8()? as usize;
            xors[key] = Some((offset, r.bytes(len)?.to_vec()));
        }
        let mut swaps = vec![None; 65536];
        for _ in 0..r.u16()? {
            let key = r.u16()? as usize;
            swaps[key] = Some((r.u16()? as usize, r.u16()? as usize, r.u8()? as usize));
        }
        let mut substitutions: Vec<Option<(usize, usize, Vec<u8>)>> = (0..65536).map(|_| None).collect();
        for _ in 0..r.u16()? {
            let key = r.u16()? as usize;
            let offset = r.u16()? as usize;
            let width = r.u8()? as usize;
            substitutions[key] = Some((offset, width, r.bytes(256)?.to_vec()));
        }

        let mut class_ops: Vec<Option<Vec<u16>>> = (0..256).map(|_| None).collect();
        for _ in 0..r.u8()? {
            let variant = r.u8()? as usize;
            class_ops[variant] = Some(r.table16()?);
        }
        let mut string_ops: Vec<Option<Vec<u16>>> = (0..256).map(|_| None).collect();
        for _ in 0..r.u8()? {
            let variant = r.u8()? as usize;
            string_ops[variant] = Some(r.table16()?);
        }
        let mut float_ops = vec![false; 256];
        for _ in 0..r.u8()? {
            let variant = r.u8()?;
            // Only formulas implemented in float_bits() below may be enabled.
            ensure!(FLOAT_VARIANTS.contains(&variant));
            float_ops[variant as usize] = true;
        }
        let mut pairs: Vec<Option<Pair>> = (0..65536).map(|_| None).collect();
        for _ in 0..r.u16()? {
            let key = r.u16()? as usize;
            let standard = r.u8()?;
            let s0 = r.u8()?;
            let t0 = r.table16()?;
            let s1 = r.u8()?;
            let t1 = r.table16()?;
            pairs[key] = Some(Pair { standard, source: [s0, s1], table: [t0, t1] });
        }
        ensure!(r.u32()? == 0x5a5a5a5a && r.at == blob.len());
        Ok(Config {
            table, hierarchy, instructions, branches, switches, wide, ref_tags, terminal, transforms,
            xors, swaps, substitutions, class_ops, string_ops, float_ops, pairs,
        })
    }
}

fn float_bits(variant: u8, w: u32) -> u32 {
    match variant {
        0x00 => (w ^ 0xd22caf37).wrapping_sub(0x092e6734),
        0xe7 => w.rotate_left(26),
        0xef => w.wrapping_sub(0xbd8bcd8c),
        0xf7 => w.wrapping_sub(0x48af6a12),
        _ => w.wrapping_add(0x2ecc911a) ^ 0x634bfae5, // 0xff
    }
}

fn rot16(w: u16, n: u32) -> u16 {
    w.rotate_left(n)
}

// ---------------------------------------------------------------- stream

struct Stream<'c> {
    raw: Vec<u8>,
    table: &'c [u8; 16],
    cursor: usize,
}

impl<'c> Stream<'c> {
    fn take_into(&mut self, size: usize, out: &mut Vec<u8>) -> R<()> {
        let start = self.cursor;
        let end = start + size;
        ensure!(self.raw.len() >= 2 && end <= self.raw.len() - 2);
        let raw = &self.raw;
        out.reserve(size);
        for i in start..end {
            out.push(raw[i].rotate_left(5) ^ raw[i + 2] ^ self.table[(i + 2 + raw[i + 1] as usize) & 15]);
        }
        self.cursor = end;
        Ok(())
    }
    fn take(&mut self, size: usize) -> R<Vec<u8>> {
        let mut out = Vec::with_capacity(size);
        self.take_into(size, &mut out)?;
        Ok(out)
    }
    fn byte(&mut self) -> R<u8> {
        Ok(self.take(1)?[0])
    }
    fn word(&mut self) -> R<u16> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> R<u32> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn xor(&mut self, start: usize, mask: &[u8]) {
        if start + mask.len() <= self.raw.len() {
            for (i, m) in mask.iter().enumerate() {
                self.raw[start + i] ^= m;
            }
        }
    }
    fn swap(&mut self, start: usize, left: usize, right: usize, width: usize) {
        let (left, right) = (left + start, right + start);
        if right + width <= self.raw.len() {
            let a = self.raw[left..left + width].to_vec();
            let b = self.raw[right..right + width].to_vec();
            self.raw[left..left + width].copy_from_slice(&b);
            self.raw[right..right + width].copy_from_slice(&a);
        }
    }
    fn substitute(&mut self, start: usize, width: usize, table: &[u8]) {
        let end = start + width;
        if end <= self.raw.len() {
            for b in &mut self.raw[start..end] {
                *b = table[*b as usize];
            }
        }
    }
}

// ---------------------------------------------------------------- pool

#[derive(Clone)]
enum Entry {
    Empty,
    Utf8(Vec<u8>),
    Int,
    Float,
    Wide(u8),
    Class(u16),
    Str(u16),
    Pair(u8, u16, u16), // 9, 10, 11, 12
}

impl Entry {
    fn tag(&self) -> u8 {
        match self {
            Entry::Empty => 0,
            Entry::Utf8(_) => 1,
            Entry::Int => 3,
            Entry::Float => 4,
            Entry::Wide(t) => *t,
            Entry::Class(_) => 7,
            Entry::Str(_) => 8,
            Entry::Pair(t, _, _) => *t,
        }
    }
}

struct Pool(Vec<Entry>);

impl Pool {
    fn get(&self, index: usize, tag: u8) -> R<&Entry> {
        ensure!(index > 0 && index < self.0.len() && self.0[index].tag() == tag);
        Ok(&self.0[index])
    }
    fn check(&self, index: usize, tag: u8) -> R<()> {
        self.get(index, tag).map(|_| ())
    }
    fn utf8(&self, index: usize) -> R<&[u8]> {
        match self.get(index, 1)? {
            Entry::Utf8(v) => Ok(v),
            _ => Err(Fail),
        }
    }
    fn class(&self, index: usize) -> R<u16> {
        match self.get(index, 7)? {
            Entry::Class(v) => Ok(*v),
            _ => Err(Fail),
        }
    }
    fn pair(&self, index: usize, tag: u8) -> R<(u16, u16)> {
        match self.get(index, tag)? {
            Entry::Pair(_, a, b) => Ok((*a, *b)),
            _ => Err(Fail),
        }
    }
    fn tag_at(&self, index: usize) -> Option<u8> {
        if index < self.0.len() && index > 0 { Some(self.0[index].tag()) } else { None }
    }
}

const ENTRY_XOR: [u8; 15] = [0x38, 0xf6, 0x7a, 0xbf, 0x29, 0x20, 0x9c, 0xfa, 0x21, 0xbb, 0xd3, 0xd4, 0xae, 0xf9, 0x03];

fn constant_pool(s: &mut Stream, count: usize, cfg: &Config) -> R<(Pool, Vec<u8>)> {
    let mut pool = vec![Entry::Empty];
    let mut encoded = (count as u16).to_be_bytes().to_vec();
    while pool.len() < count {
        let start = s.cursor;
        s.xor(start + 0x179, &ENTRY_XOR);
        let tag = s.byte()?;
        let entry;
        if tag == 0x8d {
            let b = s.take(2)?;
            let word = u16::from_le_bytes([b[0], b[1]]);
            let mut length = ((rot16(word, 1).wrapping_sub(0xaf)) ^ 0x116) as i64;
            if length & 0x200 == 0 {
                length -= 0x400;
            }
            ensure!(length >= 0); // Python would move the cursor backwards
            length ^= (length & 0x4000) << 1;
            encoded.push(1);
            encoded.extend_from_slice(&(length as u16).to_be_bytes());
            let mut value = Vec::with_capacity(length as usize);
            s.take_into(length as usize, &mut value)?;
            encoded.extend_from_slice(&value);
            entry = Entry::Utf8(value);
        } else if tag == 0x89 {
            let value = s.u32()? ^ 0xc098bc84;
            encoded.push(3);
            encoded.extend_from_slice(&value.to_be_bytes());
            entry = Entry::Int;
        } else {
            let variant = s.byte()?;
            let key = (tag as usize) << 8 | variant as usize;
            if let Some((offset, mask)) = &cfg.xors[key] {
                s.xor(start + offset, mask);
            }
            if let Some((left, right, width)) = cfg.swaps[key] {
                s.swap(start, left, right, width);
            }
            if let Some((offset, width, table)) = &cfg.substitutions[key] {
                s.substitute(start + offset, *width, table);
            }
            if tag == 0x99 && cfg.class_ops[variant as usize].is_some() {
                let value = cfg.class_ops[variant as usize].as_ref().unwrap()[s.word()? as usize];
                encoded.push(7);
                encoded.extend_from_slice(&value.to_be_bytes());
                entry = Entry::Class(value);
            } else if tag == 0xad && cfg.string_ops[variant as usize].is_some() {
                let value = cfg.string_ops[variant as usize].as_ref().unwrap()[s.word()? as usize];
                ensure!(value > 0 && (value as usize) < count);
                encoded.push(8);
                encoded.extend_from_slice(&value.to_be_bytes());
                entry = Entry::Str(value);
            } else if tag == 0x81 && cfg.float_ops[variant as usize] {
                let value = float_bits(variant, s.u32()?);
                encoded.push(4);
                encoded.extend_from_slice(&value.to_be_bytes());
                entry = Entry::Float;
            } else if tag == 0x71 || tag == 0x85 {
                let standard = if tag == 0x71 { 6 } else { 5 };
                let payload = s.take(8)?;
                ensure!(pool.len() + 1 < count);
                encoded.push(standard);
                encoded.extend_from_slice(&payload);
                entry = Entry::Wide(standard);
            } else if let Some(pair) = &cfg.pairs[key] {
                let words = [s.word()?, s.word()?];
                let v0 = pair.table[0][words[pair.source[0] as usize] as usize];
                let v1 = pair.table[1][words[pair.source[1] as usize] as usize];
                encoded.push(pair.standard);
                encoded.extend_from_slice(&v0.to_be_bytes());
                encoded.extend_from_slice(&v1.to_be_bytes());
                entry = Entry::Pair(pair.standard, v0, v1);
            } else {
                return Err(Fail);
            }
        }
        let wide = matches!(entry, Entry::Wide(_));
        pool.push(entry);
        if wide {
            pool.push(Entry::Empty);
        }
    }
    let pool = Pool(pool);
    for entry in &pool.0[1..] {
        match entry {
            Entry::Class(v) | Entry::Str(v) => pool.check(*v as usize, 1)?,
            Entry::Pair(12, a, b) => {
                pool.check(*a as usize, 1)?;
                pool.check(*b as usize, 1)?;
            }
            Entry::Pair(_, a, b) => {
                pool.check(*a as usize, 7)?;
                pool.check(*b as usize, 12)?;
            }
            _ => {}
        }
    }
    Ok((pool, encoded))
}

// ---------------------------------------------------------------- code

/// Python's `positions` dict: archive offset -> translated offset (-1: absent).
struct Positions(Vec<i64>);

impl Positions {
    fn get(&self, offset: i64) -> Option<i64> {
        if offset < 0 || offset as usize >= self.0.len() {
            return None;
        }
        let v = self.0[offset as usize];
        if v < 0 { None } else { Some(v) }
    }
}

fn be_int(bytes: &[u8]) -> usize {
    bytes.iter().fold(0usize, |acc, &b| acc << 8 | b as usize)
}

fn i32_at(code: &[u8], at: usize) -> R<i32> {
    ensure!(at + 4 <= code.len());
    Ok(i32::from_be_bytes([code[at], code[at + 1], code[at + 2], code[at + 3]]))
}

fn interface_argument_slots(pool: &Pool, index: usize) -> R<u8> {
    let (_, nat) = pool.pair(index, 11)?;
    let (_, descriptor) = pool.pair(nat as usize, 12)?;
    let descriptor = pool.utf8(descriptor as usize)?;
    let close = descriptor.iter().position(|&b| b == b')');
    ensure!(close.is_some());
    let parameters = &descriptor[..close.unwrap()];
    ensure!(parameters.first() == Some(&b'('));
    let mut count = 1usize;
    let mut cursor = 1usize;
    while cursor < parameters.len() {
        let start = cursor;
        while cursor < parameters.len() && parameters[cursor] == b'[' {
            cursor += 1;
        }
        ensure!(cursor != parameters.len());
        let kind = parameters[cursor];
        cursor += 1;
        if kind == b'L' {
            let end = parameters[cursor..].iter().position(|&b| b == b';').map(|p| p + cursor);
            ensure!(matches!(end, Some(e) if e > cursor));
            cursor = end.unwrap() + 1;
        } else {
            ensure!(b"BCDFIJSZ".contains(&kind));
        }
        count += if cursor == start + 1 && (kind == b'J' || kind == b'D') { 2 } else { 1 };
    }
    ensure!(count <= 255);
    Ok(count as u8)
}

struct Branch {
    start: usize,
    target: i64,
    patch: usize,
    width: usize,
}

fn translate_switch(code: &[u8], cursor: usize, result: &mut Vec<u8>, branches: &mut Vec<Branch>, standard: u8)
                    -> R<usize> {
    let mut start = (cursor + 4) & !3;
    let default = i32_at(code, start)?;
    let first = i32_at(code, start + 4)?;
    result.push(standard);
    while result.len() % 4 != 0 {
        result.push(0);
    }
    branches.push(Branch { start: cursor, target: cursor as i64 + default as i64, patch: result.len(), width: 4 });
    result.extend_from_slice(&[0; 4]);
    if standard == 0xaa {
        let last = i32_at(code, start + 8)?;
        let count = last as i64 - first as i64 + 1;
        start += 12;
        ensure!(count > 0 && count <= (code.len() as i64 - start as i64).div_euclid(4));
        result.extend_from_slice(&first.to_be_bytes());
        result.extend_from_slice(&last.to_be_bytes());
        for index in 0..count as usize {
            let offset = i32_at(code, start + index * 4)?;
            branches.push(Branch { start: cursor, target: cursor as i64 + offset as i64, patch: result.len(), width: 4 });
            result.extend_from_slice(&[0; 4]);
        }
        return Ok(start + count as usize * 4);
    }
    let count = first as i64;
    start += 8;
    ensure!(count >= 0 && count <= (code.len() as i64 - start as i64).div_euclid(8));
    let mut pairs = Vec::with_capacity(count as usize);
    for index in 0..count as usize {
        pairs.push((i32_at(code, start + index * 8)?, i32_at(code, start + index * 8 + 4)?));
    }
    pairs.sort();
    let keys: HashSet<i32> = pairs.iter().map(|p| p.0).collect();
    ensure!(keys.len() == count as usize);
    result.extend_from_slice(&(count as i32).to_be_bytes());
    for (key, offset) in pairs {
        result.extend_from_slice(&key.to_be_bytes());
        branches.push(Branch { start: cursor, target: cursor as i64 + offset as i64, patch: result.len(), width: 4 });
        result.extend_from_slice(&[0; 4]);
    }
    Ok(start + count as usize * 8)
}

fn translate_code(code: &[u8], pool: &Pool, cfg: &Config) -> R<(Vec<u8>, Positions, u16)> {
    let mut result: Vec<u8> = Vec::with_capacity(code.len() * 2);
    let mut positions = Positions(vec![-1; code.len() + 1]);
    let mut branches: Vec<Branch> = Vec::new();
    let mut extra_stack = 0u16;
    let mut cursor = 0usize;
    let mut standard = 0u8;
    while cursor < code.len() {
        let opcode = code[cursor];
        if let Some(list) = &cfg.transforms[opcode as usize] {
            ensure!(cursor + 2 <= code.len());
            positions.0[cursor] = result.len() as i64;
            let t = &list[code[cursor + 1] as usize];
            result.extend_from_slice(&t.bytes);
            extra_stack = extra_stack.max(t.extra as u16);
            standard = t.standard;
            cursor += 2;
            continue;
        }
        if opcode == 0x23 {
            ensure!(cursor + 1 < code.len());
            let operation = code[cursor + 1];
            ensure!(cfg.wide[operation as usize]);
            let end = cursor + if operation == 0x8a { 6 } else { 4 };
            ensure!(end <= code.len());
            let instruction = cfg.instructions[operation as usize];
            ensure!(instruction.is_some());
            standard = instruction.unwrap().1;
            positions.0[cursor] = result.len() as i64;
            result.push(0xc4);
            result.push(standard);
            result.extend_from_slice(&code[cursor + 2..end]);
            cursor = end;
            continue;
        }
        if let Some(switch) = cfg.switches[opcode as usize] {
            standard = switch;
            positions.0[cursor] = result.len() as i64;
            cursor = translate_switch(code, cursor, &mut result, &mut branches, switch)?;
            continue;
        }
        if let Some(branch) = cfg.branches[opcode as usize] {
            standard = branch;
            let width = if branch == 0xc8 { 4 } else { 2 };
            let end = cursor + 1 + width;
            ensure!(end <= code.len());
            let displacement = if width == 2 {
                i16::from_be_bytes([code[cursor + 1], code[cursor + 2]]) as i64
            } else {
                i32_at(code, cursor + 1)? as i64
            };
            positions.0[cursor] = result.len() as i64;
            branches.push(Branch { start: cursor, target: cursor as i64 + displacement, patch: result.len() + 1, width });
            result.push(branch);
            result.extend(std::iter::repeat(0).take(width));
            cursor = end;
            continue;
        }
        let instruction = cfg.instructions[opcode as usize];
        ensure!(instruction.is_some());
        let (width, std_op) = instruction.unwrap();
        standard = std_op;
        let width = width as usize;
        let end = cursor + width;
        ensure!(end <= code.len());
        positions.0[cursor] = result.len() as i64;
        result.push(standard);
        if standard == 0x12 || standard == 0x13 || standard == 0x14 {
            let operand = &code[cursor + 1..end];
            let index = be_int(operand);
            let tag = pool.tag_at(index);
            let ok = match tag {
                Some(t) if standard == 0x14 => t == 5 || t == 6,
                Some(t) => t == 3 || t == 4 || t == 7 || t == 8,
                None => false,
            };
            ensure!(ok);
            result.extend_from_slice(operand);
        } else if cfg.ref_tags[standard as usize] != 0 {
            let operand = &code[cursor + 1..(cursor + 3).min(code.len())];
            let index = be_int(operand);
            if standard == 0xb9 {
                result.extend_from_slice(operand);
                let slots = interface_argument_slots(pool, index)?;
                result.push(slots);
                result.push(0);
            } else if (standard == 0xb7 || standard == 0xb8) && pool.tag_at(index) == Some(11) {
                result.extend_from_slice(operand);
            } else {
                pool.check(index, cfg.ref_tags[standard as usize])?;
                result.extend_from_slice(operand);
            }
        } else if standard == 0xc5 {
            ensure!(cursor + 3 < code.len());
            let index = be_int(&code[cursor + 1..cursor + 3]);
            pool.check(index, 7)?;
            ensure!(code[cursor + 3] != 0);
            result.extend_from_slice(&code[cursor + 1..end]);
        } else if standard == 0x11 || standard == 0x84 || width == 2 {
            result.extend_from_slice(&code[cursor + 1..end]);
        }
        cursor = end;
    }
    ensure!(!result.is_empty() && cfg.terminal[standard as usize]);
    // Branch targets may not be the code end: Python adds that position afterwards.
    for b in &branches {
        ensure!(b.target >= 0 && (b.target as usize) < code.len());
        let target = positions.get(b.target);
        ensure!(target.is_some());
        let displacement = target.unwrap() - positions.0[b.start];
        let limit = 1i64 << (8 * b.width - 1);
        ensure!(-limit <= displacement && displacement < limit);
        if b.width == 2 {
            result[b.patch..b.patch + 2].copy_from_slice(&(displacement as i16).to_be_bytes());
        } else {
            result[b.patch..b.patch + 4].copy_from_slice(&(displacement as i32).to_be_bytes());
        }
    }
    positions.0[code.len()] = result.len() as i64;
    Ok((result, positions, extra_stack))
}

fn attribute(out: &mut Vec<u8>, index: u16, payload: &[u8]) {
    out.extend_from_slice(&index.to_be_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
}

fn u16_at(data: &[u8], at: usize) -> R<u16> {
    ensure!(at + 2 <= data.len());
    Ok(u16::from_be_bytes([data[at], data[at + 1]]))
}

const TYPE_ANNOTATIONS: [&[u8]; 2] = [b"RuntimeVisibleTypeAnnotations", b"RuntimeInvisibleTypeAnnotations"];
const ANNOTATIONS: [&[u8]; 7] = [
    b"RuntimeVisibleAnnotations", b"RuntimeInvisibleAnnotations", b"RuntimeVisibleParameterAnnotations",
    b"RuntimeInvisibleParameterAnnotations", b"AnnotationDefault", b"RuntimeVisibleTypeAnnotations",
    b"RuntimeInvisibleTypeAnnotations",
];

struct Annotations<'p> {
    pool: &'p Pool,
    data: Vec<u8>,
    cursor: usize,
    positions: Option<&'p Positions>,
    code_end: i64,
}

impl<'p> Annotations<'p> {
    fn word(&mut self) -> R<u16> {
        let v = u16_at(&self.data, self.cursor)?;
        self.cursor += 2;
        Ok(v)
    }
    fn byte(&mut self) -> R<u8> {
        ensure!(self.cursor < self.data.len());
        let v = self.data[self.cursor];
        self.cursor += 1;
        Ok(v)
    }
    fn value(&mut self, depth: u32) -> R<()> {
        ensure!(depth <= 64);
        let tag = self.byte()?;
        let scalar = match tag {
            b'B' | b'C' | b'I' | b'S' | b'Z' => Some(3),
            b'F' => Some(4),
            b'J' => Some(5),
            b'D' => Some(6),
            b's' | b'c' | b'e' => Some(1),
            _ => None,
        };
        if let Some(kind) = scalar {
            let index = self.word()? as usize;
            self.pool.check(index, kind)?;
            if tag == b'e' {
                let index = self.word()? as usize;
                self.pool.check(index, 1)?;
            }
        } else if tag == b'@' {
            self.annotation(depth + 1)?;
        } else if tag == b'[' {
            for _ in 0..self.word()? {
                self.value(depth + 1)?;
            }
        } else {
            return Err(Fail);
        }
        Ok(())
    }
    fn annotation(&mut self, depth: u32) -> R<()> {
        let index = self.word()? as usize;
        self.pool.check(index, 1)?;
        for _ in 0..self.word()? {
            let index = self.word()? as usize;
            self.pool.check(index, 1)?;
            self.value(depth)?;
        }
        Ok(())
    }
    fn put(&mut self, value: i64) {
        let at = self.cursor - 2;
        self.data[at..at + 2].copy_from_slice(&(value as u16).to_be_bytes());
    }
    fn relocate_offset(&mut self) -> R<i64> {
        let offset = self.word()? as i64;
        let positions = self.positions.ok_or(Fail)?;
        let translated = positions.get(offset);
        ensure!(translated.is_some() && offset != self.code_end);
        self.put(translated.unwrap());
        Ok(offset)
    }
    fn type_target(&mut self) -> R<()> {
        let target = self.byte()?;
        if target == 0x40 || target == 0x41 {
            for _ in 0..self.word()? {
                let start = self.relocate_offset()?;
                let end = start + self.word()? as i64;
                let positions = self.positions.ok_or(Fail)?;
                let (s, e) = (positions.get(start), positions.get(end));
                ensure!(e.is_some() && s.is_some());
                self.put(e.unwrap() - s.unwrap());
                self.word()?;
            }
        } else if (0x43..=0x46).contains(&target) {
            self.relocate_offset()?;
        } else if (0x47..=0x4b).contains(&target) {
            self.relocate_offset()?;
            self.byte()?;
        } else if target == 0x42 && self.positions.is_some() {
            self.word()?;
        } else if self.positions.is_none() {
            if target == 0x00 || target == 0x01 || target == 0x16 {
                self.byte()?;
            } else if target == 0x10 || target == 0x11 || target == 0x12 || target == 0x17 {
                self.word()?;
            } else if !(0x13..=0x15).contains(&target) {
                return Err(Fail);
            }
        } else {
            return Err(Fail);
        }
        for _ in 0..self.byte()? {
            self.byte()?;
            self.byte()?;
        }
        Ok(())
    }
}

/// annotation_attribute(): Ok(None) when `name` is not an annotation attribute,
/// otherwise the payload (relocated for type annotations inside Code).
fn annotation_attribute(pool: &Pool, name: &[u8], payload: &[u8], positions: Option<&Positions>, code_end: i64)
                        -> R<Option<Vec<u8>>> {
    if !ANNOTATIONS.contains(&name) {
        return Ok(None);
    }
    let mut a = Annotations { pool, data: payload.to_vec(), cursor: 0, positions, code_end };
    if name == b"AnnotationDefault" {
        a.value(0)?;
    } else if TYPE_ANNOTATIONS.contains(&name) {
        for _ in 0..a.word()? {
            a.type_target()?;
            a.annotation(0)?;
        }
    } else {
        let groups = if name.windows(20).any(|w| w == b"ParameterAnnotations") { a.byte()? as usize } else { 1 };
        for _ in 0..groups {
            for _ in 0..a.word()? {
                a.annotation(0)?;
            }
        }
    }
    ensure!(a.cursor == a.data.len());
    Ok(Some(a.data))
}

fn relocate_stack_map(data: &[u8], positions: &Positions, code_end: i64, pool: &Pool) -> R<Vec<u8>> {
    let count = u16_at(data, 0)?;
    let mut out = data[..2].to_vec();
    let mut cursor = 2usize;
    let mut previous: i64 = -1;
    let mut translated_previous: i64 = -1;
    let relocated = |offset: i64| -> R<i64> {
        ensure!(offset != code_end);
        positions.get(offset).ok_or(Fail)
    };
    // types(): append `size` verification types from data at cursor to `extra`.
    fn types(data: &[u8], cursor: &mut usize, size: usize, extra: &mut Vec<u8>, pool: &Pool,
             relocated: &dyn Fn(i64) -> R<i64>) -> R<()> {
        for _ in 0..size {
            ensure!(*cursor < data.len());
            let tag = data[*cursor];
            *cursor += 1;
            ensure!(tag <= 8);
            extra.push(tag);
            if tag == 7 {
                let index = u16_at(data, *cursor)?;
                *cursor += 2;
                pool.check(index as usize, 7)?;
                extra.extend_from_slice(&index.to_be_bytes());
            } else if tag == 8 {
                let offset = u16_at(data, *cursor)? as i64;
                *cursor += 2;
                extra.extend_from_slice(&(relocated(offset)? as u16).to_be_bytes());
            }
        }
        Ok(())
    }
    for _ in 0..count {
        ensure!(cursor < data.len());
        let frame_type = data[cursor];
        cursor += 1;
        let mut extra = Vec::new();
        let delta: i64;
        if frame_type < 64 {
            delta = frame_type as i64;
        } else if frame_type < 128 {
            delta = frame_type as i64 - 64;
            types(data, &mut cursor, 1, &mut extra, pool, &relocated)?;
        } else if frame_type == 247 {
            delta = u16_at(data, cursor)? as i64;
            cursor += 2;
            types(data, &mut cursor, 1, &mut extra, pool, &relocated)?;
        } else if (248..=251).contains(&frame_type) {
            delta = u16_at(data, cursor)? as i64;
            cursor += 2;
        } else if (252..=254).contains(&frame_type) {
            delta = u16_at(data, cursor)? as i64;
            cursor += 2;
            types(data, &mut cursor, frame_type as usize - 251, &mut extra, pool, &relocated)?;
        } else if frame_type == 255 {
            delta = u16_at(data, cursor)? as i64;
            cursor += 2;
            let locals = u16_at(data, cursor)?;
            cursor += 2;
            extra.extend_from_slice(&locals.to_be_bytes());
            types(data, &mut cursor, locals as usize, &mut extra, pool, &relocated)?;
            let stack = u16_at(data, cursor)?;
            cursor += 2;
            extra.extend_from_slice(&stack.to_be_bytes());
            types(data, &mut cursor, stack as usize, &mut extra, pool, &relocated)?;
        } else {
            return Err(Fail);
        }
        previous += delta + 1;
        let translated = relocated(previous)?;
        let delta = translated - translated_previous - 1;
        ensure!((0..=0xffff).contains(&delta));
        translated_previous = translated;
        if frame_type < 64 {
            if delta < 64 { out.push(delta as u8) } else { out.push(251); out.extend_from_slice(&(delta as u16).to_be_bytes()) }
        } else if frame_type < 128 {
            if delta < 64 { out.push(64 + delta as u8) } else { out.push(247); out.extend_from_slice(&(delta as u16).to_be_bytes()) }
        } else {
            out.push(frame_type);
            out.extend_from_slice(&(delta as u16).to_be_bytes());
        }
        out.extend_from_slice(&extra);
    }
    ensure!(cursor == data.len());
    Ok(out)
}

fn code_attribute(payload: &[u8], pool: &Pool, cfg: &Config) -> R<Vec<u8>> {
    ensure!(payload.len() >= 8);
    let word = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
    let locals_word = u16::from_be_bytes([payload[4], payload[5]]);
    let size = (word.wrapping_sub(0x1ef317f9) ^ 0xcd574c03) as usize;
    let end = 8 + size;
    ensure!(end + 4 <= payload.len());
    let (code, positions, extra_stack) = translate_code(&payload[8..end], pool, cfg)?;
    ensure!(code.len() <= 65535);
    let code_end = size as i64;
    let exceptions = u16_at(payload, end)?;
    let mut cursor = end + 2;
    let mut handlers = exceptions.to_be_bytes().to_vec();
    for _ in 0..exceptions {
        let start = u16_at(payload, cursor)? as i64;
        let stop = u16_at(payload, cursor + 2)? as i64;
        let handler = u16_at(payload, cursor + 4)? as i64;
        let catch = u16_at(payload, cursor + 6)?;
        cursor += 8;
        let (ps, pe, ph) = (positions.get(start), positions.get(stop), positions.get(handler));
        ensure!(ps.is_some() && pe.is_some() && ph.is_some() && start < stop && handler < code_end);
        if catch != 0 {
            pool.check(catch as usize, 7)?;
        }
        for v in [ps.unwrap() as u16, pe.unwrap() as u16, ph.unwrap() as u16, catch] {
            handlers.extend_from_slice(&v.to_be_bytes());
        }
    }
    let mut count = u16_at(payload, cursor)?;
    cursor += 2;
    let mut nested = Vec::new();
    for _ in 0..count {
        let index = u16_at(payload, cursor)?;
        ensure!(cursor + 6 <= payload.len());
        let length = u32::from_be_bytes([payload[cursor + 2], payload[cursor + 3], payload[cursor + 4],
                                         payload[cursor + 5]]) as usize;
        cursor += 6;
        ensure!(length <= payload.len() - cursor);
        let data = &payload[cursor..cursor + length];
        cursor += length;
        let name = pool.utf8(index as usize)?;
        if name == b"StackMapTable" {
            attribute(&mut nested, index, &relocate_stack_map(data, &positions, code_end, pool)?);
            continue;
        }
        if name == b"StackMap" {
            count -= 1;
            continue;
        }
        if name == b"LocalVariableTable" || name == b"LocalVariableTypeTable" {
            let variables = u16_at(data, 0)? as usize;
            ensure!(data.len() == 2 + 10 * variables);
            let mut relocated = data[..2].to_vec();
            for offset in (2..data.len()).step_by(10) {
                let start = u16_at(data, offset)? as i64;
                let width = u16_at(data, offset + 2)? as i64;
                let variable = u16_at(data, offset + 4)?;
                let descriptor = u16_at(data, offset + 6)?;
                let slot = u16_at(data, offset + 8)?;
                let stop = start + width;
                let (ps, pe) = (positions.get(start), positions.get(stop));
                ensure!(ps.is_some() && pe.is_some() && start != code_end);
                pool.check(variable as usize, 1)?;
                pool.check(descriptor as usize, 1)?;
                for v in [ps.unwrap() as u16, (pe.unwrap() - ps.unwrap()) as u16, variable, descriptor, slot] {
                    relocated.extend_from_slice(&v.to_be_bytes());
                }
            }
            attribute(&mut nested, index, &relocated);
            continue;
        }
        if TYPE_ANNOTATIONS.contains(&name) {
            let relocated = annotation_attribute(pool, name, data, Some(&positions), code_end)?.ok_or(Fail)?;
            attribute(&mut nested, index, &relocated);
            continue;
        }
        ensure!(name == b"LineNumberTable" && data.len() >= 2);
        let lines = u16_at(data, 0)? as usize;
        ensure!(data.len() == 2 + 4 * lines);
        let mut relocated = data[..2].to_vec();
        let (mut high, mut previous) = (0i64, 0i64);
        for offset in (2..data.len()).step_by(4) {
            let mut pc = u16_at(data, offset)? as i64;
            let line = u16_at(data, offset + 2)?;
            if pc < previous && code_end > 0xffff {
                high += 0x10000;
            }
            previous = pc;
            pc += high;
            let p = positions.get(pc);
            ensure!(p.is_some() && pc != code_end);
            relocated.extend_from_slice(&(p.unwrap() as u16).to_be_bytes());
            relocated.extend_from_slice(&line.to_be_bytes());
        }
        attribute(&mut nested, index, &relocated);
    }
    ensure!(cursor == payload.len());
    let stack = u16::from_le_bytes([payload[6], payload[7]]);
    ensure!(stack & 0x3f == 0);
    let mut out = Vec::with_capacity(12 + code.len() + handlers.len() + nested.len());
    out.extend_from_slice(&((stack >> 6) + extra_stack).to_be_bytes());
    out.extend_from_slice(&(locals_word ^ 0xe844).to_be_bytes());
    out.extend_from_slice(&(code.len() as u32).to_be_bytes());
    out.extend_from_slice(&code);
    out.extend_from_slice(&handlers);
    out.extend_from_slice(&count.to_be_bytes());
    out.extend_from_slice(&nested);
    Ok(out)
}

// ---------------------------------------------------------------- members

fn field_attributes(s: &mut Stream, pool: &Pool, count: u16, descriptor: usize, out: &mut Vec<u8>) -> R<()> {
    let mut seen: HashSet<Vec<u8>> = HashSet::new();
    let descriptor = pool.utf8(descriptor)?.to_vec();
    for _ in 0..count {
        let word = s.u32()?;
        let length = (word.rotate_left(17) ^ 0xe61cc884).wrapping_add(0xee274c56) as usize;
        let index = s.word()?.wrapping_sub(0xb342);
        let name = pool.utf8(index as usize)?;
        ensure!(seen.insert(name.to_vec()));
        let payload = s.take(length)?;
        if name == b"Signature" && length == 2 {
            pool.check(be_int(&payload), 1)?;
        } else if name == b"ConstantValue" && length == 2 {
            let tag = match descriptor.as_slice() {
                b"F" => 4,
                b"J" => 5,
                b"D" => 6,
                b"Ljava/lang/String;" => 8,
                b"B" | b"C" | b"I" | b"S" | b"Z" => 3,
                _ => return Err(Fail),
            };
            pool.check(be_int(&payload), tag)?;
        } else if (name == b"Deprecated" || name == b"Synthetic") && length == 0 {
        } else if annotation_attribute(pool, name, &payload, None, 0)?.is_none() {
            return Err(Fail);
        }
        attribute(out, index, &payload);
    }
    Ok(())
}

fn method_table(s: &mut Stream, pool: &Pool, cfg: &Config) -> R<Vec<u8>> {
    let count = s.word()? ^ 0x5564;
    let mut result = count.to_be_bytes().to_vec();
    let mut seen = HashSet::new();
    for _ in 0..count {
        let header = s.take(8)?;
        let cursor = s.cursor;
        s.xor(cursor + 2 + 0x57, &[0x55, 0x54, 0xbb]);
        let attributes = u16::from_be_bytes([header[0], header[1]]) ^ 0x8c36;
        let descriptor = u16::from_be_bytes([header[2], header[3]]).wrapping_sub(0x9a3a);
        let flags = u16::from_be_bytes([header[4], header[5]]).wrapping_add(0x9054) ^ 0x9569;
        let name = u16::from_be_bytes([header[6], header[7]]) ^ 0x7456;
        pool.check(name as usize, 1)?;
        pool.check(descriptor as usize, 1)?;
        ensure!(seen.insert((name, descriptor)));
        for v in [flags, name, descriptor, attributes] {
            result.extend_from_slice(&v.to_be_bytes());
        }
        let mut seen_attributes: HashSet<Vec<u8>> = HashSet::new();
        for _ in 0..attributes {
            let index = s.word()?.wrapping_sub(0x38a0);
            let attribute_name = pool.utf8(index as usize)?;
            ensure!(seen_attributes.insert(attribute_name.to_vec()));
            let length = s.u32()?.rotate_left(1) as usize;
            let mut payload = s.take(length)?;
            if attribute_name == b"Code" && flags & 0x0500 == 0 {
                payload = code_attribute(&payload, pool, cfg)?;
            } else if attribute_name == b"Signature" && length == 2 {
                pool.check(be_int(&payload), 1)?;
            } else if (attribute_name == b"Deprecated" || attribute_name == b"Synthetic") && length == 0 {
            } else if attribute_name == b"MethodParameters" && length > 0 && length == 1 + 4 * payload[0] as usize {
                for offset in (1..length).step_by(4) {
                    let parameter = u16_at(&payload, offset)?;
                    u16_at(&payload, offset + 2)?;
                    if parameter != 0 {
                        pool.check(parameter as usize, 1)?;
                    }
                }
            } else if attribute_name == b"Exceptions" && length >= 2 {
                let exceptions = u16_at(&payload, 0)? as usize;
                ensure!(length == 2 + 2 * exceptions);
                for offset in (2..length).step_by(2) {
                    pool.check(u16_at(&payload, offset)? as usize, 7)?;
                }
            } else if annotation_attribute(pool, attribute_name, &payload, None, 0)?.is_none() {
                return Err(Fail);
            }
            attribute(&mut result, index, &payload);
        }
        ensure!(flags & 0x0500 != 0 || seen_attributes.contains(b"Code".as_slice()));
    }
    Ok(result)
}

fn class_attributes(s: &mut Stream, pool: &Pool) -> R<Vec<u8>> {
    let count = rot16(s.word()?, 5);
    let mut result = count.to_be_bytes().to_vec();
    for _ in 0..count {
        let length = (s.u32()?.rotate_left(2) ^ 0x452454ed).wrapping_add(0xce84c590) as usize;
        let index = rot16(s.word()?, 12).wrapping_add(0xcb5c);
        let name = pool.utf8(index as usize)?;
        let data = s.take(length)?;
        if (name == b"SourceFile" || name == b"Signature") && length == 2 {
            pool.check(be_int(&data), 1)?;
        } else if (name == b"Deprecated" || name == b"Synthetic") && length == 0 {
        } else if name == b"SourceDebugExtension" {
        } else if name == b"EnclosingMethod" && length == 4 {
            pool.check(u16_at(&data, 0)? as usize, 7)?;
            let method = u16_at(&data, 2)?;
            if method != 0 {
                pool.check(method as usize, 12)?;
            }
        } else if name == b"InnerClasses" && length >= 2 && (length - 2) % 8 == 0 {
            let inner_count = u16_at(&data, 0)? as usize;
            ensure!(length == 2 + 8 * inner_count);
            for offset in (2..length).step_by(8) {
                pool.check(u16_at(&data, offset)? as usize, 7)?;
                let outer = u16_at(&data, offset + 2)?;
                let simple = u16_at(&data, offset + 4)?;
                if outer != 0 {
                    pool.check(outer as usize, 7)?;
                }
                if simple != 0 {
                    pool.check(simple as usize, 1)?;
                }
            }
        } else if annotation_attribute(pool, name, &data, None, 0)?.is_none() {
            return Err(Fail);
        }
        attribute(&mut result, index, &data);
    }
    Ok(result)
}

// ---------------------------------------------------------------- class

/// Returns (name bytes, class file). The caller checks the name (UTF-8, form, and
/// md5(name + salt) == entry) and falls back to Python when it fails.
pub fn restore(stream: &[u8], count: usize, major: u16, minor: u16, cfg: &Config) -> R<(Vec<u8>, Vec<u8>)> {
    let mut s = Stream { raw: stream.to_vec(), table: &cfg.table, cursor: 8 };
    let (pool, encoded_pool) = constant_pool(&mut s, count, cfg)?;

    // _class_layout
    let header = s.take(8)?;
    let flags = u16::from_be_bytes([header[0], header[1]]);
    let interface_word = u16::from_be_bytes([header[2], header[3]]);
    let this_word = u16::from_be_bytes([header[4], header[5]]);
    let super_word = u16::from_be_bytes([header[6], header[7]]);
    if let Some(table) = &cfg.hierarchy {
        let cursor = s.cursor;
        s.substitute(cursor + 0x111, 7, table);
    }
    ensure!(this_word == 0x682d && interface_word & 0xff == 0x50 && (0xc350..=0xff50).contains(&interface_word));
    let name = pool.utf8(pool.class(2)? as usize)?.to_vec();
    let super_index = if name == b"java/lang/Object" {
        0
    } else {
        let index = super_word.wrapping_sub(0x34e);
        pool.check(index as usize, 7)?;
        index
    };
    let interface_count = (interface_word - 0xc350) >> 8;
    let mut hierarchy = Vec::new();
    for v in [rot16(flags, 13), 2, super_index, interface_count] {
        hierarchy.extend_from_slice(&v.to_be_bytes());
    }
    for _ in 0..interface_count {
        let index = s.word()?.wrapping_sub(0xaa26);
        pool.check(index as usize, 7)?;
        hierarchy.extend_from_slice(&index.to_be_bytes());
    }
    let field_count = s.word()? ^ 0x1c7a;
    let mut fields = field_count.to_be_bytes().to_vec();
    let mut seen_fields = HashSet::new();
    for _ in 0..field_count {
        let words = s.take(6)?;
        let cursor = s.cursor;
        s.swap(cursor + 2, 0x1b, 0x36f, 14);
        let access = s.word()?;
        let attrs = rot16(u16::from_be_bytes([words[0], words[1]]) ^ 0x9d7b, 14).wrapping_sub(0x93f6);
        let desc = u16::from_be_bytes([words[2], words[3]]).wrapping_sub(0xc7d5);
        let field_name = rot16(u16::from_be_bytes([words[4], words[5]]), 4);
        pool.check(desc as usize, 1)?;
        pool.check(field_name as usize, 1)?;
        ensure!(seen_fields.insert((field_name, desc)));
        let flags = (access ^ 0x3e98).wrapping_sub(0x2b4c) & 0x50df;
        for v in [flags, field_name, desc, attrs] {
            fields.extend_from_slice(&v.to_be_bytes());
        }
        field_attributes(&mut s, &pool, attrs, desc as usize, &mut fields)?;
    }

    let methods = method_table(&mut s, &pool, cfg)?;
    let attributes = class_attributes(&mut s, &pool)?;
    ensure!(s.raw.len() >= 2 + s.cursor);
    let tail = s.take(s.raw.len() - 2 - s.cursor)?;
    ensure!(tail.len() <= 16 && tail.iter().all(|&b| b == 0));

    let mut out = Vec::with_capacity(16 + encoded_pool.len() + hierarchy.len() + fields.len() + methods.len()
                                     + attributes.len());
    out.extend_from_slice(&0xcafebabeu32.to_be_bytes());
    out.extend_from_slice(&minor.to_be_bytes());
    out.extend_from_slice(&major.to_be_bytes());
    out.extend_from_slice(&encoded_pool);
    out.extend_from_slice(&hierarchy);
    out.extend_from_slice(&fields);
    out.extend_from_slice(&methods);
    out.extend_from_slice(&attributes);
    Ok((name, out))
}
