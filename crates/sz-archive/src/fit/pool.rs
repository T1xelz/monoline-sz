//! The header and constant pool part of the format, fitted from walks and
//! the parser's changes.

use std::collections::BTreeMap;

use super::chain::{Chain, solve_most_masked};
use super::events::{Change, Kind};
use super::methods::{self, FittedMethods};
use super::walk::{Payload, Walk};
use crate::record::FIELD_FLAGS;
use crate::record::pool::{CLASS, DOUBLE, FLOAT, INTEGER, LONG, STRING, UTF8};

/// What the cursor is past an entry's start when the parser changes the stream:
/// before the tag (every entry); per key from after the tag and variant up to
/// the end of the entry (some keys change it after the payload is read).
const ENTRY_PHASE: usize = 1;
const KEY_PHASE: usize = 3;

/// A formula with what it was fitted on.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Fitted {
    pub chain: Option<Chain>,
    pub pairs: usize,
    /// Pairs the chain does not map: wrong words in the walks.
    pub missed: usize,
    /// The largest value seen: the chain is only known to hold up to it.
    pub largest: u64,
}

/// Bytes xored at `offset` from the entry start.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Mask {
    pub offset: usize,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Swap {
    pub left: usize,
    pub right: usize,
    pub width: usize,
}

/// A byte substitution of `width` bytes at `offset`: the byte pairs seen.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Substitution {
    pub offset: usize,
    pub width: usize,
    pub seen: BTreeMap<u8, u8>,
}

