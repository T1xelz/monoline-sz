//! Fit method counts and method headers when only one pairing is possible.

use super::pool::{Fitted, Mask, fit_one};
use crate::record::Pool;
use crate::record::pool::UTF8;

#[derive(Clone, Debug)]
pub(super) struct Evidence {
    count: (u16, u16),
    single: Option<[(u16, u16); 4]>,
    attribute: Option<Attribute>,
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
    pub xor: Option<Mask>,
}

impl Evidence {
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
            count,
            single,
            attribute,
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
        let size = u32::from_be_bytes(payload.get(4..8)?.try_into().ok()?);
        let stack = u16::from_le_bytes(raw.get(12..14)?.try_into().ok()?);
        if size == 0
            || size.checked_add(12)? > length
            || stack & 63 != 0
            || stack >> 6 > word(payload, 0)?
        {
            return None;
        }
        return Some(Attribute {
            name: name_pair,
            length: None,
            max_locals: Some((word(raw, 10)?, word(payload, 2)?)),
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
    FittedMethods {
        count: fit_one(&counts, 16),
        attributes,
        descriptor,
        flags,
        name,
        attribute_name: fit_one(&attribute_names, 16),
        attribute_length: fit_one(&attribute_lengths, 32),
        code_max_locals: fit_one(&locals, 16),
        xor: None,
    }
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
