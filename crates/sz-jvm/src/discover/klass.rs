//! Members of `Klass` and of its mirror, found from how classes point at each other.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::{Discovery, KLASS_SCAN, Klasses, most_common, sample};
use crate::NARROW_LIMIT;
use crate::memory::{i32_at, u64_at};
use crate::{Error, Result};

/// Where a class loader keeps its classes.
pub(super) struct LoaderLists {
    /// `Klass` → its `ClassLoaderData`.
    pub klass_loader_data: u32,
    /// `Klass` → the next class of the same loader.
    pub klass_next: u32,
    /// `ClassLoaderData` → the first class of the list.
    pub loader_data_classes: u32,
}

impl Discovery<'_> {
    /// `(klass_mirror, mirror_klass)`: the pair of offsets at which a `Klass` and
    /// its mirror point at each other, agreed on by at least 95% of a sample.
    pub(super) fn mirror(&self, raw: &Klasses) -> Result<(u32, u32)> {
        let klasses = sample(raw.keys().copied(), raw.len(), 400);
        let mut votes = BTreeMap::new();

        for &klass in &klasses {
            for offset in (0x10..KLASS_SCAN).step_by(8) {
                let mirror = u64_at(&raw[&klass], offset);
                if mirror == 0
                    || !mirror.is_multiple_of(8)
                    || mirror >= NARROW_LIMIT
                    || self.in_class_space(mirror)
                {
                    continue;
                }
                let Some(object) = self.memory.read(mirror, 0x100) else {
                    continue;
                };
                for back in (8..0x100).step_by(8) {
                    if u64_at(&object, back) == klass {
                        *votes.entry((offset, back)).or_insert(0) += 1;
                    }
                }
            }
        }

        let ((offset, back), count) = most_common(&votes)
            .ok_or_else(|| Error::Layout("Klass/mirror back-pointer pair not found".into()))?;
        if count * 100 < klasses.len() * 95 {
            return Err(Error::Layout(format!(
                "Klass/mirror pair is ambiguous: {count} of {} classes agree",
                klasses.len()
            )));
        }
        Ok((as_offset(offset), as_offset(back)))
    }

    /// `(narrow_shift, java.lang.Class)`: the shift with which the class word of
    /// every mirror decodes to a known `Klass`. All mirrors are instances of
    /// `java.lang.Class`, so that word is the same for almost all of them.
    pub(super) fn narrow_shift(
        &self,
        klasses: &BTreeSet<u64>,
        mirror_of: &BTreeMap<u64, u64>,
    ) -> Result<(u32, u64)> {
        let words: Vec<u64> = klasses
            .iter()
            .take(200)
            .filter_map(|klass| self.memory.u32(mirror_of[klass] + 8))
            .map(u64::from)
            .collect();

        for shift in [3, 0, 4] {
            let mut votes = BTreeMap::new();
            for &word in &words {
                *votes.entry(word << shift).or_insert(0) += 1;
            }
            if votes.len() <= 4 && votes.keys().all(|klass| klasses.contains(klass)) {
                let (class_klass, _) = most_common(&votes).expect("at least one mirror");
                return Ok((shift, class_klass));
            }
        }
        Err(Error::Layout(
            "compressed class pointers are not zero-based with a known shift".into(),
        ))
    }

    /// The one offset whose chains (null or another `Klass`, no cycles) all end at one root.
    pub(super) fn superclass(raw: &Klasses, klasses: &BTreeSet<u64>) -> Result<u32> {
        let found: Vec<usize> = (0x10..KLASS_SCAN)
            .step_by(8)
            .filter(|&offset| {
                let links = links_at(raw, klasses, offset);
                links.is_some_and(|links| {
                    roots(&links, klasses).is_some_and(|roots| roots.len() == 1)
                })
            })
            .collect();

        match found.as_slice() {
            [offset] => Ok(as_offset(*offset)),
            _ => Err(Error::Layout(format!(
                "superclass offset is ambiguous: {}",
                hex_list(&found)
            ))),
        }
    }

    /// The offsets that make the classes of the largest loader one linked list.
    pub(super) fn loader_lists(
        &self,
        raw: &Klasses,
        klasses: &BTreeSet<u64>,
    ) -> Result<LoaderLists> {
        // Loader data: few distinct values, none null, none a Klass or in the class space.
        let mut loader_offsets = Vec::new();
        for offset in (0x10..KLASS_SCAN).step_by(8) {
            let mut members: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
            for (&klass, bytes) in raw {
                members
                    .entry(u64_at(bytes, offset))
                    .or_default()
                    .insert(klass);
            }

            let plausible = !members.contains_key(&0)
                && members.len() <= 2000
                && members.len() != klasses.len()
                && members.keys().all(|&value| {
                    value % 8 == 0 && !self.in_class_space(value) && !klasses.contains(&value)
                });
            if plausible {
                loader_offsets.push((offset, members));
            }
        }

        // Next link: null or another Klass, and different for almost every class.
        let mut link_offsets = Vec::new();
        for offset in (0x08..KLASS_SCAN).step_by(8) {
            let Some(links) = links_at(raw, klasses, offset) else {
                continue;
            };
            let distinct: HashSet<u64> =
                links.values().copied().filter(|&next| next != 0).collect();
            if distinct.len() * 10 >= klasses.len().saturating_sub(50) * 9 {
                link_offsets.push((offset, links));
            }
        }

        let mut results = Vec::new();
        for (loader_offset, members) in &loader_offsets {
            // Ties go to the smallest address, like every vote here.
            let (largest, classes) = members
                .iter()
                .max_by(|a, b| a.1.len().cmp(&b.1.len()).then(b.0.cmp(a.0)))
                .expect("every class has a loader value");
            let Some(head_area) = self.memory.read(*largest, 0x100) else {
                continue;
            };

            for (next_offset, links) in &link_offsets {
                for head_offset in (0..0x100).step_by(8) {
                    let head = u64_at(&head_area, head_offset);
                    if !classes.contains(&head) {
                        continue;
                    }

                    let mut chain = BTreeSet::new();
                    let mut current = head;
                    while current != 0 && !chain.contains(&current) {
                        let Some(&next) = links.get(&current) else {
                            break;
                        };
                        chain.insert(current);
                        current = next;
                    }
                    if &chain == classes {
                        results.push((*loader_offset, *next_offset, head_offset));
                    }
                }
            }
        }

        match results.as_slice() {
            [(loader, next, head)] => Ok(LoaderLists {
                klass_loader_data: as_offset(*loader),
                klass_next: as_offset(*next),
                loader_data_classes: as_offset(*head),
            }),
            _ => Err(Error::Layout(format!(
                "class list layout is ambiguous: {results:x?}"
            ))),
        }
    }

    /// Element class of an object array: another `Klass`, and the only member
    /// that is itself an array for some arrays (the bottom class never is).
    pub(super) fn array_element(
        raw: &Klasses,
        klasses: &BTreeSet<u64>,
        excluded: &[u32],
    ) -> Result<u32> {
        // Layout helper tag 2 in the top bits: an array of objects.
        let arrays: Vec<u64> = raw
            .iter()
            .filter(|(_, bytes)| (i32_at(bytes, 8) >> 30) & 3 == 2)
            .map(|(&klass, _)| klass)
            .collect();
        if arrays.is_empty() {
            return Err(Error::Layout("no object array class is loaded".into()));
        }
        let array_set: HashSet<u64> = arrays.iter().copied().collect();

        let mut candidates = Vec::new();
        for offset in (0x10..KLASS_SCAN).step_by(8) {
            if excluded.contains(&as_offset(offset)) {
                continue;
            }
            let values: Vec<u64> = arrays
                .iter()
                .map(|klass| u64_at(&raw[klass], offset))
                .collect();
            if values
                .iter()
                .zip(&arrays)
                .all(|(value, klass)| klasses.contains(value) && value != klass)
            {
                let nested = values
                    .iter()
                    .filter(|value| array_set.contains(value))
                    .count();
                candidates.push((offset, nested));
            }
        }

        let nested: Vec<usize> = candidates
            .iter()
            .filter(|(_, nested)| *nested > 0)
            .map(|(offset, _)| *offset)
            .collect();
        match (nested.as_slice(), candidates.first()) {
            ([offset], _) | ([], Some((offset, _))) => Ok(as_offset(*offset)),
            _ => Err(Error::Layout(format!(
                "array element offset is ambiguous: {candidates:x?}"
            ))),
        }
    }
}