/// A pair entry: its standard tag and, per output, the source word and formula.
#[derive(Clone, Debug, serde::Serialize)]
pub struct PairFormat {
    pub standard: u8,
    pub outputs: [(usize, Fitted); 2],
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct FittedFields {
    pub count: Fitted,
    pub attributes: Fitted,
    pub descriptor: Fitted,
    pub name: Fitted,
    pub access: Fitted,
    pub swap: Option<Swap>,
    pub swap_observations: usize,
    pub attribute_name: Fitted,
    pub attribute_length: Fitted,
    pub multi_classes: usize,
    pub multi_fields: usize,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct FittedPool {
    pub records: usize,
    /// Standard tag → custom tag.
    pub tags: BTreeMap<u8, u8>,
    pub pool_count: Option<Fitted>,
    pub major: Option<Fitted>,
    pub minor: Option<Fitted>,
    pub class_flags: Option<Fitted>,
    pub class_super: Option<Fitted>,
    pub class_interface: Option<Fitted>,
    pub this_word: Option<u16>,
    pub interface_base: Option<u16>,
    pub class_hierarchy: Option<Substitution>,
    pub fields: Option<FittedFields>,
    pub methods: Option<FittedMethods>,
    /// Before the parser's fixups (docs/record-format.md).
    pub utf8_length: Option<Fitted>,
    pub integer: Option<Fitted>,
    pub class: BTreeMap<u8, Fitted>,
    pub string: BTreeMap<u8, Fitted>,
    pub float: BTreeMap<u8, Fitted>,
    pub pairs: BTreeMap<u16, PairFormat>,
    pub entry_xor: Option<Mask>,
    pub xors: BTreeMap<u16, Mask>,
    pub swaps: BTreeMap<u16, Swap>,
    pub substitutions: BTreeMap<u16, Substitution>,
    /// What did not agree between records.
    pub problems: Vec<String>,
}

#[derive(Default)]
struct Pairs {
    header: [Vec<(u64, u64)>; 3],
    class_header: [Vec<(u64, u64)>; 3],
    utf8: Vec<(u64, u64)>,
    integer: Vec<(u64, u64)>,
    class: BTreeMap<u8, Vec<(u64, u64)>>,
    string: BTreeMap<u8, Vec<(u64, u64)>>,
    float: BTreeMap<u8, Vec<(u64, u64)>>,
    members: BTreeMap<u16, (u8, Vec<PairWords>)>,
}

/// Raw words and values of a pair entry.
type PairWords = ([u16; 2], [u16; 2]);

/// Rewrites by (offset, width): old and new bytes.
type Rewrites<'a> = BTreeMap<(usize, usize), Vec<(&'a [u8], &'a [u8])>>;

/// Fit the pool part of the format from walked records and their changes.
#[must_use]
pub fn fit(records: &[(Walk, Vec<Change>)]) -> FittedPool {
    let mut fitted = FittedPool {
        records: records.len(),
        ..FittedPool::default()
    };
    let mut pairs = Pairs::default();
    let mut tags: BTreeMap<u8, BTreeMap<u8, usize>> = BTreeMap::new();

    for (walk, _) in records {
        let header = &walk.header;
        for (index, (raw, value)) in [header.pool_count, header.major, header.minor]
            .into_iter()
            .enumerate()
        {
            pairs.header[index].push((u64::from(raw), u64::from(value)));
        }
        let convert = |(raw, value)| (u64::from(raw), u64::from(value));
        pairs.class_header[0].push(convert(walk.class.flags));
        pairs.class_header[1].extend(walk.class.super_index.map(convert));
        pairs.class_header[2].extend(walk.class.interfaces.iter().copied().map(convert));
        for entry in &walk.entries {
            *tags
                .entry(entry.standard)
                .or_default()
                .entry(entry.tag)
                .or_default() += 1;
            let variant = entry.variant.unwrap_or(0);
            match entry.payload {
                Payload::Utf8 { word, length } => {
                    pairs
                        .utf8
                        .push((u64::from(word), u64::from(before_fixups(length))));
                }
                Payload::Number { raw, value } if entry.standard == INTEGER => {
                    pairs.integer.push((u64::from(raw), u64::from(value)));
                }
                Payload::Number { raw, value } => pairs
                    .float
                    .entry(variant)
                    .or_default()
                    .push((u64::from(raw), u64::from(value))),
                Payload::Index { raw, value } => {
                    let by_variant = if entry.standard == CLASS {
                        &mut pairs.class
                    } else {
                        &mut pairs.string
                    };
                    by_variant
                        .entry(variant)
                        .or_default()
                        .push((u64::from(raw), u64::from(value)));
                }
                Payload::Pair { raw, value } => {
                    let key = u16::from(entry.tag) << 8 | u16::from(variant);
                    let (_, seen) = pairs
                        .members
                        .entry(key)
                        .or_insert_with(|| (entry.standard, Vec::new()));
                    seen.push((raw, value));
                }
                Payload::Wide => {}
            }
        }
    }

    for (standard, customs) in tags {
        if customs.len() > 1 {
            fitted.problems.push(format!(
                "standard tag {standard} has several custom tags: {customs:x?}"
            ));
        }
        if let Some((&custom, _)) = customs.iter().max_by_key(|(_, count)| **count) {
            fitted.tags.insert(standard, custom);
        }
    }

    let [pool_count, major, minor] = pairs.header.map(|seen| fit_one(&seen, 16));
    fitted.pool_count = Some(pool_count);
    fitted.major = Some(major);
    fitted.minor = Some(minor);
    let [flags, super_index, interfaces] = pairs.class_header.map(|seen| fit_one(&seen, 16));
    fitted.class_flags = Some(flags);
    fitted.class_super = Some(super_index);
    fitted.class_interface = Some(interfaces);
    fit_members(records, &mut fitted);
    fitted.utf8_length = Some(fit_one(&pairs.utf8, 16));
    fitted.integer = Some(fit_one(&pairs.integer, 32));
    fitted.class = fit_each(&pairs.class, 16);
    fitted.string = fit_each(&pairs.string, 16);
    fitted.float = fit_each(&pairs.float, 32);
    fitted.pairs = pairs
        .members
        .iter()
        .map(|(&key, (standard, seen))| (key, fit_pair(*standard, seen)))
        .collect();

    changes(records, &mut fitted);
    fitted
}

fn fit_members(records: &[(Walk, Vec<Change>)], fitted: &mut FittedPool) {
    let mut constant = |name, read: fn(&Walk) -> u16| {
        let first = read(&records.first()?.0);
        if records.iter().all(|(walk, _)| read(walk) == first) {
            Some(first)
        } else {
            fitted
                .problems
                .push(format!("class header {name} differs between records"));
            None
        }
    };
    fitted.this_word = constant("this_word", |walk| walk.class.this_word);
    fitted.interface_base = constant("interface_word", |walk| walk.class.interface_base);
    fitted.class_hierarchy = super::hierarchy::fit(records);
    if fitted.interface_base.is_some() {
        let (fields, methods) = fit_fields(records, &mut fitted.problems);
        fitted.fields = Some(fields);
        fitted.methods = Some(methods);
    } else {
        fitted
            .problems
            .push("member fitting requires a consistent class interface base".into());
    }
}

fn fit_fields(
    records: &[(Walk, Vec<Change>)],
    problems: &mut Vec<String>,
) -> (FittedFields, FittedMethods) {
    let mut counts = Vec::new();
    let mut headers: [Vec<_>; 4] = Default::default();
    let mut attribute_names = Vec::new();
    let mut attribute_lengths = Vec::new();
    let mut swap = None;
    let mut swap_conflict = false;
    let mut swap_observations = 0;
    let widen = |(raw, plain)| (u64::from(raw), u64::from(plain));
    for (walk, changes) in records {
        let Some(fields) = &walk.class.fields else {
            continue;
        };
        counts.push(widen(fields.count));
        if let Some(single) = fields.single {
            for (pairs, word) in headers.iter_mut().zip(single) {
                pairs.push(widen(word));
            }
            // Count (2 bytes), then the first three header words (6 bytes).
            for evidence in field_swaps(changes, fields.start + 8) {
                swap_observations += 1;
                swap_conflict |= swap.get_or_insert_with(|| evidence.clone()) != &evidence;
            }
        }
        if let Some(attribute) = &fields.attribute {
            attribute_names.push(widen(attribute.name));
            attribute_lengths.push((u64::from(attribute.length.0), u64::from(attribute.length.1)));
        }
    }
    let [attributes, descriptor, name, access] = headers;
    if swap_conflict {
        problems.push("field swaps disagree between observations".into());
        swap = None;
    }
    let mut fitted = FittedFields {
        count: fit_one(&counts, 16),
        attributes: fit_one(&attributes, 16),
        descriptor: fit_one(&descriptor, 16),
        name: fit_one(&name, 16),
        access: fit_one_masked(&access, 16, u64::from(FIELD_FLAGS)),
        swap,
        swap_observations,
        attribute_name: fit_one(&attribute_names, 16),
        attribute_length: fit_one(&attribute_lengths, 32),
        multi_classes: 0,
        multi_fields: 0,
    };
    let methods = extend_fields(records, &mut fitted, access, attribute_lengths);
    (fitted, methods)
}

fn extend_fields(
    records: &[(Walk, Vec<Change>)],
    fitted: &mut FittedFields,
    mut access: Vec<(u64, u64)>,
    mut lengths: Vec<(u64, u64)>,
) -> FittedMethods {
    let mut method_evidence = Vec::new();
    let mut method_traces = Vec::new();
    let mut unread_counts = Vec::new();
    let mut method_masks = Vec::new();
    let (Some(count), Some(attributes), Some(descriptor), Some(name)) = (
        &fitted.count.chain,
        &fitted.attributes.chain,
        &fitted.descriptor.chain,
        &fitted.name.chain,
    ) else {
        return methods::fit(&[]);
    };
    for (walk, changes) in records {
        let Some(fields) = &walk.class.fields else {
            continue;
        };
        let Some(section) = &fields.section else {
            continue;
        };
        let Some(matched) = section.match_all(
            count,
            attributes,
            descriptor,
            name,
            fitted.attribute_name.chain.as_ref(),
        ) else {
            continue;
        };
        if let Some(evidence) = &section.methods {
            let base = fields.start + section.byte_len();
            if let Some(unread) = evidence.unread_count(base, walk.scalar_read_end) {
                unread_counts.push(unread);
            } else {
                method_evidence.push(evidence);
                if evidence.has_methods() {
                    method_traces.push(methods::Trace {
                        evidence,
                        base,
                        read_end: walk.scalar_read_end,
                        changes,
                    });
                    // Count (2 bytes), then the first method header (8 bytes).
                    method_masks.extend(method_mask(changes, base + 10));
                }
            }
        }
        if matched.len() < 2 {
            continue;
        }
        fitted.multi_classes += 1;
        fitted.multi_fields += matched.len();
        for field in matched {
            access.push((u64::from(field.access.0), u64::from(field.access.1)));
            lengths.extend(
                field
                    .lengths
                    .into_iter()
                    .map(|(raw, value)| (u64::from(raw), u64::from(value))),
            );
        }
    }
    if fitted.multi_fields > 0 {
        fitted.access = fit_one_masked(&access, 16, u64::from(FIELD_FLAGS));
        fitted.attribute_length = fit_one(&lengths, 32);
    }
    let mut methods = methods::fit(&method_evidence);
    methods.unread_counts = unread_counts;
    if method_masks.len() >= 2 && method_masks.windows(2).all(|pair| pair[0] == pair[1]) {
        methods.xor = method_masks.into_iter().next();
    }
    methods::refine(&mut methods, &method_traces);
    methods
}

fn method_mask(changes: &[Change], anchor: usize) -> Option<Mask> {
    let mut at_anchor = changes.iter().filter(|change| change.cursor == anchor + 1);
    let Kind::Rewrite { offset, old, new } = &at_anchor.next()?.kind else {
        return None;
    };
    if at_anchor.next().is_some() || old.is_empty() || old.len() != new.len() {
        return None;
    }
    Some(Mask {
        offset: offset.checked_sub(anchor)?,
        bytes: old.iter().zip(new).map(|(old, new)| old ^ new).collect(),
    })
}

fn field_swaps(changes: &[Change], anchor: usize) -> impl Iterator<Item = Swap> + '_ {
    changes.iter().filter_map(move |change| {
        // The last scalar byte reads two bytes ahead of itself.
        if change.cursor != anchor + 1 {
            return None;
        }
        let Kind::Swap { left, right, width } = change.kind else {
            return None;
        };
        Some(Swap {
            left: left.min(right).checked_sub(anchor)?,
            right: left.max(right).checked_sub(anchor)?,
            width,
        })
    })
}

/// The length before the parser's fixups: the inverse of `record::pool::utf8_length`.
pub(crate) fn before_fixups(length: u16) -> u16 {
    let value = length ^ ((length & 0x4000) << 1);
    if value & 0x200 == 0 {
        value.wrapping_add(0x400)
    } else {
        value
    }
}

pub(super) fn fit_one(pairs: &[(u64, u64)], width: u32) -> Fitted {
    fit_one_masked(pairs, width, (1 << width) - 1)
}

fn fit_one_masked(pairs: &[(u64, u64)], width: u32, output_mask: u64) -> Fitted {
    let solved = if pairs.is_empty() {
        None
    } else {
        solve_most_masked(pairs, width, output_mask)
    };
    let missed = solved.as_ref().map_or(0, |(_, missed)| *missed);
    Fitted {
        chain: solved.map(|(chain, _)| chain),
        pairs: pairs.len(),
        missed,
        largest: pairs.iter().map(|&(_, value)| value).max().unwrap_or(0),
    }
}

fn fit_each(by_variant: &BTreeMap<u8, Vec<(u64, u64)>>, width: u32) -> BTreeMap<u8, Fitted> {
    by_variant
        .iter()
        .map(|(&variant, pairs)| (variant, fit_one(pairs, width)))
        .collect()
}

/// Each output from the input word that a chain fits; the other word when both do
/// (the decoder reads the two words in either order).
fn fit_pair(standard: u8, seen: &[PairWords]) -> PairFormat {
    let fit_output = |output: usize, avoid: Option<usize>| {
        let mut sources = [0usize, 1];
        if avoid == Some(0) {
            sources.swap(0, 1);
        }
        for source in sources {
            let pairs: Vec<(u64, u64)> = seen
                .iter()
                .map(|(raw, value)| (u64::from(raw[source]), u64::from(value[output])))
                .collect();
            let fitted = fit_one(&pairs, 16);
            if fitted.chain.is_some() {
                return (source, fitted);
            }
        }
        (
            0,
            Fitted {
                chain: None,
                pairs: seen.len(),
                missed: 0,
                largest: 0,
            },
        )
    };
    let first = fit_output(0, None);
    let second = fit_output(1, Some(first.0));
    PairFormat {
        standard,
        outputs: [first, second],
    }
}

/// The parser's changes, put to the entries they were made at.
fn changes(records: &[(Walk, Vec<Change>)], fitted: &mut FittedPool) {
    let mut entry_masks: BTreeMap<(usize, Vec<u8>), usize> = BTreeMap::new();
    let mut keyed: BTreeMap<u16, Vec<Kind>> = BTreeMap::new();

    for (walk, record_changes) in records {
        for change in record_changes {
            if change.cursor > walk.end {
                continue;
            }
            // The entry the cursor is in: from one tag to the next.
            let index = walk
                .entries
                .partition_point(|entry| entry.start + ENTRY_PHASE <= change.cursor);
            let Some(entry) = index.checked_sub(1).map(|index| &walk.entries[index]) else {
                continue;
            };
            let relative = relative_to(&change.kind, entry.start);
            if change.cursor == entry.start + ENTRY_PHASE {
                if let Kind::Rewrite { offset, old, new } = relative {
                    let mask: Vec<u8> = old.iter().zip(&new).map(|(a, b)| a ^ b).collect();
                    *entry_masks.entry((offset, mask)).or_default() += 1;
                }
            } else if change.cursor >= entry.start + KEY_PHASE
                && let Some(variant) = entry.variant
            {
                let key = u16::from(entry.tag) << 8 | u16::from(variant);
                keyed.entry(key).or_default().push(relative);
            }
        }
    }

    // The whole mask is seen where it fits in the stream; the most common one is it.
    fitted.entry_xor = entry_masks
        .into_iter()
        .max_by_key(|((_, mask), count)| (*count, mask.len()))
        .map(|((offset, bytes), _)| Mask { offset, bytes });

    for (key, kinds) in keyed {
        keyed_changes(key, &kinds, fitted);
    }
}

fn relative_to(kind: &Kind, start: usize) -> Kind {
    match kind {
        Kind::Rewrite { offset, old, new } => Kind::Rewrite {
            offset: offset - start,
            old: old.clone(),
            new: new.clone(),
        },
        Kind::Swap { left, right, width } => Kind::Swap {
            left: left - start,
            right: right - start,
            width: *width,
        },
    }
}

/// The changes of one key: a swap, a xor (the same mask every time) and a
/// substitution (the same byte for the same byte).
fn keyed_changes(key: u16, kinds: &[Kind], fitted: &mut FittedPool) {
    let mut rewrites: Rewrites = BTreeMap::new();
    for kind in kinds {
        match kind {
            Kind::Swap { left, right, width } => {
                let swap = Swap {
                    left: *left,
                    right: *right,
                    width: *width,
                };
                match fitted.swaps.get(&key) {
                    Some(known) if *known != swap => fitted.problems.push(format!(
                        "key {key:#06x}: swaps differ: {known:?} and {swap:?}"
                    )),
                    _ => {
                        fitted.swaps.insert(key, swap);
                    }
                }
            }
            Kind::Rewrite { offset, old, new } => rewrites
                .entry((*offset, old.len()))
                .or_default()
                .push((old, new)),
        }
    }

    for ((offset, width), seen) in rewrites {
        let masks: Vec<Vec<u8>> = seen
            .iter()
            .map(|(old, new)| old.iter().zip(*new).map(|(a, b)| a ^ b).collect())
            .collect();
        if masks.windows(2).all(|pair| pair[0] == pair[1]) {
            fitted.xors.insert(
                key,
                Mask {
                    offset,
                    bytes: masks[0].clone(),
                },
            );
            continue;
        }
        let mut table = BTreeMap::new();
        let consistent = seen.iter().all(|(old, new)| {
            old.iter()
                .zip(*new)
                .all(|(a, b)| *table.entry(*a).or_insert(*b) == *b)
        });
        if consistent {
            fitted.substitutions.insert(
                key,
                Substitution {
                    offset,
                    width,
                    seen: table,
                },
            );
        } else {
            fitted.problems.push(format!(
                "key {key:#06x}: a change at {offset:#x} of {width} bytes is neither a xor nor a substitution"
            ));
        }
    }
}

/// Standard tags with custom ones in the format's `tags` table, by its key names.
pub const TAG_NAMES: [(&str, u8); 7] = [
    ("utf8", UTF8),
    ("integer", INTEGER),
    ("float", FLOAT),
    ("long", LONG),
    ("double", DOUBLE),
    ("class", CLASS),
    ("string", STRING),
];

#[cfg(test)]
mod tests {
    use super::{Change, Kind, Mask, Swap, field_swaps, method_mask};

    #[test]
    fn method_mask_rejects_ambiguous_events() {
        let event = Change {
            cursor: 101,
            kind: Kind::Rewrite {
                offset: 140,
                old: vec![0x11, 0x22],
                new: vec![0x55, 0x44],
            },
        };
        assert_eq!(
            method_mask(std::slice::from_ref(&event), 100),
            Some(Mask {
                offset: 40,
                bytes: vec![0x44, 0x66]
            })
        );
        assert!(method_mask(&[event.clone(), event], 100).is_none());
    }

    #[test]
    fn field_swap_uses_the_header_anchor_and_ignores_other_phases() {
        let changes = [
            Change {
                cursor: 100,
                kind: Kind::Swap {
                    left: 140,
                    right: 180,
                    width: 7,
                },
            },
            Change {
                cursor: 101,
                kind: Kind::Swap {
                    left: 180,
                    right: 140,
                    width: 7,
                },
            },
        ];
        assert_eq!(
            field_swaps(&changes, 100).collect::<Vec<_>>(),
            [Swap {
                left: 40,
                right: 80,
                width: 7
            }]
        );
    }
}
