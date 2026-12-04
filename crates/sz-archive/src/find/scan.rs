//! Candidates for each kind of table, by what the bytes look like.

use std::collections::{HashMap, HashSet};

use super::Region;

/// The tables of the known build lie 16-byte aligned, except the round
/// constants, which are searched at every offset.
// shortcut: 16-byte alignment only, search every offset if a build moves a table off it.
const ALIGN: usize = 16;

/// The round constants start like AES ones, after a first byte nobody uses.
const ROUND_CONSTANT_POWERS: [u8; 8] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80];

/// Distinct bytes a random 16-byte key or salt has at least, nearly always.
const MIN_DISTINCT: usize = 13;

/// A 256-byte table and its RVA.
pub type Table = (u32, [u8; 256]);

/// Every aligned window of `LENGTH` bytes, with its RVA.
pub(super) fn windows<const LENGTH: usize>(
    regions: &[Region],
) -> impl Iterator<Item = (u32, &[u8; LENGTH])> {
    regions.iter().flat_map(|region| {
        let first = (ALIGN - region.rva as usize % ALIGN) % ALIGN;
        let end = region.bytes.len().saturating_sub(LENGTH - 1);

        (first..end).step_by(ALIGN).map(move |at| {
            let rva = region.rva + u32::try_from(at).expect("regions are smaller than 4 GiB");
            let window = region.bytes[at..at + LENGTH]
                .try_into()
                .expect("the window has LENGTH bytes");
            (rva, window)
        })
    })
}

pub(super) fn is_permutation(table: &[u8; 256]) -> bool {
    let mut seen = [false; 256];
    table
        .iter()
        .all(|&byte| !std::mem::replace(&mut seen[usize::from(byte)], true))
}

/// Every 256-byte permutation, each content once (at its lowest RVA).
pub(super) fn permutations(regions: &[Region]) -> Vec<Table> {
    let mut seen = HashSet::new();
    windows::<256>(regions)
        .filter(|(_, table)| is_permutation(table) && seen.insert(**table))
        .map(|(rva, table)| (rva, *table))
        .collect()
}

pub(super) fn inverse(table: &[u8; 256]) -> [u8; 256] {
    let mut inverse = [0u8; 256];
    for (index, &value) in table.iter().enumerate() {
        inverse[usize::from(value)] = u8::try_from(index).expect("a byte index");
    }
    inverse
}

/// (forward, inverse) for every two permutations that undo each other, both ways round.
pub(super) fn inverse_pairs(permutations: &[Table]) -> Vec<(Table, Table)> {
    let by_content: HashMap<[u8; 256], u32> = permutations
        .iter()
        .map(|(rva, table)| (*table, *rva))
        .collect();

    permutations
        .iter()
        .filter_map(|&(rva, table)| {
            let undo = inverse(&table);
            let &undo_rva = by_content.get(&undo)?;
            (undo != table).then_some(((rva, table), (undo_rva, undo)))
        })
        .collect()
}

/// (logarithms, exponents) of GF(2^8): `exponents[logarithms[x]] = x` for x ≠ 0.
pub(super) fn field_pairs(regions: &[Region]) -> Vec<(Table, Table)> {
    // Logarithms of 1..=255 are 0..=254, each once.
    let mut logarithms: HashMap<[u8; 255], Table> = HashMap::new();
    for (rva, table) in windows::<256>(regions) {
        let tail: [u8; 255] = table[1..].try_into().expect("255 bytes");
        let mut seen = [false; 256];
        let distinct = tail
            .iter()
            .all(|&log| log < 255 && !std::mem::replace(&mut seen[usize::from(log)], true));
        if distinct {
            logarithms.entry(tail).or_insert((rva, *table));
        }
    }

    // Powers 0..=254 hit every non-zero byte once.
    windows::<256>(regions)
        .filter_map(|(rva, exponents)| {
            let mut tail = [0u8; 255];
            let mut seen = [false; 256];
            for (power, &value) in exponents[..255].iter().enumerate() {
                if value == 0 || std::mem::replace(&mut seen[usize::from(value)], true) {
                    return None;
                }
                tail[usize::from(value) - 1] = u8::try_from(power).expect("below 255");
            }
            let &logs = logarithms.get(&tail)?;
            Some((logs, (rva, *exponents)))
        })
        .collect()
}

/// Round constants: 11 bytes ending in the powers of two, at any offset.
pub(super) fn round_constants(regions: &[Region]) -> Vec<(u32, [u8; 11])> {
    let mut found = Vec::new();
    for region in regions {
        let bytes = &region.bytes;
        for at in 1..bytes.len().saturating_sub(9) {
            if bytes[at..at + 8] == ROUND_CONSTANT_POWERS {
                let rva =
                    region.rva + u32::try_from(at - 1).expect("regions are smaller than 4 GiB");
                let constants = bytes[at - 1..at + 10].try_into().expect("11 bytes");
                found.push((rva, constants));
            }
        }
    }
    found
}

/// 16-byte windows random enough to be a key or a salt.
pub(super) fn random_blocks(regions: &[Region]) -> Vec<(u32, [u8; 16])> {
    windows::<16>(regions)
        .filter(|(_, block)| {
            let mut seen = [false; 256];
            block
                .iter()
                .filter(|&&byte| !std::mem::replace(&mut seen[usize::from(byte)], true))
                .count()
                >= MIN_DISTINCT
        })
        .map(|(rva, block)| (rva, *block))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(rva: u32, bytes: Vec<u8>) -> Region {
        Region { rva, bytes }
    }

    #[test]
    fn windows_start_aligned_and_stay_inside() {
        let found: Vec<u32> = windows::<4>(&[region(0x1008, vec![0; 40])])
            .map(|(rva, _)| rva)
            .collect();
        assert_eq!(found, [0x1010, 0x1020]);
    }

    #[test]
    fn a_permutation_and_its_inverse_pair_up() {
        let forward: [u8; 256] = std::array::from_fn(|i| u8::try_from(i).unwrap().wrapping_mul(7));
        let mut bytes = vec![0u8; 16];
        bytes.extend(forward);
        bytes.extend(inverse(&forward));

        let permutations = permutations(&[region(0, bytes)]);
        assert_eq!(permutations.len(), 2);
        let pairs = inverse_pairs(&permutations);
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0].0, (16, forward));
        assert_eq!(pairs[0].1.0, 16 + 256);
    }

    #[test]
    fn round_constants_are_found_at_any_offset() {
        let mut bytes = vec![0xaa; 5];
        bytes.extend([0x8d, 1, 2, 4, 8, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36]);
        let found = round_constants(&[region(0x100, bytes)]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, 0x105);
        assert_eq!(found[0].1[0], 0x8d);
    }
}
