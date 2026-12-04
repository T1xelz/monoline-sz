//! Fit the substitution applied after the four class header words.

use std::collections::BTreeMap;

use super::events::{Change, Kind};
use super::pool::Substitution;
use super::walk::Walk;

pub(super) fn fit(records: &[(Walk, Vec<Change>)]) -> Option<Substitution> {
    fit_changes(
        records
            .iter()
            .map(|(walk, changes)| (walk.end, changes.as_slice())),
    )
}

fn fit_changes<'a>(records: impl Iterator<Item = (usize, &'a [Change])>) -> Option<Substitution> {
    let mut shape = None;
    let mut seen = BTreeMap::new();
    let mut inverse = BTreeMap::new();
    let mut first_xor: Option<Vec<_>> = None;
    let mut differs_from_xor = false;
    for (pool_end, changes) in records {
        let anchor = pool_end.checked_add(8)?;
        // The last scalar byte reads two bytes ahead of itself.
        let cursor = anchor.checked_add(1)?;
        let mut rewrites = changes.iter().filter(|change| change.cursor == cursor);
        let Some(change) = rewrites.next() else {
            continue;
        };
        let Kind::Rewrite { offset, old, new } = &change.kind else {
            return None;
        };
        if rewrites.next().is_some() || old.is_empty() || old.len() != new.len() {
            return None;
        }
        let window = (offset.checked_sub(anchor)?, old.len());
        if *shape.get_or_insert(window) != window {
            return None;
        }
        let mut xor = Vec::with_capacity(old.len());
        for (&before, &after) in old.iter().zip(new) {
            if *seen.entry(before).or_insert(after) != after
                || *inverse.entry(after).or_insert(before) != before
            {
                return None;
            }
            xor.push(before ^ after);
        }
        differs_from_xor |= first_xor.get_or_insert_with(|| xor.clone()) != &xor;
    }
    let (offset, width) = shape?;
    differs_from_xor.then_some(Substitution {
        offset,
        width,
        seen,
    })
}

#[cfg(test)]
mod tests {
    use super::{Change, Kind, fit_changes};

    fn rewrite(pool_end: usize, old: &[u8], new: &[u8]) -> Change {
        Change {
            cursor: pool_end + 9,
            kind: Kind::Rewrite {
                offset: pool_end + 20,
                old: old.to_vec(),
                new: new.to_vec(),
            },
        }
    }

    #[test]
    fn fits_relative_window_and_checks_bijection_of_observations() {
        let unrelated = rewrite(50, &[0], &[1]);
        let first = [unrelated, rewrite(100, &[1, 2], &[4, 9])];
        let second = [rewrite(200, &[2, 3], &[9, 6])];
        let fitted =
            fit_changes([(100, first.as_slice()), (200, second.as_slice())].into_iter()).unwrap();
        assert_eq!((fitted.offset, fitted.width), (12, 2));
        assert_eq!(fitted.seen, [(1, 4), (2, 9), (3, 6)].into());

        let repeated_output = [rewrite(200, &[2, 3], &[9, 4])];
        assert!(
            fit_changes([(100, first.as_slice()), (200, repeated_output.as_slice())].into_iter())
                .is_none()
        );
        let repeated_mask = [rewrite(200, &[3, 8], &[6, 3])];
        assert!(
            fit_changes([(100, first.as_slice()), (200, repeated_mask.as_slice())].into_iter())
                .is_none()
        );
    }
}
