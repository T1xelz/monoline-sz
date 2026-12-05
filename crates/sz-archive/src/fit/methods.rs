//! Fit method counts and method headers when only one pairing is possible.

use std::collections::BTreeSet;

use super::events::Change;
use super::method_matching::Table;
use super::method_reference;
use super::pool::{Fitted, Mask, fit_one};
use super::solve;
use crate::record::Pool;
use crate::record::pool::UTF8;
use crate::{Error, Result};

#[derive(Clone, Debug)]
pub(super) struct Evidence {
    owner: Option<String>,
    count: (u16, u16),
    single: Option<[(u16, u16); 4]>,
    attribute: Option<Attribute>,
    multiple: Option<Table>,
}

#[derive(Clone, Debug)]
struct Attribute {
    name: (u16, u16),
    length: Option<(u32, u32)>,
    max_locals: Option<(u16, u16)>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct FittedMethods {
    pub count: Fitted,
    pub attributes: Fitted,
    pub descriptor: Fitted,
    pub flags: Fitted,
    pub name: Fitted,
    pub attribute_name: Fitted,
    pub attribute_length: Fitted,
    pub code_max_locals: Fitted,
    pub code_size: Fitted,
    pub xor: Option<Mask>,
    pub multi_classes: usize,
    pub multi_methods: usize,
    pub sequential_classes: usize,
    pub sequential_methods: usize,
    pub count_mismatches: Vec<CountMismatch>,
    pub flag_pairs: BTreeSet<(u64, u64)>,
    pub flag_observations: usize,
    pub unread_counts: Vec<UnreadCount>,
}

impl FittedMethods {
    /// Fit a candidate using only earlier observations and check it on these records.
    ///
    /// # Errors
    /// The training observations have no exact candidate, or the current trace
    /// did not yield any method flags to check independently.
    pub fn verify_flags(&mut self, training: &BTreeSet<(u16, u16)>) -> Result<()> {
        if training.is_empty() || self.flag_pairs.is_empty() {
            return Err(Error::Record(
                "method flag verification needs training and holdout observations".into(),
            ));
        }
        let pairs: Vec<_> = training
            .iter()
            .map(|&(raw, value)| (u64::from(raw), u64::from(value)))
            .collect();
        let chain = solve(&pairs, 16).ok_or_else(|| {
            Error::Record("no method flag formula fits every training observation".into())
        })?;
        let missed = self
            .flag_pairs
            .iter()
            .filter(|&&(raw, expected)| chain.apply(raw) != expected)
            .count();
        self.flags = Fitted {
            chain: Some(chain),
            pairs: self.flag_pairs.len(),
            missed,
            largest: self
                .flag_pairs
                .iter()
                .map(|&(_, value)| value)
                .max()
                .unwrap_or_default(),
        };
        Ok(())
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct UnreadCount {
    pub class: Option<String>,
    pub offset: usize,
    pub read_end: usize,
}

pub(super) struct Trace<'a> {
    pub evidence: &'a Evidence,
    pub base: usize,
    pub read_end: Option<usize>,
    pub changes: &'a [Change],
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct CountMismatch {
    pub class: Option<String>,
    pub raw: u16,
    pub expected: u16,
    pub decoded: u64,
}

impl Evidence {
    pub fn unread_count(&self, base: usize, read_end: Option<usize>) -> Option<UnreadCount> {
        let read_end = read_end?;
        // The second scalar byte reads two extra bytes from the stream.
        (read_end < base + 4).then(|| UnreadCount {
            class: self.owner.clone(),
            offset: base,
            read_end,
        })
    }

    pub fn has_methods(&self) -> bool {
        self.count.1 != 0
    }

    pub fn from_slices(raw: &[u8], plain: &[u8], pool: &Pool) -> Option<Self> {
        let count = (word(raw, 0)?, word(plain, 0)?);
        let single = if count.1 == 1 {
            let name = word(plain, 4)?;
            let descriptor = word(plain, 6)?;
            pool.check(name, UTF8).ok()?;
            pool.check(descriptor, UTF8).ok()?;
            Some([
                (word(raw, 2)?, word(plain, 8)?),
                (word(raw, 4)?, descriptor),
                (word(raw, 6)?, word(plain, 2)?),
                (word(raw, 8)?, name),
            ])
        } else {
            None
        };
        let attribute = if single.is_some_and(|header| header[0].1 == 1) {
            attribute(raw.get(10..)?, plain.get(10..)?, pool)
        } else {
            None
        };
        Some(Self {
            owner: pool
                .class(2)
                .and_then(|index| pool.utf8(index))
                .ok()
                .map(|name| String::from_utf8_lossy(name).into_owned()),
            count,
            single,
            attribute,
            multiple: if count.1 > 1 {
                method_reference::read(plain, pool).map(|reference| Table::new(raw, reference))
            } else {
                None
            },
        })
    }
}

fn attribute(raw: &[u8], plain: &[u8], pool: &Pool) -> Option<Attribute> {
    let name = word(plain, 0)?;
    let length = u32::from_be_bytes(plain.get(2..6)?.try_into().ok()?);
    let end = usize::try_from(length).ok()?.checked_add(6)?;
    let payload = plain.get(6..end)?;
    let name_pair = (word(raw, 0)?, name);
    if pool.utf8(name).ok()? == b"Code" {
        return Some(Attribute {
            name: name_pair,
            length: None,
            max_locals: Some(code_locals(raw.get(6..)?, payload)?),
        });
    }
    if length == 0 || raw.get(6..end)? != payload {
        return None;
    }
    Some(Attribute {
        name: name_pair,
        length: Some((u32::from_be_bytes(raw.get(2..6)?.try_into().ok()?), length)),
        max_locals: None,
    })
}

fn code_locals(raw: &[u8], plain: &[u8]) -> Option<(u16, u16)> {
    let size = u32::from_be_bytes(plain.get(4..8)?.try_into().ok()?);
    let stack = u16::from_le_bytes(raw.get(6..8)?.try_into().ok()?);
    if size == 0
        || usize::try_from(size).ok()?.checked_add(12)? > plain.len()
        || stack & 63 != 0
        || stack >> 6 > word(plain, 0)?
    {
        return None;
    }
    Some((word(raw, 4)?, word(plain, 2)?))
}

pub(super) fn fit(evidence: &[&Evidence]) -> FittedMethods {
    let widen = |(raw, plain)| (u64::from(raw), u64::from(plain));
    let mut counts = Vec::new();
    let mut headers: [Vec<_>; 4] = Default::default();
    let mut attribute_names = Vec::new();
    let mut attribute_lengths = Vec::new();
    let mut locals = Vec::new();
    for evidence in evidence {
        counts.push(widen(evidence.count));
        if let Some(single) = evidence.single {
            for (pairs, word) in headers.iter_mut().zip(single) {
                pairs.push(widen(word));
            }
        }
        if let Some(attribute) = &evidence.attribute {
            attribute_names.push(widen(attribute.name));
            attribute_lengths.extend(
                attribute
                    .length
                    .map(|(raw, plain)| (u64::from(raw), u64::from(plain))),
            );
            locals.extend(attribute.max_locals.map(widen));
        }
    }
    let [attributes, descriptor, flags, name] = headers.map(|pairs| fit_one(&pairs, 16));
    let count = fit_one(&counts, 16);
    let count_mismatches = evidence
        .iter()
        .filter_map(|entry| {
            let (raw, expected) = entry.count;
            let decoded = count.chain.as_ref()?.apply(u64::from(raw));
            (decoded != u64::from(expected)).then(|| CountMismatch {
                class: entry.owner.clone(),
                raw,
                expected,
                decoded,
            })
        })
        .collect();
    FittedMethods {
        count,
        attributes,
        descriptor,
        flags,
        name,
        attribute_name: fit_one(&attribute_names, 16),
        attribute_length: fit_one(&attribute_lengths, 32),
        code_max_locals: fit_one(&locals, 16),
        code_size: fit_one(&[], 32),
        xor: None,
        multi_classes: 0,
        multi_methods: 0,
        sequential_classes: 0,
        sequential_methods: 0,
        count_mismatches,
        flag_pairs: BTreeSet::new(),
        flag_observations: 0,
        unread_counts: Vec::new(),
    }
}

pub(super) fn refine(fitted: &mut FittedMethods, traces: &[Trace<'_>]) {
    let widen = |(raw, plain)| (u64::from(raw), u64::from(plain));
    let mut flags = Vec::new();
    let mut lengths = Vec::new();
    let mut locals = Vec::new();
    let mut code_sizes = Vec::new();
    let mut additional = Vec::new();
    for &Trace {
        evidence,
        base,
        read_end,
        changes,
    } in traces
    {
        flags.extend(evidence.single.map(|words| widen(words[2])));
        if let Some(attribute) = &evidence.attribute {
            lengths.extend(
                attribute
                    .length
                    .map(|(raw, plain)| (u64::from(raw), u64::from(plain))),
            );
            locals.extend(attribute.max_locals.map(widen));
        }
        let Some(table) = &evidence.multiple else {
            continue;
        };
        let Some(matched) = table.match_all(base, read_end, changes, fitted) else {
            additional.push((table, base, read_end, changes));
            continue;
        };
        fitted.multi_classes += 1;
        fitted.multi_methods += matched.len();
        for method in matched {
            flags.push(widen(method.flags));
            let Some((raw, attribute, bounded)) = method.single_attribute else {
                continue;
            };
            let Some(payload) = raw.get(6..) else {
                continue;
            };
            let length = if attribute.is_code {
                let Some(pair) = code_locals(payload, &attribute.payload) else {
                    continue;
                };
                locals.push(widen(pair));
                if bounded
                    && let Some(size) = super::code_size::observe(payload, &attribute.payload)
                {
                    code_sizes.push((u64::from(size.0), u64::from(size.1)));
                }
                (bounded && payload.len() >= 12).then_some(payload.len())
            } else {
                let length = attribute.payload.len();
                ((bounded || length > 0)
                    && payload.get(..length) == Some(attribute.payload.as_slice())
                    && (!bounded || payload.len() == length))
                    .then_some(length)
            };
            if let Some(length) = length {
                let Ok(word) = <[u8; 4]>::try_from(&raw[2..6]) else {
                    continue;
                };
                lengths.push((u64::from(u32::from_be_bytes(word)), length as u64));
            }
        }
    }
    if fitted.multi_classes > 0 {
        fitted.attribute_length = fit_one(&lengths, 32);
        fitted.code_max_locals = fit_one(&locals, 16);
        fitted.code_size = fit_one(&code_sizes, 32);
    }
    for (table, base, read_end, changes) in additional {
        if let Some(matched) = table.match_sequential(base, read_end, changes, fitted) {
            fitted.sequential_classes += 1;
            fitted.sequential_methods += matched.len();
            flags.extend(matched.into_iter().map(|method| widen(method.flags)));
        }
    }
    fitted.flag_observations = flags.len();
    fitted.flag_pairs = flags.into_iter().collect();
    let distinct: Vec<_> = fitted.flag_pairs.iter().copied().collect();
    fitted.flags = fit_one(&distinct, 16);
}

fn word(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::{Evidence, Pool, attribute, fit};
    use crate::record::pool::Entry;

    #[test]
    fn holdout_flags_are_checked_without_refitting() {
        let mut fitted = fit(&[]);
        let training = [(0, 0), (1, 1)].into();
        fitted.flag_pairs = [(2, 2), (3, 5)].into();
        fitted.verify_flags(&training).unwrap();
        assert_eq!(fitted.flags.missed, 1);
        assert_eq!(fitted.flags.chain.unwrap().apply(3), 3);
    }

    #[test]
    fn code_contributes_locals_but_not_transformed_length() {
        let pool = Pool(vec![Entry::Empty, Entry::Utf8(b"Code".to_vec())]);
        let plain = [0, 1, 0, 0, 0, 13, 0, 1, 0, 2, 0, 0, 0, 1, 0xb1, 0, 0, 0, 0];
        let mut raw = [0x12, 0x34, 0, 0, 0, 0, 0, 0, 0, 0, 0x56, 0x78, 64, 0];
        let evidence = attribute(&raw, &plain, &pool).unwrap();
        assert_eq!(evidence.name, (0x1234, 1));
        assert_eq!(evidence.max_locals, Some((0x5678, 2)));
        assert!(evidence.length.is_none());
        raw[12] = 65;
        assert!(attribute(&raw, &plain, &pool).is_none());
    }

    #[test]
    fn fits_singleton_headers_and_counts_all_aligned_tables() {
        let pool = Pool(vec![
            Entry::Empty,
            Entry::Utf8(b"method".to_vec()),
            Entry::Utf8(b"()V".to_vec()),
            Entry::Class(1),
        ]);
        let raw = [0x12, 0x35, 0xab, 0xcd, 0x03, 0x45, 0xbb, 0xbb, 0x56, 0x78];
        let mut plain = [0, 1, 0x10, 0x21, 0, 1, 0, 2, 0, 3];
        let single = Evidence::from_slices(&raw, &plain, &pool).unwrap();
        let unread = single.unread_count(0x63e, Some(0x61e)).unwrap();
        assert_eq!((unread.offset, unread.read_end), (0x63e, 0x61e));
        assert!(single.unread_count(0x63e, Some(0x642)).is_none());
        assert!(Evidence::from_slices(&raw[..9], &plain, &pool).is_none());
        plain[7] = 3;
        assert!(Evidence::from_slices(&raw, &plain, &pool).is_none());

        let empty = Evidence::from_slices(&[0x12, 0x34], &[0, 0], &pool).unwrap();
        let multiple = Evidence::from_slices(&[0x12, 0x36], &[0, 2], &pool).unwrap();
        let fitted = fit(&[&empty, &single, &multiple]);
        assert_eq!(fitted.count.pairs, 3);
        assert_eq!(fitted.count.chain.unwrap().apply(0x1237), 3);
        for (fitted, raw, expected) in [
            (fitted.attributes, 0xabcd, 3),
            (fitted.descriptor, 0x0345, 2),
            (fitted.flags, 0xbbbb, 0x1021),
            (fitted.name, 0x5678, 1),
        ] {
            assert_eq!(fitted.pairs, 1);
            assert_eq!(fitted.chain.unwrap().apply(raw), expected);
        }
    }

    #[test]
    fn fits_only_complete_matching_non_code_attributes() {
        let pool = Pool(vec![
            Entry::Empty,
            Entry::Utf8(b"method".to_vec()),
            Entry::Utf8(b"()V".to_vec()),
            Entry::Utf8(b"Signature".to_vec()),
            Entry::Utf8(b"Code".to_vec()),
        ]);
        let raw = [
            0, 1, 0, 1, 0, 2, 4, 1, 0, 1, 0x11, 0x22, 0x89, 0xab, 0xcd, 0xef, 0, 2,
        ];
        let mut plain = [0, 1, 4, 1, 0, 1, 0, 2, 0, 1, 0, 3, 0, 0, 0, 2, 0, 2];
        let evidence = |raw: &[u8], plain: &[u8]| Evidence::from_slices(raw, plain, &pool).unwrap();
        let fitted = fit(&[&evidence(&raw, &plain)]);
        assert_eq!(fitted.attribute_name.chain.unwrap().apply(0x1122), 3);
        assert_eq!(fitted.attribute_length.chain.unwrap().apply(0x89ab_cdef), 2);
        assert!(evidence(&raw[..17], &plain).attribute.is_none());
        plain[17] = 3;
        assert!(evidence(&raw, &plain).attribute.is_none());
        plain[17] = 2;
        plain[15] = 0;
        assert!(evidence(&raw, &plain).attribute.is_none());
        plain[15] = 2;
        plain[11] = 4;
        assert!(evidence(&raw, &plain).attribute.is_none());
    }
}
