//! Functions of `jvm.dll` that decode members the protector keeps encoded.
//!
//! - Name and descriptor of a method: among the calls a `Method` virtual method
//!   (`print_value_on`) makes with RCX = the `Method*`. One decodes to method
//!   names in `Symbol` order (`HotSpot` sorts methods by name), the other to
//!   method descriptors.
//! - Code size: no virtual method calls it in a product build. All decoders are
//!   copies of one template that loads the same two key constants, so it is the
//!   copy of the name decoder that gives 0 for exactly the methods without code.

use sz_emulator::Emulator;

use super::Discovery;
use super::pool::Pool;
use crate::{Error, Result, names};

/// Bytes at the start of the name decoder searched for its key constants.
const PROLOGUE: usize = 0x60;

/// A key constant is at most this far into its function.
const KEY_DEPTH: usize = 0x80;

/// Functions start 16-byte aligned, after `int3` padding or the `ret` of the one before.
const FUNCTION_ALIGN: usize = 16;
const INT3: u8 = 0xcc;
const RET: u8 = 0xc3;

/// `mov ecx, imm32` and `mov edx, imm32`.
const MOV_ECX: u8 = 0xb9;
const MOV_EDX: u8 = 0xba;

/// The name and descriptor decoders and what they give for each method of the measured class.
pub(super) struct Decoders {
    pub name: u64,
    pub signature: u64,
    pub names: Vec<String>,
    pub signatures: Vec<String>,
}

