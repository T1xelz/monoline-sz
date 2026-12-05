//! Find a Code body end by matching its complete exception and attribute trailer.

const HEADER: usize = 8;
const MAX_BODY: usize = u16::MAX as usize;
const MIN_TRAILER: usize = 4;

struct Trailer {
    catches: Vec<u16>,
    attributes: Vec<u16>,
}

/// Return the encoded word and the raw bytecode size if one boundary is possible.
pub(super) fn observe(raw: &[u8], plain: &[u8]) -> Option<(u32, u32)> {
    let standard_size =
        usize::try_from(u32::from_be_bytes(plain.get(4..8)?.try_into().ok()?)).ok()?;
    if !(1..=MAX_BODY).contains(&standard_size) {
        return None;
    }
    let expected = trailer(plain.get(HEADER + standard_size..)?, standard_size, None)?;

    let encoded = u32::from_be_bytes(raw.get(..4)?.try_into().ok()?);
    let max_size = (raw.len().checked_sub(HEADER + MIN_TRAILER)?).min(MAX_BODY);
    let mut found = None;
    for size in 1..=max_size {
        if trailer(&raw[HEADER + size..], size, Some(&expected)).is_some() {
            if found.is_some() {
                return None;
            }
            found = Some(u32::try_from(size).ok()?);
        }
    }
    Some((encoded, found?))
}

fn trailer(mut bytes: &[u8], size: usize, expected: Option<&Trailer>) -> Option<Trailer> {
    let count = usize::from(word(&mut bytes)?);
    if expected.is_some_and(|expected| count != expected.catches.len()) {
        return None;
    }
    let mut catches = Vec::new();
    for index in 0..count {
        let start = word(&mut bytes)?;
        let end = word(&mut bytes)?;
        let handler = word(&mut bytes)?;
        let catch = word(&mut bytes)?;
        if start >= end || usize::from(end) > size || usize::from(handler) >= size {
            return None;
        }
        match expected {
            Some(expected) if catch != expected.catches[index] => return None,
            Some(_) => {}
            None => catches.push(catch),
        }
    }

    let count = usize::from(word(&mut bytes)?);
    if expected.is_some_and(|expected| count != expected.attributes.len()) {
        return None;
    }
    let mut attributes = Vec::new();
    for index in 0..count {
        let name = word(&mut bytes)?;
        if name == 0 {
            return None;
        }
        match expected {
            Some(expected) if name != expected.attributes[index] => return None,
            Some(_) => {}
            None => attributes.push(name),
        }
        let len =
            usize::try_from(u32::from_be_bytes(take(&mut bytes, 4)?.try_into().ok()?)).ok()?;
        take(&mut bytes, len)?;
    }
    bytes.is_empty().then_some(Trailer {
        catches,
        attributes,
    })
}

fn take<'a>(cursor: &mut &'a [u8], size: usize) -> Option<&'a [u8]> {
    let (value, rest) = cursor.split_at_checked(size)?;
    *cursor = rest;
    Some(value)
}

fn word(cursor: &mut &[u8]) -> Option<u16> {
    Some(u16::from_be_bytes(take(cursor, 2)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::observe;

    #[test]
    fn finds_different_raw_and_standard_sizes_and_rejects_bad_trailers() {
        let standard = [
            0, 1, 0, 1, 0, 0, 0, 2, 0, 0xb1, 0, 1, 0, 0, 0, 2, 0, 1, 0, 4, 0, 1, 0, 8, 0, 0, 0, 0,
        ];
        let mut raw = [
            0x11, 0x22, 0x33, 0x44, 0, 1, 0, 0, 0x84, 0x85, 0x86, 0, 1, 0, 0, 0, 3, 0, 2, 0, 4, 0,
            1, 0, 8, 0, 0, 0, 1, 0xff,
        ];
        assert_eq!(observe(&raw, &standard), Some((0x1122_3344, 3)));
        assert_eq!(observe(&raw[..raw.len() - 1], &standard), None);
        assert_eq!(observe(&raw, &standard[..standard.len() - 1]), None);
        raw[18] = 3;
        assert_eq!(observe(&raw, &standard), None);
        raw[18] = 2;
        raw[20] = 5;
        assert_eq!(observe(&raw, &standard), None);
    }

    #[test]
    fn rejects_two_possible_body_boundaries() {
        let standard = [0, 0, 0, 0, 0, 0, 0, 1, 0xb1, 0, 0, 0, 1, 0, 7, 0, 0, 0, 0];
        let raw = [
            0, 0, 0, 1, 0, 0, 0, 0, 0xb1, 0, 0, 0, 1, 0, 7, 0, 0, 0, 10, 0, 0, 0, 1, 0, 7, 0, 0, 0,
            0,
        ];
        assert_eq!(observe(&raw, &standard), None);
    }
}
