//! Match fields by pool indices and validate the entire field section before using it.

use std::collections::BTreeMap;

use super::{Chain, methods::Evidence};
use crate::record::pool::UTF8;
use crate::record::{FIELD_FLAGS, Pool};

#[derive(Clone, Debug)]
pub(super) struct Section {
    raw: Vec<u8>,
    reference: BTreeMap<(u16, u16), Field>,
    pub methods: Option<Evidence>,
}

#[derive(Clone, Debug)]
struct Field {
    flags: u16,
    attributes: BTreeMap<u16, Vec<u8>>,
}

#[derive(Clone, Debug)]
pub(super) struct Matched {
    pub access: (u16, u16),
    pub lengths: Vec<(u32, u32)>,
}

impl Section {
    pub fn byte_len(&self) -> usize {
        self.raw.len()
    }

    pub fn from_reference(raw: &[u8], plain: &[u8], pool: &Pool) -> Option<Self> {
        let mut cursor = plain;
        let count = word(&mut cursor)?;
        let mut reference = BTreeMap::new();
        for _ in 0..count {
            let flags = word(&mut cursor)? & FIELD_FLAGS;
            let name = word(&mut cursor)?;
            let descriptor = word(&mut cursor)?;
            pool.check(name, UTF8).ok()?;
            pool.check(descriptor, UTF8).ok()?;
            let count = word(&mut cursor)?;
            let mut attributes = BTreeMap::new();
            for _ in 0..count {
                let name = word(&mut cursor)?;
                pool.check(name, UTF8).ok()?;
                let length = usize::try_from(dword(&mut cursor)?).ok()?;
                let payload = take(&mut cursor, length)?.to_vec();
                if attributes.insert(name, payload).is_some() {
                    return None;
                }
            }
            if reference
                .insert((name, descriptor), Field { flags, attributes })
                .is_some()
            {
                return None;
            }
        }
        let (raw, remaining) = raw.split_at_checked(plain.len() - cursor.len())?;
        Some(Self {
            raw: raw.to_vec(),
            reference,
            methods: Evidence::from_slices(remaining, cursor, pool),
        })
    }

    pub fn match_all(
        &self,
        count: &Chain,
        attributes: &Chain,
        descriptor: &Chain,
        name: &Chain,
        attribute_name: Option<&Chain>,
    ) -> Option<Vec<Matched>> {
        let mut cursor = self.raw.as_slice();
        if usize::from(apply(count, word(&mut cursor)?)?) != self.reference.len() {
            return None;
        }
        let mut reference = self.reference.iter().collect::<BTreeMap<_, _>>();
        let mut matched = Vec::new();
        for _ in 0..self.reference.len() {
            let attribute_count = usize::from(apply(attributes, word(&mut cursor)?)?);
            let descriptor = apply(descriptor, word(&mut cursor)?)?;
            let name = apply(name, word(&mut cursor)?)?;
            let field = reference.remove(&(name, descriptor))?;
            if attribute_count != field.attributes.len() {
                return None;
            }
            let access = (word(&mut cursor)?, field.flags);
            let mut lengths = Vec::new();
            let mut expected = field.attributes.iter().collect::<BTreeMap<_, _>>();
            for _ in 0..attribute_count {
                let raw_length = dword(&mut cursor)?;
                let name = apply(attribute_name?, word(&mut cursor)?)?;
                let payload = expected.remove(&name)?;
                if take(&mut cursor, payload.len())? != payload.as_slice() {
                    return None;
                }
                if !payload.is_empty() {
                    lengths.push((raw_length, u32::try_from(payload.len()).ok()?));
                }
            }
            matched.push(Matched { access, lengths });
        }
        cursor.is_empty().then_some(matched)
    }
}

fn apply(chain: &Chain, raw: u16) -> Option<u16> {
    u16::try_from(chain.apply(u64::from(raw))).ok()
}

fn take<'a>(cursor: &mut &'a [u8], size: usize) -> Option<&'a [u8]> {
    let (value, remaining) = cursor.split_at_checked(size)?;
    *cursor = remaining;
    Some(value)
}

fn word(cursor: &mut &[u8]) -> Option<u16> {
    Some(u16::from_be_bytes(take(cursor, 2)?.try_into().ok()?))
}

fn dword(cursor: &mut &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(take(cursor, 4)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::{Pool, Section};
    use crate::fit::solve;
    use crate::record::pool::Entry;

    #[test]
    fn matches_reordered_fields_and_rejects_partial_or_duplicate_matches() {
        // Two fields with the same name and different descriptors; the second has an attribute.
        let plain = [2_u16, 1, 1, 2, 0, 0x10, 1, 3, 1, 4, 0, 2, 0x1234]
            .into_iter()
            .flat_map(u16::to_be_bytes)
            .collect::<Vec<_>>();
        let mut raw = [
            2_u16, 1, 3, 1, 0xaaaa, 0xabcd, 0x1122, 4, 0x1234, 0, 2, 1, 0xbbbb,
        ]
        .into_iter()
        .flat_map(u16::to_be_bytes)
        .collect::<Vec<_>>();
        let pool = Pool(vec![
            Entry::Empty,
            Entry::Utf8(b"field".to_vec()),
            Entry::Utf8(b"I".to_vec()),
            Entry::Utf8(b"J".to_vec()),
            Entry::Utf8(b"ConstantValue".to_vec()),
        ]);
        let identity = solve(&[(0, 0), (1, 1)], 16).unwrap();
        let matched = |raw: &[u8]| {
            Section::from_reference(raw, &plain, &pool)?.match_all(
                &identity,
                &identity,
                &identity,
                &identity,
                Some(&identity),
            )
        };
        let fields = matched(&raw).unwrap();
        assert_eq!(
            fields.iter().map(|field| field.access).collect::<Vec<_>>(),
            [(0xaaaa, 0x10), (0xbbbb, 1)]
        );
        assert_eq!(fields[0].lengths, [(0xabcd_1122, 2)]);
        assert!(matched(&raw[..raw.len() - 1]).is_none());
        raw[17] ^= 1;
        assert!(matched(&raw).is_none());
        raw[17] ^= 1;
        raw[21] = 3;
        assert!(matched(&raw).is_none());
    }

    #[test]
    fn finds_method_count_after_a_field_attribute() {
        let fields = [1_u16, 1, 1, 2, 1, 3, 0, 2, 0x1234, 7];
        let record = [1_u16, 1, 2, 1, 1, 0, 2, 3, 0x1234, 9];
        let plain = fields
            .into_iter()
            .flat_map(u16::to_be_bytes)
            .collect::<Vec<_>>();
        let raw = record
            .into_iter()
            .flat_map(u16::to_be_bytes)
            .collect::<Vec<_>>();
        let pool = Pool(vec![
            Entry::Empty,
            Entry::Utf8(b"field".to_vec()),
            Entry::Utf8(b"I".to_vec()),
            Entry::Utf8(b"ConstantValue".to_vec()),
        ]);
        let section = Section::from_reference(&raw, &plain, &pool).unwrap();
        let found = super::super::methods::fit(&[section.methods.as_ref().unwrap()]);
        assert_eq!(section.byte_len(), 18);
        assert_eq!(found.count.chain.unwrap().apply(9), 7);
    }
}
