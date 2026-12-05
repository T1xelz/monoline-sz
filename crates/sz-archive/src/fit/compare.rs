//! How a fitted format compares with a saved one: the test of the fit on a
//! build whose format is known. Formulas are compared as functions on the
//! words that stand for values up to the largest one seen (pool indexes are
//! small, so their high bits never show), masks without the zero bytes at
//! their ends.

use std::collections::HashSet;
use std::fmt::Write;

use super::chain::Chain;
use super::pool::{Fitted, FittedPool, Mask, TAG_NAMES, before_fixups};
use crate::record::format::Mask as SavedMask;
use crate::record::formula::Formula;
use crate::record::{FIELD_FLAGS, Format};
use crate::tables::{ParserKey, Tables};

/// Words a 32-bit formula is compared on.
const SAMPLES_32: u64 = 1 << 14;

/// The agreement, place by place: `(place, same, note)`.
pub type Report = Vec<(String, bool, String)>;

#[must_use]
#[allow(clippy::too_many_lines)] // one report, place by place
pub fn compare(fitted: &FittedPool, format: &Format, tables: &Tables) -> Report {
    let mut report = Report::new();
    let methods = fitted.methods.as_ref();
    compare_method_formulas(&mut report, fitted, format);
    let saved = &format.pool;

    let mut formula = |place: &str, fitted: Option<&Fitted>, saved: Option<&Formula>, width| {
        report.push(formula_line(place, fitted, saved, width, &|_| true));
    };
    formula(
        "header.pool_count",
        fitted.pool_count.as_ref(),
        Some(&format.header.pool_count),
        16,
    );
    formula(
        "header.major",
        fitted.major.as_ref(),
        Some(&format.header.major),
        16,
    );
    formula(
        "header.minor",
        fitted.minor.as_ref(),
        Some(&format.header.minor),
        16,
    );
    formula(
        "class.flags",
        fitted.class_flags.as_ref(),
        Some(&format.class.flags),
        16,
    );
    formula(
        "class.super",
        fitted.class_super.as_ref(),
        Some(&format.class.super_index),
        16,
    );
    formula(
        "class.interface",
        fitted.class_interface.as_ref(),
        Some(&format.class.interface),
        16,
    );
    let fields = fitted.fields.as_ref();
    formula(
        "code.max_locals",
        methods.map(|fit| &fit.code_max_locals),
        Some(&format.code.max_locals),
        16,
    );
    formula(
        "code.size",
        methods.map(|fit| &fit.code_size),
        Some(&format.code.size),
        32,
    );
    for (place, candidate, saved, width) in [
        (
            "fields.count",
            fields.map(|fields| &fields.count),
            &format.fields.count,
            16,
        ),
        (
            "fields.attributes",
            fields.map(|fields| &fields.attributes),
            &format.fields.attributes,
            16,
        ),
        (
            "fields.descriptor",
            fields.map(|fields| &fields.descriptor),
            &format.fields.descriptor,
            16,
        ),
        (
            "fields.name",
            fields.map(|fields| &fields.name),
            &format.fields.name,
            16,
        ),
        (
            "fields.attribute_name",
            fields.map(|fields| &fields.attribute_name),
            &format.fields.attribute_name,
            16,
        ),
        (
            "fields.attribute_length",
            fields.map(|fields| &fields.attribute_length),
            &format.fields.attribute_length,
            32,
        ),
    ] {
        formula(place, candidate, Some(saved), width);
    }
    formula(
        "pool.integer",
        fitted.integer.as_ref(),
        Some(&saved.integer),
        32,
    );
    for (name, fitted_map, saved_map, width) in [
        ("class", &fitted.class, &saved.class, 16),
        ("string", &fitted.string, &saved.string, 16),
        ("float", &fitted.float, &saved.float, 32),
    ] {
        for variant in union(fitted_map.keys().copied(), saved_map.keys().copied()) {
            formula(
                &format!("pool.{name}.{variant:#04x}"),
                fitted_map.get(&variant),
                saved_map.get(&variant),
                width,
            );
        }
    }

    // Only words a length can stand for: the fixups leave some never made.
    let made: HashSet<u64> = (0..=u16::MAX)
        .map(|length| u64::from(before_fixups(length)))
        .collect();
    report.push(formula_line_masked(
        "fields.access",
        fields.map(|fields| &fields.access),
        Some(&format.fields.access),
        16,
        &|_| true,
        u64::from(FIELD_FLAGS),
        false,
    ));
    let known = format.fields.swap;
    let found = fields.and_then(|fields| fields.swap.as_ref());
    let expected = known
        .offset
        .checked_add(known.left.min(known.right))
        .zip(known.offset.checked_add(known.left.max(known.right)));
    report.push((
        "fields.swap".into(),
        found.is_some_and(|swap| {
            Some((swap.left, swap.right)) == expected && swap.width == known.width
        }),
        format!(
            "{found:?}, saved effective offsets {expected:x?}, width {}, {} observations",
            known.width,
            fields.map_or(0, |fields| fields.swap_observations)
        ),
    ));
    report.push(formula_line(
        "pool.utf8_length",
        fitted.utf8_length.as_ref(),
        Some(&saved.utf8_length),
        16,
        &|value| made.contains(&value),
    ));

    for (key, pair) in &fitted.pairs {
        for (output, (source, fitted_output)) in pair.outputs.iter().enumerate() {
            let place = format!("pool.pairs.{key:#06x}[{output}]");
            let Some(saved_pair) = saved.pairs.get(key) else {
                report.push((place, false, "not in the saved format".into()));
                continue;
            };
            if pair.standard != saved_pair.standard_tag {
                report.push((
                    place,
                    false,
                    format!(
                        "standard tag {}, saved {}",
                        pair.standard, saved_pair.standard_tag
                    ),
                ));
                continue;
            }
            let (saved_source, saved_formula) = &saved_pair.outputs[output];
            if source != saved_source {
                report.push((
                    place,
                    false,
                    format!("from word {source}, saved {saved_source}"),
                ));
                continue;
            }
            report.push(formula_line(
                &place,
                Some(fitted_output),
                Some(saved_formula),
                16,
                &|_| true,
            ));
        }
    }
    let mut unseen: Vec<_> = saved
        .pairs
        .keys()
        .filter(|key| !fitted.pairs.contains_key(key))
        .collect();
    unseen.sort_unstable();
    for key in unseen {
        report.push((format!("pool.pairs.{key:#06x}"), false, "not seen".into()));
    }

    for (name, standard) in TAG_NAMES {
        let saved_tag = saved_tag(format, name);
        let found = fitted.tags.get(&standard).copied();
        report.push((
            format!("pool.tags.{name}"),
            found == Some(saved_tag),
            format!("{found:x?}, saved {saved_tag:#04x}"),
        ));
    }
    for (name, found, known) in [
        ("class.this_word", fitted.this_word, format.class.this_word),
        (
            "class.interface_word",
            fitted.interface_base,
            format.class.interface_word,
        ),
    ] {
        report.push((
            name.into(),
            found == Some(known),
            format!("{found:x?}, saved {known:#06x}"),
        ));
    }

    let known = format.class.hierarchy;
    let (agrees, note) = fitted.class_hierarchy.as_ref().map_or_else(
        || (false, "no unambiguous substitution observed".into()),
        |found| {
            let agrees = found.offset == known.offset
                && found.width == known.width
                && found
                    .seen
                    .iter()
                    .all(|(&before, &after)| tables.hierarchy[usize::from(before)] == after);
            (
                agrees,
                format!(
                    "{} mappings seen at {:#x}+{}, saved at {:#x}+{}",
                    found.seen.len(),
                    found.offset,
                    found.width,
                    known.offset,
                    known.width
                ),
            )
        },
    );
    report.push(("class.hierarchy".into(), agrees, note));

    report.push(mask_line(
        "pool.entry_xor",
        fitted.entry_xor.as_ref(),
        Some(&saved.entry_xor),
    ));
    report.push(mask_line(
        "methods.xor",
        methods.and_then(|fit| fit.xor.as_ref()),
        Some(&format.methods.xor),
    ));
    for key in union(fitted.xors.keys().copied(), saved.xors.keys().copied()) {
        report.push(mask_line(
            &format!("pool.xors.{key:#06x}"),
            fitted.xors.get(&key),
            saved.xors.get(&key),
        ));
    }
    for key in union(fitted.swaps.keys().copied(), saved.swaps.keys().copied()) {
        let found = fitted.swaps.get(&key);
        let known = saved.swaps.get(&key);
        let same = match (found, known) {
            (Some(found), Some(known)) => {
                known.offset == 0
                    && (found.left, found.right, found.width)
                        == (known.left, known.right, known.width)
            }
            _ => false,
        };
        report.push((
            format!("pool.swaps.{key:#06x}"),
            same,
            format!("{found:?}, saved {known:?}"),
        ));
    }

    for key in union(
        fitted.substitutions.keys().copied(),
        tables
            .substitutions
            .keys()
            .map(|key| u16::from_be_bytes([key.tag, key.variant])),
    ) {
        let place = format!("substitutions.{key:#06x}");
        let Some(substitution) = fitted.substitutions.get(&key) else {
            report.push((place, false, "not seen".into()));
            continue;
        };
        let parser_key = ParserKey {
            tag: (key >> 8) as u8,
            variant: (key & 0xff) as u8,
        };
        let Some(saved) = tables.substitutions.get(&parser_key) else {
            report.push((place, false, "not in the saved tables".into()));
            continue;
        };
        let agrees = substitution
            .seen
            .iter()
            .all(|(&old, &new)| saved.table[usize::from(old)] == new);
        let same = agrees
            && usize::from(saved.offset) == substitution.offset
            && usize::from(saved.width) == substitution.width;
        report.push((
            place,
            same,
            format!(
                "{} bytes seen at {:#x}+{}, saved at {:#x}+{}",
                substitution.seen.len(),
                substitution.offset,
                substitution.width,
                saved.offset,
                saved.width
            ),
        ));
    }

    report
}

