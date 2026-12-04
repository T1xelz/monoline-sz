//! The changes the game's parser makes to a record's stream, from its
//! accesses (docs/data-discovery.md, 7b).
//!
//! The parser reads each scalar from three bytes at its cursor; a change is a
//! read and a write of the same bytes far ahead of it. So the cursor at a
//! change is the furthest plain read so far, and one change is a run of
//! read-write pairs over contiguous bytes. A swap shows up as two such runs
//! that trade their bytes.

use super::Access;

/// One change of the stream, at the cursor it was made at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// The furthest offset the parser had read for scalars when it made the change.
    pub cursor: usize,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Bytes from `offset` rewritten: what they were and what they became.
    Rewrite {
        offset: usize,
        old: Vec<u8>,
        new: Vec<u8>,
    },
    /// Two ranges of `width` bytes traded places.
    Swap {
        left: usize,
        right: usize,
        width: usize,
    },
}

/// The changes in `accesses` (the parse, after decryption) of `stream`, in order.
#[must_use]
pub fn changes(stream: &[u8], accesses: &[Access]) -> Vec<Change> {
    let mut bytes = stream.to_vec();
    let mut cursor = 0;
    let mut runs: Vec<(usize, usize, Vec<u8>, Vec<u8>)> = Vec::new();

    let mut index = 0;
    while index < accesses.len() {
        match &accesses[index] {
            Access::Read { offset, size } => {
                let written_next = matches!(
                    accesses.get(index + 1),
                    Some(Access::Write { offset: next, .. }) if next == offset
                );
                if !written_next {
                    cursor = cursor.max(offset + size - 1);
                }
            }
            Access::Write {
                offset,
                bytes: written,
            } => {
                let end = (offset + written.len()).min(bytes.len());
                if *offset >= end {
                    index += 1;
                    continue;
                }
                let old = bytes[*offset..end].to_vec();
                bytes[*offset..end].copy_from_slice(&written[..end - offset]);
                let new = bytes[*offset..end].to_vec();

                match runs.last_mut() {
                    Some((run_cursor, start, run_old, run_new))
                        if *run_cursor == cursor && *start + run_old.len() == *offset =>
                    {
                        run_old.extend(old);
                        run_new.extend(new);
                    }
                    _ => runs.push((cursor, *offset, old, new)),
                }
            }
        }
        index += 1;
    }

    merge_swaps(runs)
}

/// Runs as changes; two runs at one cursor that trade their bytes are a swap.
fn merge_swaps(runs: Vec<(usize, usize, Vec<u8>, Vec<u8>)>) -> Vec<Change> {
    let mut changes = Vec::new();
    let mut runs = runs.into_iter().peekable();
    while let Some((cursor, offset, old, new)) = runs.next() {
        if let Some((next_cursor, next_offset, next_old, next_new)) = runs.peek() {
            let traded = *next_cursor == cursor
                && next_old.len() == old.len()
                && *next_old == new
                && *next_new == old
                && old != new;
            if traded {
                let (left, right) = (offset.min(*next_offset), offset.max(*next_offset));
                changes.push(Change {
                    cursor,
                    kind: Kind::Swap {
                        left,
                        right,
                        width: old.len(),
                    },
                });
                runs.next();
                continue;
            }
        }
        changes.push(Change {
            cursor,
            kind: Kind::Rewrite { offset, old, new },
        });
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::{Access, Change, Kind, changes};

    fn read(offset: usize) -> Access {
        Access::Read { offset, size: 1 }
    }

    fn write(offset: usize, bytes: &[u8]) -> Access {
        Access::Write {
            offset,
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn rewrites_and_swaps_at_their_cursor() {
        let stream: Vec<u8> = (0..64).collect();
        let accesses = [
            read(8),
            read(10),
            read(9),
            // xor of 30..33 at cursor 10
            read(30),
            write(30, &[0xff, 0xfe]),
            read(32),
            write(32, &[0xfd]),
            read(11),
            // swap of 40..42 and 50..52 at cursor 11
            read(40),
            write(40, &[50, 51]),
            read(50),
            write(50, &[40, 41]),
        ];
        assert_eq!(
            changes(&stream, &accesses),
            [
                Change {
                    cursor: 10,
                    kind: Kind::Rewrite {
                        offset: 30,
                        old: vec![30, 31, 32],
                        new: vec![0xff, 0xfe, 0xfd]
                    }
                },
                Change {
                    cursor: 11,
                    kind: Kind::Swap {
                        left: 40,
                        right: 50,
                        width: 2
                    }
                },
            ]
        );
    }
}