/// Values at `offset` of every class, when each is null or another class.
fn links_at(raw: &Klasses, klasses: &BTreeSet<u64>, offset: usize) -> Option<BTreeMap<u64, u64>> {
    let links: BTreeMap<u64, u64> = raw
        .iter()
        .map(|(&klass, bytes)| (klass, u64_at(bytes, offset)))
        .collect();
    let valid = links
        .iter()
        .all(|(klass, next)| next != klass && (*next == 0 || klasses.contains(next)));
    valid.then_some(links)
}

/// Roots reached by following `links` from every class, or `None` on a cycle.
fn roots(links: &BTreeMap<u64, u64>, klasses: &BTreeSet<u64>) -> Option<BTreeSet<u64>> {
    let mut root_of: BTreeMap<u64, u64> = BTreeMap::new();

    for &start in klasses {
        let mut path = Vec::new();
        let mut on_path = HashSet::new();
        let mut current = start;

        let root = loop {
            if let Some(&root) = root_of.get(&current) {
                break root;
            }
            if !on_path.insert(current) {
                return None;
            }
            path.push(current);

            match links.get(&current).copied().unwrap_or(0) {
                0 => break current,
                next => current = next,
            }
        };
        for node in path {
            root_of.insert(node, root);
        }
    }
    Some(root_of.into_values().collect())
}

/// Offsets found here are below [`KLASS_SCAN`] or 0x100, so they always fit.
pub(super) fn as_offset(offset: usize) -> u32 {
    u32::try_from(offset).expect("offsets are small")
}

fn hex_list(offsets: &[usize]) -> String {
    offsets
        .iter()
        .map(|offset| format!("{offset:#x}"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::roots;

    #[test]
    fn chains_end_at_their_roots() {
        let klasses = BTreeSet::from([1, 2, 3, 4]);
        let links = BTreeMap::from([(1, 0), (2, 1), (3, 2), (4, 1)]);
        assert_eq!(roots(&links, &klasses), Some(BTreeSet::from([1])));

        let two_roots = BTreeMap::from([(1, 0), (2, 0), (3, 2), (4, 1)]);
        assert_eq!(roots(&two_roots, &klasses), Some(BTreeSet::from([1, 2])));
    }

    #[test]
    fn a_cycle_is_not_a_chain() {
        let klasses = BTreeSet::from([1, 2, 3]);
        let links = BTreeMap::from([(1, 2), (2, 3), (3, 1)]);
        assert_eq!(roots(&links, &klasses), None);
    }
}
