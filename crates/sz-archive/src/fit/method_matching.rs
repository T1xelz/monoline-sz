//! Align a complete method table using repeated header-adjacent XOR events.

use std::collections::BTreeMap;

use super::events::{Change, Kind};
use super::method_reference::{Attribute, Method};
use super::methods::FittedMethods;
use super::pool::Mask;
use super::{Chain, code_size};

#[derive(Clone, Debug)]
pub(super) struct Table {
    raw: Vec<u8>,
    reference: BTreeMap<(u16, u16), Method>,
}

pub(super) struct Matched<'a> {
    pub flags: (u16, u16),
    pub single_attribute: Option<(&'a [u8], &'a Attribute, bool)>,
}

impl Table {
    pub fn new(raw: &[u8], reference: BTreeMap<(u16, u16), Method>) -> Self {
        Self {
            raw: raw.to_vec(),
            reference,
        }
    }

    pub fn match_all(
        &self,
        base: usize,
        read_end: Option<usize>,
        changes: &[Change],
        fitted: &FittedMethods,
    ) -> Option<Vec<Matched<'_>>> {
        let count = fitted.count.chain.as_ref()?;
        let name = fitted.name.chain.as_ref()?;
        let descriptor = fitted.descriptor.chain.as_ref()?;
        let attributes = fitted.attributes.chain.as_ref()?;
        let xor = fitted.xor.as_ref()?;
        if usize::from(apply(count, word(&self.raw, 0)?)?) != self.reference.len() {
            return None;
        }
        let anchors = anchors(base, self.raw.len(), changes, xor);
        if anchors.len() != self.reference.len()
            || anchors.first() != Some(&10)
            || !anchors.windows(2).all(|pair| pair[0] < pair[1])
            || read_end.is_some_and(|read_end| {
                anchors
                    .last()
                    .is_some_and(|last| base + last + 2 > read_end)
            })
        {
            return None;
        }
        let mut reference = self.reference.iter().collect::<BTreeMap<_, _>>();
        let mut found = Vec::new();
        for (index, &end) in anchors.iter().enumerate() {
            let header = self.raw.get(end.checked_sub(8)?..end)?;
            let name = apply(name, word(header, 6)?)?;
            let descriptor = apply(descriptor, word(header, 2)?)?;
            let expected = reference.remove(&(name, descriptor))?;
            let count = apply(attributes, word(header, 0)?)?;
            if count != expected.attributes {
                return None;
            }
            let next = anchors.get(index + 1).copied();
            let limit = next.map_or(Some(self.raw.len()), |next| next.checked_sub(8))?;
            let body = self.raw.get(end..limit)?;
            if body.len() < usize::from(count) * 6
                || (next.is_some() && count == 0 && !body.is_empty())
            {
                return None;
            }
            if let Some((attribute, chain)) =
                expected.single().zip(fitted.attribute_name.chain.as_ref())
                && apply(chain, word(body, 0)?)? != attribute.name
            {
                return None;
            }
            found.push(Matched {
                flags: (word(header, 4)?, expected.flags),
                single_attribute: expected
                    .single()
                    .map(|attribute| (body, attribute, next.is_some())),
            });
        }
        Some(found)
    }

    pub fn match_sequential(
        &self,
        base: usize,
        read_end: Option<usize>,
        changes: &[Change],
        fitted: &FittedMethods,
    ) -> Option<Vec<Matched<'_>>> {
        let count = fitted.count.chain.as_ref()?;
        let name = fitted.name.chain.as_ref()?;
        let descriptor = fitted.descriptor.chain.as_ref()?;
        let attributes = fitted.attributes.chain.as_ref()?;
        let xor = fitted.xor.as_ref()?;
        if usize::from(apply(count, word(&self.raw, 0)?)?) != self.reference.len() {
            return None;
        }
        let observed = anchors(base, self.raw.len(), changes, xor);
        let mut reference = self.reference.iter().collect::<BTreeMap<_, _>>();
        let mut cursor = 2;
        let mut confirmed = Vec::new();
        let mut found = Vec::new();
        for _ in 0..self.reference.len() {
            let end = cursor + 8;
            if read_end.is_some_and(|read_end| base + end + 2 > read_end) {
                return None;
            }
            let header = self.raw.get(cursor..end)?;
            let key = (
                apply(name, word(header, 6)?)?,
                apply(descriptor, word(header, 2)?)?,
            );
            let expected = reference.remove(&key)?;
            if apply(attributes, word(header, 0)?)? != expected.attributes {
                return None;
            }
            cursor = end + verify_attributes(self.raw.get(end..)?, expected, fitted)?;
            confirmed.push(end);
            found.push(Matched {
                flags: (word(header, 4)?, expected.flags),
                single_attribute: None,
            });
        }
        self.raw.get(cursor..cursor + 2)?;
        observed
            .iter()
            .all(|anchor| confirmed.binary_search(anchor).is_ok())
            .then_some(found)
    }
}