/// Keys of both maps, sorted, each once.
fn union<K: Ord + Copy>(fitted: impl Iterator<Item = K>, saved: impl Iterator<Item = K>) -> Vec<K> {
    let mut all: Vec<K> = fitted.chain(saved).collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// `possible`: whether a value can occur at all.
fn compare_method_formulas(report: &mut Report, fitted: &FittedPool, format: &Format) {
    let methods = fitted.methods.as_ref();
    let saved = &format.methods;
    for (place, candidate, formula, width) in [
        (
            "methods.count",
            methods.map(|fit| &fit.count),
            &saved.count,
            16,
        ),
        (
            "methods.attributes",
            methods.map(|fit| &fit.attributes),
            &saved.attributes,
            16,
        ),
        (
            "methods.descriptor",
            methods.map(|fit| &fit.descriptor),
            &saved.descriptor,
            16,
        ),
        (
            "methods.flags",
            methods.map(|fit| &fit.flags),
            &saved.flags,
            16,
        ),
        (
            "methods.name",
            methods.map(|fit| &fit.name),
            &saved.name,
            16,
        ),
        (
            "methods.attribute_name",
            methods.map(|fit| &fit.attribute_name),
            &saved.attribute_name,
            16,
        ),
        (
            "methods.attribute_length",
            methods.map(|fit| &fit.attribute_length),
            &saved.attribute_length,
            32,
        ),
    ] {
        report.push(formula_line_masked(
            place,
            candidate,
            Some(formula),
            width,
            &|_| true,
            u64::MAX,
            true,
        ));
    }
}

fn formula_line(
    place: &str,
    fitted: Option<&Fitted>,
    saved: Option<&Formula>,
    width: u32,
    possible: &dyn Fn(u64) -> bool,
) -> (String, bool, String) {
    formula_line_masked(place, fitted, saved, width, possible, u64::MAX, false)
}

fn formula_line_masked(
    place: &str,
    fitted: Option<&Fitted>,
    saved: Option<&Formula>,
    width: u32,
    possible: &dyn Fn(u64) -> bool,
    output_mask: u64,
    exact: bool,
) -> (String, bool, String) {
    let Some(fitted) = fitted else {
        return (place.to_owned(), false, "not seen".into());
    };
    let Some(chain) = &fitted.chain else {
        return (
            place.to_owned(),
            false,
            format!("no chain fits {} pairs", fitted.pairs),
        );
    };
    let Some(saved) = saved else {
        return (
            place.to_owned(),
            false,
            format!("{chain}: not in the saved format"),
        );
    };
    let (within, all) = differing(chain, saved, width, fitted.largest, possible, output_mask);
    let mut note = format!(
        "{chain} ({} pairs, values up to {:#x})",
        fitted.pairs, fitted.largest
    );
    if fitted.missed > 0 {
        let _ = write!(note, ", {} pairs missed", fitted.missed);
    }
    if within > 0 {
        let _ = write!(note, ": differs on {within} words");
    } else if all > 0 {
        let _ = write!(note, ", differs only beyond: on {all} words");
    }
    let equivalent = if exact && width == 16 {
        let _ = write!(note, "; {all} differences across all 65536 words");
        all == 0
    } else if exact {
        let same_operations =
            Formula::parse(&chain.to_string()).is_ok_and(|candidate| candidate == *saved);
        if !same_operations {
            let _ = write!(note, "; full 32-bit equivalence unproven");
        }
        same_operations
    } else {
        within == 0
    };
    (place.to_owned(), equivalent && fitted.missed == 0, note)
}

/// Words on which the chain and the saved formula give different values:
/// those the saved one maps to a possible value up to `largest`, and all.
fn differing(
    chain: &Chain,
    saved: &Formula,
    width: u32,
    largest: u64,
    possible: &dyn Fn(u64) -> bool,
    output_mask: u64,
) -> (u64, u64) {
    let words: Vec<u64> = if width == 16 {
        (0..=u64::from(u16::MAX)).collect()
    } else {
        let largest = largest.min(u64::from(u32::MAX));
        let count = (largest + 1).min(SAMPLES_32);
        let from_outputs = (0..count).map(|index| {
            let output = index * largest / (count - 1).max(1);
            u64::from(saved.invert32(u32::try_from(output).unwrap_or_default()))
        });
        let mut words: Vec<_> = (0..SAMPLES_32)
            .map(|index| index.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32)
            .chain(from_outputs)
            .collect();
        words.sort_unstable();
        words.dedup();
        words
    };
    let (mut within, mut all) = (0, 0);
    for word in words {
        let expected = if width == 16 {
            u64::from(saved.apply16(u16::try_from(word).unwrap_or_default()))
        } else {
            u64::from(saved.apply32(u32::try_from(word).unwrap_or_default()))
        };
        let expected = expected & output_mask;
        if chain.apply(word) & output_mask != expected {
            all += 1;
            if expected <= largest && possible(expected) {
                within += 1;
            }
        }
    }
    (within, all)
}

/// A mask without zero bytes at its ends: zeros change nothing.
fn trimmed(offset: usize, bytes: &[u8]) -> (usize, Vec<u8>) {
    let first = bytes
        .iter()
        .position(|&byte| byte != 0)
        .unwrap_or(bytes.len());
    let last = bytes
        .iter()
        .rposition(|&byte| byte != 0)
        .map_or(first, |at| at + 1);
    (offset + first, bytes[first..last].to_vec())
}

fn mask_line(
    place: &str,
    fitted: Option<&Mask>,
    saved: Option<&SavedMask>,
) -> (String, bool, String) {
    let found = fitted.map(|mask| trimmed(mask.offset, &mask.bytes));
    let known = saved.map(|mask| trimmed(mask.offset, &mask.bytes));
    let show = |mask: &Option<(usize, Vec<u8>)>| {
        mask.as_ref().map_or("none".to_owned(), |(offset, bytes)| {
            format!("{offset:#x} {}", hex::encode(bytes))
        })
    };
    (
        place.to_owned(),
        found == known,
        format!("{}, saved {}", show(&found), show(&known)),
    )
}

fn saved_tag(format: &Format, name: &str) -> u8 {
    let tags = format.pool.tags;
    match name {
        "utf8" => tags.utf8,
        "integer" => tags.integer,
        "float" => tags.float,
        "long" => tags.long,
        "double" => tags.double,
        "class" => tags.class,
        _ => tags.string,
    }
}

#[cfg(test)]
mod tests {
    use super::{Fitted, Formula, formula_line, formula_line_masked};
    use crate::fit::chain::solve;

    #[test]
    fn a_matching_chain_with_missed_observations_is_not_an_agreement() {
        let saved = Formula::parse("xor 0x0").unwrap();
        let mut fitted = Fitted {
            chain: solve(&[(1, 1), (2, 2)], 16),
            pairs: 3,
            missed: 1,
            largest: 3,
        };
        assert!(!formula_line("test", Some(&fitted), Some(&saved), 16, &|_| true).1);
        fitted.missed = 0;
        assert!(formula_line("test", Some(&fitted), Some(&saved), 16, &|_| true).1);
    }

    #[test]
    fn narrow_32_bit_output_ranges_are_checked() {
        let saved = Formula::parse("xor 0xc018a73d").unwrap();
        let fitted = Fitted {
            chain: solve(&[(0, 0), (1, 1)], 32),
            pairs: 2,
            missed: 0,
            largest: 2,
        };
        assert!(!formula_line("test", Some(&fitted), Some(&saved), 32, &|_| true).1);
    }

    #[test]
    fn access_comparison_checks_only_retained_bits() {
        let fitted = Fitted {
            chain: solve(&[(1, 1), (2, 2)], 16),
            pairs: 2,
            missed: 0,
            largest: 2,
        };
        let compare = |formula| {
            formula_line_masked(
                "flags",
                Some(&fitted),
                Some(&Formula::parse(formula).unwrap()),
                16,
                &|_| true,
                0x50df,
                false,
            )
            .1
        };
        assert!(compare("xor 0x100"));
        assert!(!compare("xor 0x1"));
    }

    #[test]
    fn exact_method_comparison_rejects_agreement_only_on_observed_values() {
        let fitted = Fitted {
            chain: solve(&[(0, 0), (1, 1)], 16),
            pairs: 1,
            missed: 0,
            largest: 0,
        };
        let saved = Formula::parse("rotl 1").unwrap();
        assert!(formula_line("flags", Some(&fitted), Some(&saved), 16, &|_| true).1);
        assert!(
            !formula_line_masked(
                "flags",
                Some(&fitted),
                Some(&saved),
                16,
                &|_| true,
                u64::MAX,
                true
            )
            .1
        );
    }
}
