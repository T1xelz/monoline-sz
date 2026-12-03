//! Code the interpreter runs: combined instructions and operands that name
//! cache entries translate back to standard bytecode.

mod common;

use sz_archive::record::Pool;
use sz_archive::record::runtime::{Linked, RuntimeCode, code_attribute};

use common::{format, pool_bytes};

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
