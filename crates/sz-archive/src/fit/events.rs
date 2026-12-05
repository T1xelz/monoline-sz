//! The changes the game's parser makes to a record's stream, from its
//! accesses (docs/data-discovery.md, 7b).
//!
//! The parser reads each scalar from three bytes at its cursor; a change is a
//! read and a write of the same bytes far ahead of it. So the cursor at a
//! change is the furthest plain read so far that the cursor could step to, and one change is a run of
//! read-write pairs over contiguous bytes. A swap shows up as two such runs
//! that trade their bytes.

use super::Access;

/// How far past the cursor a plain read still moves it: a scalar reads three bytes.
const STEP: usize = 3;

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

/// Exclusive end of contiguous parser reads, ignoring look-ahead mutations.
#[must_use]
pub fn scalar_read_end(accesses: &[Access]) -> usize {
    let mut cursor = None;
    for (index, access) in accesses.iter().enumerate() {
        advance(&mut cursor, access, accesses.get(index + 1));
    }
    cursor.map_or(0, |end| end + 1)
}

fn advance(cursor: &mut Option<usize>, access: &Access, next: Option<&Access>) {
    if let Access::Read { offset, size } = access
        && *size != 0
        && *offset <= cursor.unwrap_or(0).saturating_add(STEP)
        && !matches!(next, Some(Access::Write { offset: at, .. }) if at == offset)
        && let Some(end) = offset.checked_add(*size)
    {
        *cursor = Some(cursor.unwrap_or(0).max(end - 1));
    }
}

/// The changes in `accesses` (the parse, after decryption) of `stream`, in order.
#[must_use]
pub fn changes(stream: &[u8], accesses: &[Access]) -> Vec<Change> {
    let mut bytes = stream.to_vec();
    let mut cursor = None;
    let mut runs: Vec<Run> = Vec::new();

    let mut index = 0;
    while index < accesses.len() {
        match &accesses[index] {
            Access::Read { .. } => advance(&mut cursor, &accesses[index], accesses.get(index + 1)),
            Access::Write {
                offset,
                bytes: written,
            } => {
                let cursor = cursor.unwrap_or(0);
                let end = (offset + written.len()).min(bytes.len());
                // Only changes ahead of the cursor: after the parse the parser
                // also writes over bytes it has read (the class name).
                if *offset >= end || *offset <= cursor {
                    index += 1;
                    continue;
                }
                let old = bytes[*offset..end].to_vec();
                bytes[*offset..end].copy_from_slice(&written[..end - offset]);
                let new = bytes[*offset..end].to_vec();

                // A run grows by writes that touch or overlap it, on either
                // side: an odd width is copied as overlapping words (7 bytes:
                // at 0 and 3), and the two sides of a swap in turns.
                let joined = runs
                    .iter_mut()
                    .rev()
                    .take_while(|run| run.cursor == cursor)
                    .find(|run| *offset <= run.end() && run.start <= end);
                match joined {
                    Some(run) => run.join(*offset, &old, &new),
                    None => runs.push(Run {
                        cursor,
                        start: *offset,
                        old,
                        new,
                    }),
                }
            }
        }
        index += 1;
    }

    merge_swaps(runs)
}

/// The stream as the parser read it: `stream` with `changes` made.
#[must_use]
pub fn parsed(stream: &[u8], changes: &[Change]) -> Vec<u8> {
    let mut bytes = stream.to_vec();
    for change in changes {
        match &change.kind {
            Kind::Rewrite { offset, new, .. } => {
                bytes[*offset..offset + new.len()].copy_from_slice(new);
            }
            Kind::Swap { left, right, width } => {
                let taken = bytes[*left..left + width].to_vec();
                bytes.copy_within(*right..right + width, *left);
                bytes[*right..right + width].copy_from_slice(&taken);
            }
        }
    }
    bytes
}

/// Contiguous bytes written at one cursor: what they were and what they became.
struct Run {
    cursor: usize,
    start: usize,
    old: Vec<u8>,
    new: Vec<u8>,
}

impl Run {
    fn end(&self) -> usize {
        self.start + self.old.len()
    }

    /// Add a write that touches or overlaps the run; bytes already in it keep
    /// what they were before the run.
    fn join(&mut self, offset: usize, old: &[u8], new: &[u8]) {
        if offset < self.start {
            let before = self.start - offset;
            let mut old_bytes = old[..before].to_vec();
            let mut new_bytes = new[..before].to_vec();
            old_bytes.append(&mut self.old);
            new_bytes.append(&mut self.new);
            self.old = old_bytes;
            self.new = new_bytes;
            self.start = offset;
        }
        for (index, (&old, &new)) in old.iter().zip(new).enumerate() {
            let at = offset + index - self.start;
            if at < self.new.len() {
                self.new[at] = new;
            } else {
                self.old.push(old);
                self.new.push(new);
            }
        }
    }
}

/// Runs as changes; two runs at one cursor that trade their bytes are a swap.
fn merge_swaps(runs: Vec<Run>) -> Vec<Change> {
    let mut changes = Vec::new();
    let mut runs = runs.into_iter().peekable();
    while let Some(Run {
        cursor,
        start: offset,
        old,
        new,
    }) = runs.next()
    {
        if let Some(Run {
            cursor: next_cursor,
            start: next_offset,
            old: next_old,
            new: next_new,
        }) = runs.peek()
        {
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
    use super::{Access, Change, Kind, changes, scalar_read_end};

    #[test]
    fn distant_reads_and_writes_do_not_advance_the_scalar_end() {
        let accesses = [
            read(0),
            read(2),
            read(1),
            read(5),
            write(5, &[0]),
            read(80),
            read(4),
        ];
        assert_eq!(scalar_read_end(&accesses[..6]), 3);
        assert_eq!(scalar_read_end(&accesses), 5);
        assert_eq!(scalar_read_end(&[]), 0);
    }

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
            read(0),
            read(2),
            read(1),
            // a far read moves nothing: one side of a later change
            read(20),
            // xor of 30..33 at cursor 2
            read(30),
            write(30, &[0xff, 0xfe]),
            read(32),
            write(32, &[0xfd]),
            read(3),
            // swap of 40..42 and 50..52 at cursor 3
            read(40),
            write(40, &[50, 51]),
            read(50),
            write(50, &[40, 41]),
            read(4),
            // swap of 10..13 and 20..23 at cursor 4, as overlapping words
            write(10, &[20, 21]),
            write(11, &[21, 22]),
            write(21, &[11, 12]),
            write(20, &[10, 11]),
        ];
        assert_eq!(
            changes(&stream, &accesses),
            [
                Change {
                    cursor: 2,
                    kind: Kind::Rewrite {
                        offset: 30,
                        old: vec![30, 31, 32],
                        new: vec![0xff, 0xfe, 0xfd]
                    }
                },
                Change {
                    cursor: 3,
                    kind: Kind::Swap {
                        left: 40,
                        right: 50,
                        width: 2
                    }
                },
                Change {
                    cursor: 4,
                    kind: Kind::Swap {
                        left: 10,
                        right: 20,
                        width: 3
                    }
                },
            ]
        );
    }
}
