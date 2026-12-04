//! Which permutation is which substitution of the class parser.
//!
//! The parser tables are plain permutations; what tells them apart is where
//! the parser applies them. Each place (the header substitution `hierarchy` and
//! one per constant pool tag and variant) gets the permutation with which the
//! most records restore, place by place, until no change helps.

use std::collections::BTreeMap;

use crate::tables::Tables;

use super::scan::Table;

/// Passes over all places; one is usually enough, the second confirms it.
const MAX_PASSES: usize = 4;

/// RVA of the permutation at each place.
pub type Chosen = BTreeMap<String, u32>;

/// Every place filled with the first candidate: a start for [`assign`].
#[must_use]
pub fn start(mut tables: Tables, candidates: &[Table]) -> (Tables, Chosen) {
    let mut chosen = Chosen::new();
    let Some(&(rva, first)) = candidates.first() else {
        return (tables, chosen);
    };
    for place in places(&tables) {
        set(&mut tables, &place, &first);
        chosen.insert(place, rva);
    }
    (tables, chosen)
}

/// Improve the places one by one. `score` counts the records that restore
/// with the given tables. Run it again with a score over the records that
/// still fail: a place the first records never use shows up there.
pub fn assign(
    mut tables: Tables,
    mut chosen: Chosen,
    candidates: &[Table],
    score: impl Fn(&Tables) -> usize,
) -> (Tables, Chosen) {
    let places = places(&tables);
    let mut best = score(&tables);
    for _ in 0..MAX_PASSES {
        let mut changed = false;

        for place in &places {
            for &(rva, table) in candidates {
                if chosen[place] == rva {
                    continue;
                }
                let previous = get(&tables, place);
                set(&mut tables, place, &table);

                let restored = score(&tables);
                if restored > best {
                    best = restored;
                    chosen.insert(place.clone(), rva);
                    changed = true;
                } else {
                    set(&mut tables, place, &previous);
                }
            }
        }

        if !changed {
            break;
        }
    }

    (tables, chosen)
}

fn places(tables: &Tables) -> Vec<String> {
    tables
        .substitutions
        .keys()
        .map(|key| format!("substitutions.{key}"))
        .chain(["hierarchy".to_owned()])
        .collect()
}

fn get(tables: &Tables, place: &str) -> [u8; 256] {
    if place == "hierarchy" {
        return tables.hierarchy;
    }
    let substitution = tables
        .substitutions
        .iter()
        .find(|(key, _)| place == format!("substitutions.{key}"))
        .expect("places come from the tables");
    substitution.1.table
}

fn set(tables: &mut Tables, place: &str, table: &[u8; 256]) {
    if place == "hierarchy" {
        tables.hierarchy = *table;
        return;
    }
    for (key, substitution) in &mut tables.substitutions {
        if place == format!("substitutions.{key}") {
            substitution.table = *table;
        }
    }
}
