//! Code the interpreter runs: combined instructions and operands that name
//! cache entries translate back to standard bytecode.

use std::path::PathBuf;

use sz_archive::Format;
use sz_archive::record::Pool;
use sz_archive::record::runtime::{Linked, RuntimeCode, code_attribute};

const JVM_SHA256: &str = "39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb";

/// 1 Utf8 "s", 2 String #1, 3 Utf8 "A", 4 Class #3, 5 Utf8 "f", 6 Utf8 "I",
/// 7 `NameAndType` #5 #6, 8 `Fieldref` #4 #7.
fn pool_bytes() -> Vec<u8> {
    let mut bytes = vec![0, 9];
    for (tag, body) in [
        (1, &b"\0\x01s"[..]),
        (8, &[0, 1]),
        (1, b"\0\x01A"),
        (7, &[0, 3]),
        (1, b"\0\x01f"),
        (1, b"\0\x01I"),
        (12, &[0, 5, 0, 6]),
        (9, &[0, 4, 0, 7]),
    ] {
        bytes.push(tag);
        bytes.extend_from_slice(body);
    }
    bytes
}

fn format() -> Format {
    let data = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data");
    Format::load(&data.join("formats"), JVM_SHA256).expect("saved format loads")
}

#[test]
fn linked_operands_name_pool_entries_again() {
    let pool = Pool::parse(&pool_bytes()).expect("a valid pool");
    // fast_aldc_w reference 1; aload_0 + getfield of cache entry 0; return.
    let bytes = [0xe7, 0x01, 0x00, 0xe0, 0xb4, 0x00, 0x00, 0xed];
    let code = RuntimeCode {
        bytes: &bytes,
        max_stack: 2,
        max_locals: 1,
        stack_map: &[],
        handlers: &[[3, 7, 7, 4]],
    };
    let linked = Linked {
        cache: vec![8],
        references: vec![0, 2],
    };

    let attribute =
        code_attribute(&code, &pool, Some(&linked), &format(), None).expect("translates");
    let expected: &[u8] = &[
        0, 2, 0, 1, 0, 0, 0, 8, // max stack, max locals, code length
        0x13, 0, 2, 0x2a, 0xb4, 0, 8, 0xb1, // ldc_w #2, aload_0, getfield #8, return
        0, 1, 0, 3, 0, 7, 0, 7, 0, 4, // one handler, moved
        0, 0, // no attributes
    ];
    assert_eq!(attribute, expected);
}

#[test]
fn unlinked_operands_stay_pool_indexes() {
    let pool = Pool::parse(&pool_bytes()).expect("a valid pool");
    let bytes = [0xe0, 0xb4, 0x00, 0x08, 0xed];
    let code = RuntimeCode {
        bytes: &bytes,
        max_stack: 1,
        max_locals: 1,
        stack_map: &[],
        handlers: &[],
    };

    let attribute = code_attribute(&code, &pool, None, &format(), None).expect("translates");
    assert_eq!(&attribute[8..13], &[0x2a, 0xb4, 0, 8, 0xb1]);
}

#[test]
fn pools_with_broken_references_are_refused() {
    let mut bytes = pool_bytes();
    let last = bytes.len() - 1;
    bytes[last] = 6; // the Fieldref now names a Utf8 as its name-and-type
    assert!(Pool::parse(&bytes).is_err());
    assert!(Pool::parse(&bytes[..10]).is_err(), "cut short");
}
