//! A formula chain that maps every raw word to its value.
//!
//! `add` and `xor` are T-functions: bit k of the result depends only on bits
//! 0..=k of the input. So a chain of them is solved bit by bit, from the low
//! bit up, for all pairs at once. A rotation next to such a chain moves to
//! its start or its end (`rotl(x) ^ c = rotl(x ^ rotr(c))`), so the chains
//! tried are `rotl r, T, rotl s` with `T` up to three operations. That covers
//! every chain of the known build except `lanes`.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    Add,
    Xor,
}

/// `rotl pre`, then the operations, then `rotl post`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chain {
    width: u32,
    pre: u32,
    operations: Vec<(Operation, u64)>,
    post: u32,
}

impl serde::Serialize for Chain {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// Operation patterns by length; repeating an operation adds nothing.
const PATTERNS: [&[Operation]; 7] = [
    &[],
    &[Operation::Xor],
    &[Operation::Add],
    &[Operation::Xor, Operation::Add],
    &[Operation::Add, Operation::Xor],
    &[Operation::Add, Operation::Xor, Operation::Add],
    &[Operation::Xor, Operation::Add, Operation::Xor],
];

/// Pairs the constants are searched on; the rest only check the result.
const SEARCH_PAIRS: usize = 48;

/// Times the constants of one shape are solved again with a missed pair.
const REFINEMENTS: usize = 8;

/// `solve_most` allows one pair in this many to miss.
const OUTLIER_SHARE: usize = 20;

/// Pairs in one window of `solve_most`, and windows tried.
const WINDOW: usize = 24;
const WINDOWS: usize = 6;

/// Bit choices one shape may try. A shape that fits is found within a few
/// hundred; a wrong one can branch at every bit without this bound.
const NODE_BUDGET: usize = 4096;

impl Chain {
    #[must_use]
    pub fn apply(&self, value: u64) -> u64 {
        let mask = mask(self.width);
        let mut value = rotl(value & mask, self.pre, self.width);
        for &(operation, constant) in &self.operations {
            value = match operation {
                Operation::Add => value.wrapping_add(constant) & mask,
                Operation::Xor => value ^ constant,
            };
        }
        rotl(value, self.post, self.width)
    }

