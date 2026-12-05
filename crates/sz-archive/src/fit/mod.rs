//! The record format of a `jvm.dll` build, fitted from records the game's
//! parser was traced on and the same classes in plain form
//! (docs/data-discovery.md, 7b).

mod chain;
mod code_size;
mod compare;
pub mod events;
mod fields;
mod hierarchy;
mod method_matching;
mod method_reference;
mod methods;
pub mod pool;
pub mod walk;

pub use chain::{Chain, solve, solve_most};
pub use compare::{Report, compare};

/// Distinct method flag words in a standard reference class.
#[must_use]
pub fn method_flag_values(class: &[u8]) -> std::collections::BTreeSet<u16> {
    cafebabe::parse_class(class).map_or_else(
        |_| std::collections::BTreeSet::new(),
        |parsed| {
            parsed
                .methods
                .iter()
                .map(|method| method.access_flags.bits())
                .collect()
        },
    )
}

/// One access of the parser to its stream buffer, at an offset into the stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    Read { offset: usize, size: usize },
    Write { offset: usize, bytes: Vec<u8> },
}

/// The stream as the parser left it: `stream` with every write applied.
#[must_use]
pub fn final_stream(stream: &[u8], accesses: &[Access]) -> Vec<u8> {
    let mut bytes = stream.to_vec();
    for access in accesses {
        if let Access::Write {
            offset,
            bytes: written,
        } = access
        {
            let end = (offset + written.len()).min(bytes.len());
            if *offset < end {
                bytes[*offset..end].copy_from_slice(&written[..end - offset]);
            }
        }
    }
    bytes
}