fn verify_attributes(raw: &[u8], method: &Method, fitted: &FittedMethods) -> Option<usize> {
    if method.attributes == 0 {
        return Some(0);
    }
    let name = fitted.attribute_name.chain.as_ref()?;
    let length = fitted.attribute_length.chain.as_ref()?;
    let mut remaining = method
        .attribute_entries
        .iter()
        .map(|attribute| (attribute.name, attribute))
        .collect::<BTreeMap<_, _>>();
    let mut cursor = 0;
    for _ in 0..method.attributes {
        let header = raw.get(cursor..cursor + 6)?;
        let attribute = remaining.remove(&apply(name, word(header, 0)?)?)?;
        let encoded = u32::from_be_bytes(header[2..6].try_into().ok()?);
        let length = usize::try_from(length.apply(u64::from(encoded))).ok()?;
        let start = cursor + 6;
        let end = start.checked_add(length)?;
        let payload = raw.get(start..end)?;
        if attribute.is_code {
            code_size::observe(payload, &attribute.payload)?;
        } else if payload != attribute.payload {
            return None;
        }
        cursor = end;
    }
    Some(cursor)
}

fn anchors(base: usize, raw_len: usize, changes: &[Change], xor: &Mask) -> Vec<usize> {
    changes
        .iter()
        .enumerate()
        .filter_map(|(index, change)| {
            let end = change.cursor.checked_sub(1)?;
            let relative = end.checked_sub(base)?;
            let Kind::Rewrite { offset, old, new } = &change.kind else {
                return None;
            };
            if relative < 10
                || end.checked_add(xor.offset)? != *offset
                || old.len() != xor.bytes.len()
                || old.len() != new.len()
                || offset.checked_sub(base)?.checked_add(old.len())? > raw_len
                || index
                    .checked_sub(1)
                    .and_then(|index| changes.get(index))
                    .is_some_and(|other| other.cursor == change.cursor)
                || changes
                    .get(index + 1)
                    .is_some_and(|other| other.cursor == change.cursor)
            {
                return None;
            }
            old.iter()
                .zip(new)
                .zip(&xor.bytes)
                .all(|((&old, &new), &expected)| old ^ new == expected)
                .then_some(relative)
        })
        .collect()
}

fn apply(chain: &Chain, raw: u16) -> Option<u16> {
    u16::try_from(chain.apply(u64::from(raw))).ok()
}

fn word(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::{Attribute, Change, Kind, Mask, Method, Table};
    use crate::fit::{methods, solve};

    fn event(end: usize) -> Change {
        Change {
            cursor: end + 1,
            kind: Kind::Rewrite {
                offset: end + 3,
                old: vec![0x10],
                new: vec![0x01],
            },
        }
    }

    #[test]
    fn adjacent_verified_headers_bound_the_first_attribute() {
        let xor = Mask {
            offset: 3,
            bytes: vec![0x11],
        };
        let mut fitted = methods::fit(&[]);
        let identity = solve(&[(0, 0), (1, 1)], 16);
        for field in [
            &mut fitted.count,
            &mut fitted.attributes,
            &mut fitted.name,
            &mut fitted.descriptor,
            &mut fitted.attribute_name,
        ] {
            field.chain = identity.clone();
        }
        fitted.xor = Some(xor);
        fitted.attribute_length.chain = solve(&[(0x3210, 2)], 32);
        let raw: Vec<_> = [
            2_u16, 1, 2, 0xabcd, 1, 3, 0, 0x3210, 0xcafe, 0, 4, 0x1234, 1, 0, 0,
        ]
        .into_iter()
        .flat_map(u16::to_be_bytes)
        .collect();
        let table = Table::new(
            &raw,
            [
                (
                    (1, 4),
                    Method {
                        flags: 4,
                        attributes: 0,
                        attribute_entries: vec![],
                    },
                ),
                (
                    (1, 2),
                    Method {
                        flags: 1,
                        attributes: 1,
                        attribute_entries: vec![Attribute {
                            name: 3,
                            is_code: false,
                            payload: vec![0xca, 0xfe],
                        }],
                    },
                ),
            ]
            .into(),
        );
        let changes = [event(110), event(126)];
        let matched = table.match_all(100, Some(128), &changes, &fitted).unwrap();
        let (body, _, bounded) = matched[0].single_attribute.unwrap();
        assert!(bounded);
        assert_eq!(&body[6..], &[0xca, 0xfe]);
        assert_eq!(matched[1].flags, (0x1234, 4));
        assert!(table.match_all(100, Some(127), &changes, &fitted).is_none());
        assert!(
            table
                .match_all(100, Some(128), &changes[..1], &fitted)
                .is_none()
        );
        let sequential = table
            .match_sequential(100, Some(128), &changes[..1], &fitted)
            .unwrap();
        assert_eq!(
            sequential
                .iter()
                .map(|method| method.flags)
                .collect::<Vec<_>>(),
            [(0xabcd, 1), (0x1234, 4)]
        );
        assert!(
            table
                .match_sequential(100, Some(128), &[event(110), event(120)], &fitted)
                .is_none()
        );
        let mut damaged = table.clone();
        damaged.raw[17] ^= 0x80;
        assert!(
            damaged
                .match_sequential(100, Some(128), &changes[..1], &fitted)
                .is_none()
        );
        assert!(
            table
                .match_all(
                    100,
                    Some(128),
                    &[event(110), event(120), event(126)],
                    &fitted
                )
                .is_none()
        );
    }
}