    /// Operations, rotations included: how complex the chain is.
    fn cost(&self) -> usize {
        self.operations.len() + usize::from(self.pre != 0) + usize::from(self.post != 0)
    }
}

/// The simplest chain of `width` bits (16 or 32) that maps every `raw` to its
/// value, or `None` when no chain of the tried shapes does.
#[must_use]
pub fn solve(pairs: &[(u64, u64)], width: u32) -> Option<Chain> {
    solve_masked(pairs, width, mask(width))
}

/// Solve with only the bits selected by `output_mask` constrained.
pub(super) fn solve_masked(pairs: &[(u64, u64)], width: u32, output_mask: u64) -> Option<Chain> {
    search(
        &pairs[..pairs.len().min(SEARCH_PAIRS)],
        pairs,
        Constraints { width, output_mask },
        0,
    )
}

/// The simplest chain that maps all but a few pairs (at most one in
/// `OUTLIER_SHARE`), with the pairs it misses: a walk can carry a few wrong
/// words where the parser changed the stream in a way not seen. The constants
/// are searched on windows of the pairs in turn, until one has no wrong pair.
#[must_use]
pub fn solve_most(pairs: &[(u64, u64)], width: u32) -> Option<(Chain, usize)> {
    solve_most_masked(pairs, width, mask(width))
}

pub(super) fn solve_most_masked(
    pairs: &[(u64, u64)],
    width: u32,
    output_mask: u64,
) -> Option<(Chain, usize)> {
    if let Some(chain) = solve_masked(pairs, width, output_mask) {
        return Some((chain, 0));
    }
    let allowed = pairs.len() / OUTLIER_SHARE;
    if allowed == 0 {
        return None;
    }
    pairs
        .chunks(WINDOW)
        .filter(|window| window.len() == WINDOW)
        .take(WINDOWS)
        .find_map(|window| search(window, pairs, Constraints { width, output_mask }, allowed))
        .map(|chain| {
            let missed = pairs
                .iter()
                .filter(|&&(raw, value)| (chain.apply(raw) ^ value) & output_mask != 0)
                .count();
            (chain, missed)
        })
}

#[derive(Clone, Copy)]
struct Constraints {
    width: u32,
    output_mask: u64,
}

/// The simplest chain whose constants fit `search` and that misses at most
/// `allowed` of `pairs`.
fn search(
    search: &[(u64, u64)],
    pairs: &[(u64, u64)],
    constraints: Constraints,
    allowed: usize,
) -> Option<Chain> {
    let mut best: Option<Chain> = None;

    for pattern in PATTERNS {
        for pre in 0..constraints.width {
            for post in 0..constraints.width {
                let cost = pattern.len() + usize::from(pre != 0) + usize::from(post != 0);
                if best.as_ref().is_some_and(|best| best.cost() <= cost) {
                    continue;
                }
                if let Some(chain) = refine(pattern, search, pairs, constraints, pre, post, allowed)
                {
                    best = Some(chain);
                }
            }
        }
    }
    best
}

/// The chain of one shape that misses at most `allowed` of `pairs`. Constants
/// that fit `search` can still miss pairs another choice of them would fit,
/// so a missed pair joins the search and the constants are solved again.
fn refine(
    pattern: &[Operation],
    search: &[(u64, u64)],
    pairs: &[(u64, u64)],
    constraints: Constraints,
    pre: u32,
    post: u32,
    allowed: usize,
) -> Option<Chain> {
    let mut search = search.to_vec();
    for _ in 0..=REFINEMENTS {
        let constants = constants(pattern, &search, constraints, pre, post)?;
        let chain = Chain {
            width: constraints.width,
            pre,
            operations: pattern.iter().copied().zip(constants).collect(),
            post,
        };
        let mut missed = pairs
            .iter()
            .filter(|&&(raw, value)| (chain.apply(raw) ^ value) & constraints.output_mask != 0);
        let first = missed.next();
        if first.is_none() || missed.count() < allowed {
            return Some(chain);
        }
        search.extend(first);
    }
    None
}

/// Constants for `pattern` between the rotations, solved bit by bit.
fn constants(
    pattern: &[Operation],
    pairs: &[(u64, u64)],
    constraints: Constraints,
    pre: u32,
    post: u32,
) -> Option<Vec<u64>> {
    let width = constraints.width;
    let inputs: Vec<(u64, u64)> = pairs
        .iter()
        .map(|&(raw, value)| (rotl(raw, pre, width), rotl(value, width - post, width)))
        .collect();
    let mut constants = vec![0u64; pattern.len()];
    let mut budget = NODE_BUDGET;
    let constraints = Constraints {
        width,
        output_mask: rotl(constraints.output_mask, width - post, width),
    };
    solve_bit(
        pattern,
        &inputs,
        constraints,
        0,
        &mut constants,
        &mut budget,
    )
    .then_some(constants)
}

fn solve_bit(
    pattern: &[Operation],
    inputs: &[(u64, u64)],
    constraints: Constraints,
    bit: u32,
    constants: &mut [u64],
    budget: &mut usize,
) -> bool {
    if bit == constraints.width {
        return true;
    }
    if *budget == 0 {
        return false;
    }
    *budget -= 1;
    let low = mask(bit + 1);
    for choice in 0..1u64 << pattern.len() {
        for (index, constant) in constants.iter_mut().enumerate() {
            *constant = (*constant & !(1 << bit)) | (((choice >> index) & 1) << bit);
        }
        let fits = inputs.iter().all(|&(input, output)| {
            let mut value = input & low;
            for (&operation, &constant) in pattern.iter().zip(constants.iter()) {
                value = match operation {
                    Operation::Add => value.wrapping_add(constant) & low,
                    Operation::Xor => value ^ (constant & low),
                };
            }
            (value ^ output) & low & constraints.output_mask == 0
        });
        if fits && solve_bit(pattern, inputs, constraints, bit + 1, constants, budget) {
            return true;
        }
    }
    for constant in constants.iter_mut() {
        *constant &= !(1 << bit);
    }
    false
}

fn mask(width: u32) -> u64 {
    if width >= 64 {
        u64::MAX
    } else {
        (1 << width) - 1
    }
}

fn rotl(value: u64, by: u32, width: u32) -> u64 {
    let by = by % width;
    if by == 0 {
        return value;
    }
    ((value << by) | (value >> (width - by))) & mask(width)
}

/// The chain in the syntax of the format file (docs/record-format.md).
impl fmt::Display for Chain {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut steps = Vec::new();
        if self.pre != 0 {
            steps.push(format!("rotl {}", self.pre));
        }
        for &(operation, constant) in &self.operations {
            steps.push(match operation {
                Operation::Xor => format!("xor {constant:#x}"),
                Operation::Add if constant > mask(self.width) / 2 => {
                    format!(
                        "sub {:#x}",
                        (mask(self.width) + 1 - constant) & mask(self.width)
                    )
                }
                Operation::Add => format!("add {constant:#x}"),
            });
        }
        if self.post != 0 {
            steps.push(format!("rotl {}", self.post));
        }
        if steps.is_empty() {
            // The identity; the format has no empty chain.
            steps.push("xor 0x0".to_owned());
        }
        write!(formatter, "{}", steps.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::{solve, solve_masked, solve_most};
    use crate::record::formula::Formula;

    #[test]
    fn masked_solver_ignores_only_unstored_output_bits() {
        let output_mask = 0x50df;
        let expected = |raw: u16| u64::from(raw.rotate_left(5) ^ 0xa729) & output_mask;
        let pairs: Vec<_> = (0..64u16)
            .map(|index| index.wrapping_mul(40503))
            .map(|raw| (u64::from(raw), expected(raw)))
            .collect();
        let chain = solve_masked(&pairs, 16, output_mask).unwrap();
        for raw in 0..=u16::MAX {
            assert_eq!(chain.apply(u64::from(raw)) & output_mask, expected(raw));
        }
    }

    /// Pairs of a known chain over spread inputs; the solved chain must agree on all words.
    fn check(text: &str, width: u32) {
        let formula = Formula::parse(text).unwrap();
        let apply = |raw: u64| {
            if width == 16 {
                u64::from(formula.apply16(u16::try_from(raw).unwrap()))
            } else {
                u64::from(formula.apply32(u32::try_from(raw).unwrap()))
            }
        };
        let pairs: Vec<(u64, u64)> = (0..200u64)
            .map(|index| {
                let raw = index.wrapping_mul(0x9e37_79b9) & ((1 << width) - 1);
                (raw, apply(raw))
            })
            .collect();

        let chain = solve(&pairs, width).unwrap_or_else(|| panic!("no chain for {text}"));
        let solved = Formula::parse(&chain.to_string()).unwrap();
        for raw in (0..1u64 << 16).step_by(7) {
            let raw = raw.wrapping_mul(0x1_0001) & ((1 << width) - 1);
            let value = if width == 16 {
                u64::from(solved.apply16(u16::try_from(raw).unwrap()))
            } else {
                u64::from(solved.apply32(u32::try_from(raw).unwrap()))
            };
            assert_eq!(value, apply(raw), "{text} solved as {chain}");
        }
    }

    #[test]
    fn solves_the_chains_of_the_known_build() {
        for text in [
            "sub 0x4111",
            "sub 0x38ed, xor 0xa7",
            "rotl 10, xor 0x460, sub 0x102c",
            "rotl 7",
            "xor 0x1355, rotl 2, add 0xad8",
            "add 0xe88f, rotl 13, xor 0x318",
            "rotl 5, add 0x2fa7, rotl 1",
            "sub 0x6945, xor 0x598a, add 0x7ff7",
            "rotl 1, sub 0xaf, xor 0x116",
        ] {
            check(text, 16);
        }
        for text in [
            "xor 0xc098bc84",
            "xor 0xd22caf37, sub 0x92e6734",
            "rotl 26",
            "rotl 2, xor 0x452454ed, add 0xce84c590",
            "sub 0x1ef317f9, xor 0xcd574c03",
        ] {
            check(text, 32);
        }
    }

    #[test]
    fn solves_past_a_few_wrong_pairs() {
        let formula = Formula::parse("rotl 10, xor 0x460, sub 0x102c").unwrap();
        let mut pairs: Vec<(u64, u64)> = (0..200u64)
            .map(|index| {
                let raw = index.wrapping_mul(0x9e37) & 0xffff;
                (raw, u64::from(formula.apply16(u16::try_from(raw).unwrap())))
            })
            .collect();
        for index in [3, 50, 120] {
            pairs[index].1 ^= 0x1234;
        }
        assert!(solve(&pairs, 16).is_none());
        let (chain, missed) = solve_most(&pairs, 16).unwrap();
        assert_eq!(missed, 3);
        for raw in 0..=u16::MAX {
            assert_eq!(chain.apply(u64::from(raw)), u64::from(formula.apply16(raw)));
        }
    }

    #[test]
    fn no_chain_for_a_table() {
        let pairs: Vec<(u64, u64)> = (0..64u64).map(|x| (x, (x * x * 7 + 3) & 0xffff)).collect();
        assert!(solve(&pairs, 16).is_none());
    }
}
