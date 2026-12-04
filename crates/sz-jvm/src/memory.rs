//! Reads of the game's memory through a page cache.
//!
//! Measuring the layout reads the same few pages thousands of times; the
//! emulator copies pages too. Each page is read from the game once per
//! [`Memory`]. Structures change while the game runs, so a reader that needs
//! fresh bytes makes a new [`Memory`].

use std::cell::RefCell;
use std::collections::HashMap;

use sz_emulator::{PAGE, Source};
use sz_process::Process;

/// Addresses below this are never mapped in a Windows process.
const LOWEST: u64 = 0x10000;

/// Addresses from here on are kernel space.
const HIGHEST: u64 = 1 << 47;

pub struct Memory<'p> {
    process: &'p Process,
    pages: RefCell<HashMap<u64, Vec<u8>>>,
}

impl<'p> Memory<'p> {
    #[must_use]
    pub fn new(process: &'p Process) -> Self {
        Self {
            process,
            pages: RefCell::new(HashMap::new()),
        }
    }

    #[must_use]
    pub fn process(&self) -> &'p Process {
        self.process
    }

    /// `length` bytes at `address`, or `None` when some of them cannot be read.
    #[must_use]
    pub fn read(&self, address: u64, length: usize) -> Option<Vec<u8>> {
        let end = address.checked_add(length as u64)?;
        if address < LOWEST || end > HIGHEST {
            return None;
        }

        let mut bytes = Vec::with_capacity(length);
        let mut at = address;
        while at < end {
            let base = at & !(PAGE - 1);
            let take = (end - at).min(base + PAGE - at);
            let start = usize::try_from(at - base).ok()?;
            let take = usize::try_from(take).ok()?;

            let mut pages = self.pages.borrow_mut();
            let page = if let Some(page) = pages.get(&base) {
                page
            } else {
                let page = self.process.read(base, usize::try_from(PAGE).ok()?).ok()?;
                pages.entry(base).or_insert(page)
            };
            bytes.extend_from_slice(&page[start..start + take]);
            at += take as u64;
        }
        Some(bytes)
    }

    #[must_use]
    pub fn u8(&self, address: u64) -> Option<u8> {
        self.read(address, 1).map(|bytes| bytes[0])
    }

    #[must_use]
    pub fn u16(&self, address: u64) -> Option<u16> {
        self.read(address, 2).map(|bytes| u16_at(&bytes, 0))
    }

    #[must_use]
    pub fn u32(&self, address: u64) -> Option<u32> {
        self.read(address, 4).map(|bytes| u32_at(&bytes, 0))
    }

    #[must_use]
    pub fn u64(&self, address: u64) -> Option<u64> {
        self.read(address, 8).map(|bytes| u64_at(&bytes, 0))
    }
}

impl Source for Memory<'_> {
    fn page(&self, base: u64) -> Option<Vec<u8>> {
        self.read(base, usize::try_from(PAGE).ok()?)
    }
}

// Little-endian values inside bytes already read. Offsets come from the layout
// and stay inside the bytes read for them, so a short slice is a bug: it panics.

#[must_use]
pub fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().expect("2 bytes"))
}

#[must_use]
pub fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("4 bytes"))
}

#[must_use]
pub fn i32_at(bytes: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("4 bytes"))
}

#[must_use]
pub fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().expect("8 bytes"))
}
