//! Read the standard method table for order-independent record comparison.

use std::collections::{BTreeMap, BTreeSet};

use crate::record::Pool;

#[derive(Clone, Debug)]
pub(super) struct Method {
    pub flags: u16,
    pub attributes: u16,
    pub single: Option<Attribute>,
}

#[derive(Clone, Debug)]
pub(super) struct Attribute {
    pub name: u16,
    pub is_code: bool,
    pub payload: Vec<u8>,
}

pub(super) fn read(plain: &[u8], pool: &Pool) -> Option<BTreeMap<(u16, u16), Method>> {
    let mut cursor = plain;
    let count = word(&mut cursor)?;
    let mut methods = BTreeMap::new();
    let mut identities = BTreeSet::new();
    for _ in 0..count {
        let flags = word(&mut cursor)?;
        let name = word(&mut cursor)?;
        let descriptor = word(&mut cursor)?;
        if !identities.insert((pool.utf8(name).ok()?, pool.utf8(descriptor).ok()?)) {
            return None;
        }
        let attributes = word(&mut cursor)?;
        let mut names = BTreeSet::new();
        let mut single = None;
        for _ in 0..attributes {
            let name = word(&mut cursor)?;
            let text = pool.utf8(name).ok()?;
            if !names.insert(text) {
                return None;
            }
            let length =
                usize::try_from(u32::from_be_bytes(take(&mut cursor, 4)?.try_into().ok()?)).ok()?;
            let payload = take(&mut cursor, length)?;
            if attributes == 1 {
                single = Some(Attribute {
                    name,
                    is_code: text == b"Code",
                    payload: payload.to_vec(),
                });
            }
        }
        methods.insert(
            (name, descriptor),
            Method {
                flags,
                attributes,
                single,
            },
        );
    }
    Some(methods)
}

fn take<'a>(cursor: &mut &'a [u8], size: usize) -> Option<&'a [u8]> {
    let (value, remaining) = cursor.split_at_checked(size)?;
    *cursor = remaining;
    Some(value)
}

fn word(cursor: &mut &[u8]) -> Option<u16> {
    Some(u16::from_be_bytes(take(cursor, 2)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::{Pool, read};
    use crate::record::pool::Entry;

    #[test]
    fn indexes_overloads_and_validates_references_and_lengths() {
        let pool = Pool(vec![
            Entry::Empty,
            Entry::Utf8(b"method".to_vec()),
            Entry::Utf8(b"()V".to_vec()),
            Entry::Utf8(b"(I)V".to_vec()),
            Entry::Utf8(b"Code".to_vec()),
            Entry::Utf8(b"Code".to_vec()),
        ]);
        let bytes = |words: &[u16]| {
            words
                .iter()
                .flat_map(|word| word.to_be_bytes())
                .collect::<Vec<_>>()
        };
        let mut plain = bytes(&[2, 1, 1, 3, 0, 0x11, 1, 2, 1, 4, 0, 2, 0xabcd]);
        let methods = read(&plain, &pool).unwrap();
        assert_eq!(methods[&(1, 3)].flags, 1);
        assert_eq!(methods[&(1, 3)].attributes, 0);
        let attribute = methods[&(1, 2)].single.as_ref().unwrap();
        assert_eq!(attribute.name, 4);
        assert!(attribute.is_code);
        assert_eq!(attribute.payload, [0xab, 0xcd]);

        assert!(read(&plain[..plain.len() - 1], &pool).is_none());
        plain[7] = 2;
        assert!(read(&plain, &pool).is_none());
        let duplicate_attributes = bytes(&[1, 1, 1, 2, 2, 4, 0, 0, 5, 0, 0]);
        assert!(read(&duplicate_attributes, &pool).is_none());
        let invalid_index = bytes(&[1, 1, 1, 100, 0]);
        assert!(read(&invalid_index, &pool).is_none());
    }
}
