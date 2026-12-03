//! Writing against memory in a vector, with writes that can be made to fail.

use std::cell::{Cell, RefCell};

use super::{Change, Target, write_changes};
use crate::{Error, Result};

/// 32 bytes of memory at address 0; method `n` has its code at `n`.
struct Fake {
    memory: RefCell<Vec<u8>>,
    compiled: Option<u64>,
    /// The first write at this address stores only its first byte, and that one as `torn`.
    torn_at: Cell<Option<(u64, u8)>>,
    writes: Cell<usize>,
}

impl Fake {
    fn new() -> Self {
        Self {
            memory: RefCell::new((0..32).collect()),
            compiled: None,
            torn_at: Cell::new(None),
            writes: Cell::new(0),
        }
    }
}

impl Target for Fake {
    fn read(&self, address: u64, length: usize) -> Result<Vec<u8>> {
        let start = usize::try_from(address).expect("small");
        Ok(self.memory.borrow()[start..start + length].to_vec())
    }

    fn write(&self, address: u64, bytes: &[u8]) -> Result<()> {
        self.writes.set(self.writes.get() + 1);
        let start = usize::try_from(address).expect("small");
        let mut memory = self.memory.borrow_mut();
        if let Some((at, torn)) = self.torn_at.get()
            && at == address
        {
            self.torn_at.set(None);
            memory[start] = torn;
            return Err(Error::Refused(format!("write at {address} torn")));
        }
        memory[start..start + bytes.len()].copy_from_slice(bytes);
        Ok(())
    }

    fn hold(&self, method: u64, _address: u64) -> Result<Option<String>> {
        Ok((self.compiled == Some(method)).then(|| "compiled".to_owned()))
    }
}

/// Methods at 4 and 12, four bytes of code each, patched to 0xaa and 0xbb.
fn changes(memory: &[u8]) -> (Vec<Vec<u8>>, [Vec<u8>; 2]) {
    let from = vec![memory[4..8].to_vec(), memory[12..16].to_vec()];
    (from, [vec![0xaa; 4], vec![0xbb; 4]])
}

fn list<'c>(from: &'c [Vec<u8>], to: &'c [Vec<u8>]) -> Vec<Change<'c>> {
    [4, 12]
        .iter()
        .zip(from.iter().zip(to))
        .map(|(&at, (from, to))| Change {
            what: format!("m{at}"),
            method: at,
            address: at,
            from,
            to,
        })
        .collect()
}

#[test]
fn every_change_is_written_and_taken_back() {
    let fake = Fake::new();
    let before = fake.memory.borrow().clone();
    let (from, to) = changes(&before);

    write_changes(&fake, &list(&from, &to)).expect("applied");
    assert_eq!(fake.read(4, 4).unwrap(), to[0]);
    assert_eq!(fake.read(12, 4).unwrap(), to[1]);

    write_changes(&fake, &list(&to, &from)).expect("restored");
    assert_eq!(*fake.memory.borrow(), before);
}

#[test]
fn a_compiled_method_stops_everything_before_a_write() {
    let mut fake = Fake::new();
    fake.compiled = Some(12);
    let (from, to) = changes(&fake.memory.borrow());

    let error = write_changes(&fake, &list(&from, &to)).expect_err("refused");
    assert!(error.to_string().starts_with("m12: compiled"));
    assert_eq!(fake.writes.get(), 0);
}

#[test]
fn a_failed_write_puts_back_what_was_written() {
    let fake = Fake::new();
    // The second write leaves one byte of the patch, as a half-done write would.
    fake.torn_at.set(Some((12, 0xbb)));
    let before = fake.memory.borrow().clone();
    let (from, to) = changes(&before);

    let error = write_changes(&fake, &list(&from, &to)).expect_err("failed");
    assert!(error.to_string().ends_with("what was written is put back"));
    assert_eq!(*fake.memory.borrow(), before);
}

#[test]
fn bytes_of_someone_else_are_not_rolled_back() {
    let fake = Fake::new();
    fake.torn_at.set(Some((12, 0x77)));
    let (from, to) = changes(&fake.memory.borrow());

    let error = write_changes(&fake, &list(&from, &to)).expect_err("failed");
    assert!(
        error
            .to_string()
            .contains("rollback failed: m12: the code was changed by someone else")
    );
    assert_eq!(fake.read(12, 1).unwrap(), [0x77]);
}