impl Discovery<'_> {
    /// The name and descriptor decoders (see the module).
    pub(super) fn decoders(&self, pool: &Pool, methods: &[u64]) -> Result<Decoders> {
        let first = methods[0];
        let virtuals = self.virtual_methods(first);

        for &entry in &virtuals {
            let mut targets = Vec::new();
            for call in self.emulator.trace_calls(entry, first) {
                if call.rcx == first
                    && self.code.contains(&call.target)
                    && !virtuals.contains(&call.target)
                    && !targets.contains(&call.target)
                {
                    targets.push(call.target);
                }
            }
            if targets.len() < 2 {
                continue;
            }

            let mut name = None;
            let mut signature = None;
            for target in targets {
                let Some((indexes, texts)) = self.decode_all(target, pool, methods) else {
                    continue;
                };
                let descriptors = texts
                    .iter()
                    .all(|text| names::parameter_slots(text).is_some());
                let sorted = indexes.windows(2).all(|pair| {
                    self.symbol_address(pool, pair[0]) <= self.symbol_address(pool, pair[1])
                });
                let method_names = sorted && texts.iter().all(|text| names::is_method_name(text));

                if descriptors && signature.is_none() {
                    signature = Some((target, texts));
                } else if method_names && !descriptors && name.is_none() {
                    name = Some((target, texts));
                }
            }
            if let (Some((name, names)), Some((signature, signatures))) = (name, signature) {
                return Ok(Decoders {
                    name,
                    signature,
                    names,
                    signatures,
                });
            }
        }
        Err(Error::Layout(
            "no Method virtual method calls name and signature decoders".into(),
        ))
    }

    /// What `decoder` gives for each method: `Utf8` indexes of `pool` and their texts.
    fn decode_all(
        &self,
        decoder: u64,
        pool: &Pool,
        methods: &[u64],
    ) -> Option<(Vec<u16>, Vec<String>)> {
        methods
            .iter()
            .map(|&method| {
                let index = (self.emulator.call(decoder, method)? & 0xffff) as u16;
                Some((index, self.symbol(pool, index)?))
            })
            .collect::<Option<Vec<_>>>()
            .map(|pairs| pairs.into_iter().unzip())
    }

    fn symbol_address(&self, pool: &Pool, index: u16) -> Option<u64> {
        self.memory
            .u64(pool.address + u64::from(pool.symbols) + 8 * u64::from(index))
            .map(|symbol| symbol & !1)
    }

    /// The copy of the decoder template (see the module) that gives 0 for exactly
    /// the methods without code, and what it gives for each of `methods`.
    pub(super) fn code_size_decoder(
        &self,
        name_decoder: u64,
        methods: &[u64],
        has_code: &[bool],
    ) -> Result<(u64, Vec<u64>)> {
        // Copies run like the name decoder, so the thread environment it ran in is
        // enough; a failing call is not retried in every other one.
        let emulator = Emulator::new(self.memory, self.emulator.thread().into_iter().collect());

        // One method with code and one without rule most copies out cheaply.
        let probe: Vec<usize> = [true, false]
            .iter()
            .filter_map(|wanted| has_code.iter().position(|has| has == wanted))
            .collect();

        let mut found: Vec<(u64, Vec<u64>)> = Vec::new();
        for decoder in self.decoder_copies(name_decoder)? {
            if decoder == name_decoder
                || probe.iter().any(|&index| {
                    Self::code_size(&emulator, decoder, methods[index], has_code[index]).is_none()
                })
            {
                continue;
            }
            let lengths: Option<Vec<u64>> = methods
                .iter()
                .zip(has_code)
                .map(|(&method, &has_code)| Self::code_size(&emulator, decoder, method, has_code))
                .collect();
            // Two copies may give the same values: either will do.
            if let Some(lengths) = lengths
                && !found.iter().any(|(_, other)| *other == lengths)
            {
                found.push((decoder, lengths));
            }
        }

        match <[_; 1]>::try_from(found) {
            Ok([found]) => Ok(found),
            Err(found) => Err(Error::Layout(format!(
                "code size decoder is ambiguous: {:x?}",
                found.iter().map(|(decoder, _)| decoder).collect::<Vec<_>>()
            ))),
        }
    }

    /// What `decoder` gives for `method`, when it is 0 exactly if the method has no code.
    fn code_size(emulator: &Emulator, decoder: u64, method: u64, has_code: bool) -> Option<u64> {
        let length = emulator.call(decoder, method)? & 0xffff;
        (has_code == (length != 0)).then_some(length)
    }

    /// Starts of the functions in `.text` that load the same key constants as `decoder`.
    fn decoder_copies(&self, decoder: u64) -> Result<Vec<u64>> {
        let process = self.memory.process();
        let prologue = process.read(decoder, PROLOGUE)?;
        let keys = prologue
            .windows(10)
            .find(|window| window[0] == MOV_ECX && window[5] == MOV_EDX)
            .ok_or_else(|| Error::Layout("the name decoder loads no key constants".into()))?
            .to_vec();

        let length = usize::try_from(self.text.end - self.text.start).unwrap_or(0);
        let text = process.read(self.text.start, length)?;
        let mut starts = Vec::new();
        let mut from = 0;
        while let Some(found) = find(&text[from..], &keys) {
            if let Some(start) = function_start(&text, from + found)
                && !starts.contains(&start)
            {
                starts.push(start);
            }
            from += found + 1;
        }
        Ok(starts
            .into_iter()
            .map(|start| self.text.start + start as u64)
            .collect())
    }

    /// Entries of the vtable of `method` that are code of `jvm.dll`.
    pub(super) fn virtual_methods(&self, method: u64) -> Vec<u64> {
        let vtable = self.memory.u64(method).unwrap_or(0);
        (0..u64::from(super::VTABLE_SLOTS))
            .map_while(|slot| {
                self.memory
                    .u64(vtable + 8 * slot)
                    .filter(|entry| self.code.contains(entry))
            })
            .collect()
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// The start of the function around offset `at` of `text` (which starts aligned):
/// the nearest aligned offset at most [`KEY_DEPTH`] back whose previous byte is
/// padding or a `ret`.
fn function_start(text: &[u8], at: usize) -> Option<usize> {
    let aligned = at - at % FUNCTION_ALIGN;
    (0..KEY_DEPTH / FUNCTION_ALIGN)
        .map_while(|step| aligned.checked_sub(step * FUNCTION_ALIGN))
        .filter(|&start| start > 0)
        .find(|&start| matches!(text[start - 1], INT3 | RET))
}

#[cfg(test)]
mod tests {
    use super::{INT3, RET, function_start};

    #[test]
    fn functions_start_after_padding() {
        let mut text = vec![0x90; 0x60];
        text[0x1f] = INT3;
        assert_eq!(function_start(&text, 0x45), Some(0x20));
        text[0x3f] = RET;
        assert_eq!(function_start(&text, 0x45), Some(0x40));
        assert_eq!(function_start(&[0x90; 0x60], 0x45), None);
    }
}
