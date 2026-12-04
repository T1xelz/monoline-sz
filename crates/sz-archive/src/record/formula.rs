//! Formulas of the format description: chains of reversible operations on a word.
//!
//! `"rotl 10, xor 0x460, sub 0x102c"` is `rotate_left(x, 10) ^ 0x460 - 0x102c`.
//! The syntax is described in `docs/record-format.md`.

/// A chain of reversible operations on a 16- or 32-bit word, applied left to right.
///
/// `"rotl 10, xor 0x460, sub 0x102c"` is `rotate_left(x, 10) ^ 0x460 - 0x102c`.
/// `lanes n (low | high)` changes the low `n` bits and the bits above them
/// separately, with no carry between them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Formula(Vec<Operation>);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Operation {
    Add(u64),
    Sub(u64),
    ReverseSub(u64),
    Xor(u64),
    RotateLeft(u32),
    Lanes {
        width: u32,
        low: Formula,
        high: Formula,
    },
}

impl Formula {
    pub fn apply16(&self, word: u16) -> u16 {
        u16::try_from(self.apply(u64::from(word), 16)).expect("masked to 16 bits")
    }

    pub fn apply32(&self, word: u32) -> u32 {
        u32::try_from(self.apply(u64::from(word), 32)).expect("masked to 32 bits")
    }

    /// The word that [`Formula::apply16`] turns into `value`.
    pub fn invert16(&self, value: u16) -> u16 {
        u16::try_from(self.invert(u64::from(value), 16)).expect("masked to 16 bits")
    }

    /// The word that [`Formula::apply32`] turns into `value`.
    pub fn invert32(&self, value: u32) -> u32 {
        u32::try_from(self.invert(u64::from(value), 32)).expect("masked to 32 bits")
    }

    fn apply(&self, word: u64, bits: u32) -> u64 {
        let mask = (1u64 << bits) - 1;

        self.0.iter().fold(word & mask, |word, operation| {
            let result = match operation {
                Operation::Add(value) => word.wrapping_add(*value),
                Operation::Sub(value) => word.wrapping_sub(*value),
                Operation::ReverseSub(value) => value.wrapping_sub(word),
                Operation::Xor(value) => word ^ value,
                Operation::RotateLeft(amount) => (word << amount) | (word >> (bits - amount)),

                Operation::Lanes { width, low, high } => {
                    let low = low.apply(word & ((1 << width) - 1), *width);
                    let high = high.apply(word >> width, bits - width);
                    low | high << width
                }
            };

            result & mask
        })
    }

    /// Every operation undone, right to left.
    fn invert(&self, value: u64, bits: u32) -> u64 {
        let mask = (1u64 << bits) - 1;

        self.0.iter().rev().fold(value & mask, |value, operation| {
            let result = match operation {
                Operation::Add(constant) => value.wrapping_sub(*constant),
                Operation::Sub(constant) => value.wrapping_add(*constant),
                Operation::ReverseSub(constant) => constant.wrapping_sub(value),
                Operation::Xor(constant) => value ^ constant,
                Operation::RotateLeft(amount) => (value >> amount) | (value << (bits - amount)),

                Operation::Lanes { width, low, high } => {
                    let low = low.invert(value & ((1 << width) - 1), *width);
                    let high = high.invert(value >> width, bits - width);
                    low | high << width
                }
            };

            result & mask
        })
    }

    pub fn parse(text: &str) -> std::result::Result<Self, String> {
        let mut operations = Vec::new();

        for step in split_top_level(text) {
            let step = step.trim();
            if step.is_empty() {
                continue;
            }

            let (name, rest) = step
                .split_once(' ')
                .ok_or_else(|| format!("{step:?} is not `operation value`"))?;
            let operation = match name {
                "add" => Operation::Add(unsigned(rest)?),
                "sub" => Operation::Sub(unsigned(rest)?),
                "rsub" => Operation::ReverseSub(unsigned(rest)?),
                "xor" => Operation::Xor(unsigned(rest)?),
                "rotl" => Operation::RotateLeft(
                    u32::try_from(unsigned(rest)?)
                        .map_err(|_| format!("rotation {rest} is too large"))?,
                ),
                "lanes" => parse_lanes(rest)?,
                other => return Err(format!("unknown operation {other:?}")),
            };
            operations.push(operation);
        }

        Ok(Self(operations))
    }
}

/// `"12 (add 0xa48 | xor 0xb)"`.
fn parse_lanes(text: &str) -> std::result::Result<Operation, String> {
    let (width, rest) = text
        .split_once(' ')
        .ok_or("lanes needs `width (low | high)`")?;
    let inner = rest
        .trim()
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
        .ok_or("lanes needs `(low | high)`")?;
    let (low, high) = inner.split_once('|').ok_or("lanes needs `low | high`")?;

    Ok(Operation::Lanes {
        width: u32::try_from(unsigned(width)?).map_err(|_| "lane width is too large".to_owned())?,
        low: Formula::parse(low)?,
        high: Formula::parse(high)?,
    })
}

/// Split at commas that are not inside parentheses.
fn split_top_level(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0;
    let mut start = 0;

    for (index, character) in text.char_indices() {
        match character {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&text[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }

    parts.push(&text[start..]);
    parts
}

/// A decimal or `0x` hexadecimal number.
pub(crate) fn unsigned(text: &str) -> std::result::Result<u64, String> {
    let text = text.trim();
    match text.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => text.parse(),
    }
    .map_err(|_| format!("{text:?} is not a number"))
}

#[cfg(test)]
mod tests {
    use super::Formula;

    #[test]
    fn formulas_apply_left_to_right() {
        let formula = Formula::parse("rotl 10, xor 0x460, sub 0x102c").unwrap();
        let a = 0x1234u16;

        assert_eq!(
            formula.apply16(a),
            (a.rotate_left(10) ^ 0x460).wrapping_sub(0x102c)
        );
    }

    #[test]
    fn lanes_change_the_halves_without_carry() {
        // split_lane(rotate(a, 4), 12, 0x0a48, 0xb) from the old decoder.
        let formula = Formula::parse("rotl 4, lanes 12 (add 0xa48 | xor 0xb)").unwrap();

        for a in [0u16, 0x0fff, 0xf5b8, 0xffff] {
            let word = u32::from(a.rotate_left(4));
            let expected = ((word + 0x0a48) & 0xfff) | ((((word >> 12) ^ 0xb) << 12) & 0xffff);
            assert_eq!(u32::from(formula.apply16(a)), expected);
        }
    }

    #[test]
    fn invert_undoes_apply() {
        for text in [
            "rotl 10, xor 0x460, sub 0x102c",
            "add 0xade, lanes 11 (xor 0x10d | rsub 0xb)",
            "rotl 4, lanes 12 (add 0xa48 | xor 0xb)",
        ] {
            let formula = Formula::parse(text).unwrap();
            for value in [0u16, 1, 0x0fff, 0x8000, 0xf5b8, 0xffff] {
                assert_eq!(formula.apply16(formula.invert16(value)), value, "{text}");
            }
        }

        let formula = Formula::parse("rotl 17, xor 0xe61cc884, add 0xee274c56").unwrap();
        for value in [0u32, 1, 0x8000_0000, 0xdead_beef, u32::MAX] {
            assert_eq!(formula.apply32(formula.invert32(value)), value);
        }
    }

    #[test]
    fn bad_formulas_are_rejected() {
        assert!(Formula::parse("mul 3").is_err());
        assert!(Formula::parse("xor zz").is_err());
        assert!(Formula::parse("lanes 12 add 1").is_err());
    }
}
