//! Standard code → code the interpreter runs. `encode` checks itself by
//! translating back, so these tests mostly check what it accepts and the
//! operands of linked classes.

mod common;

use std::fs::File;
use std::path::PathBuf;

use sz_archive::record::Pool;
use sz_archive::record::encode::encode;
use sz_archive::record::runtime::{Linked, RuntimeCode, code_attribute};

use common::{format, pool_bytes};

/// The standard code `custom` translates to in a linked class.
fn translated(custom: &[u8], pool: &Pool, linked: &Linked) -> Vec<u8> {
    let code = RuntimeCode {
        bytes: custom,
        max_stack: 4,
        max_locals: 4,
        stack_map: &[],
        handlers: &[],
    };
    let attribute = code_attribute(&code, pool, Some(linked), &format(), None).expect("translates");
    let length = u32::from_be_bytes([attribute[4], attribute[5], attribute[6], attribute[7]]);
    attribute[8..8 + length as usize].to_vec()
}

#[test]
fn branches_and_switches_are_laid_out_again() {
    let pool = Pool::parse(&pool_bytes()).expect("a valid pool");
    let code = [
        0x1a, // 0: iload_0
        0xaa, 0, 0, // 1: tableswitch, padding
        0, 0, 0, 23, // default -> 24
        0, 0, 0, 0, 0, 0, 0, 1, // 0..=1
        0, 0, 0, 25, 0, 0, 0, 23, // 0 -> 26, 1 -> 24
        0x03, 0xac, // 24: iconst_0, ireturn
        0x1a, 0x99, 0xff, 0xff, // 26: iload_0, 27: ifeq -1 -> 26
        0xa7, 0xff, 0xe7, // 30: goto -25 -> 5, inside the switch
    ];
    // A branch into the middle of an instruction is refused.
    assert!(encode(&code, &pool, &format(), None, Some, 0).is_err());

    let mut fixed = code;
    fixed[31..33].copy_from_slice(&(-6i16).to_be_bytes()); // goto -> 24
    encode(&fixed, &pool, &format(), None, Some, 0).expect("encodes");

    // After nops the switch is aligned from the real start, whatever the padding.
    for padding in 1..=4 {
        let padded = encode(&fixed, &pool, &format(), None, Some, padding).expect("encodes");
        assert!(
            padded[..padding].iter().all(|&opcode| opcode == 0x05),
            "custom nops"
        );
    }

    let lookup = [
        0x1a, // 0: iload_0
        0xab, 0, 0, // 1: lookupswitch
        0, 0, 0, 27, // default -> 28
        0, 0, 0, 2, // two pairs
        0, 0, 0, 1, 0, 0, 0, 29, // 1 -> 30
        0, 0, 0, 7, 0, 0, 0, 27, // 7 -> 28
        0x03, 0xac, // 28
        0x04, 0xac, // 30
    ];
    encode(&lookup, &pool, &format(), None, Some, 0).expect("encodes");
    let mut unsorted = lookup;
    unsorted[12..28].rotate_left(8);
    assert!(encode(&unsorted, &pool, &format(), None, Some, 0).is_err());
}

#[test]
fn linked_operands_name_cache_entries() {
    let pool = Pool::parse(&pool_bytes()).expect("a valid pool");
    let linked = Linked {
        cache: vec![8],
        references: vec![0, 2],
    };
    // ldc #2 (a string), aload_0, getfield #8, return.
    let code = [0x12, 2, 0x2a, 0xb4, 0, 8, 0xb1];
    let custom = encode(&code, &pool, &format(), Some(&linked), Some, 0).expect("encodes");

    assert_eq!(&custom[..2], &[0xe6, 1], "fast_aldc of reference 1");
    let getfield = custom.len() - 4;
    assert_eq!(
        &custom[getfield + 1..getfield + 3],
        &[0, 0],
        "cache entry 0"
    );
    // The interpreter's ldc of a string reads back as ldc_w.
    assert_eq!(
        translated(&custom, &pool, &linked),
        [0x13, 0, 2, 0x2a, 0xb4, 0, 8, 0xb1]
    );
}

#[test]
fn indexes_are_remapped_and_missing_ones_refused() {
    let pool = Pool::parse(&pool_bytes()).expect("a valid pool");
    // getstatic #20 in the source pool is #8 here.
    let code = [0xb2, 0, 20, 0x57, 0xb1];
    let remap = |index| (index == 20).then_some(8);
    encode(&code, &pool, &format(), None, remap, 0).expect("encodes");
    assert!(encode(&code, &pool, &format(), None, Some, 0).is_err());

    // invokedynamic is not supported.
    assert!(encode(&[0xba, 0, 8, 0, 0, 0xb1], &pool, &format(), None, Some, 0).is_err());
}

/// Every method of a decoded jar encodes: `cargo test -p sz-archive -- --ignored`
/// after `sz decode` (or `SZ_ENCODE_JAR=<jar>`).
#[test]
#[ignore = "needs a decoded classes.jar"]
fn every_method_of_the_client_encodes() {
    let path = std::env::var_os("SZ_ENCODE_JAR").map_or_else(
        || {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../out/global/static/decode/classes.jar")
        },
        PathBuf::from,
    );
    let mut jar = zip::ZipArchive::new(File::open(&path).expect("the jar")).expect("a zip");
    let format = format();
    let (mut methods, mut unsupported, mut failed) = (0, 0, Vec::new());

    for index in 0..jar.len() {
        let mut entry = jar.by_index(index).expect("an entry");
        if !entry.name().expect("a name").ends_with(".class") {
            continue;
        }
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes).expect("readable");
        let pool = Pool::of_class(&bytes).expect("a valid pool");
        let class = cafebabe::parse_class(&bytes).expect("a valid class");

        for method in &class.methods {
            for attribute in &method.attributes {
                let cafebabe::attributes::AttributeData::Code(code) = &attribute.data else {
                    continue;
                };
                methods += 1;
                if let Err(error) = encode(code.code, &pool, &format, None, Some, 0) {
                    if error.to_string().contains("is not supported") {
                        unsupported += 1;
                    } else if failed.len() < 20 {
                        failed.push(format!("{}.{}: {error}", class.this_class, method.name));
                    }
                }
            }
        }
    }
    println!("{methods} methods, {unsupported} with invokedynamic or jsr");
    assert!(methods > 0);
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn equal_constants_have_equal_keys_in_any_pool() {
    let pool = Pool::parse(&pool_bytes()).expect("a valid pool");
    // The same Fieldref A.f:I at index 1, its parts in another order.
    let mut bytes = vec![0, 7];
    for (tag, body) in [
        (9, &[0, 3, 0, 6][..]),
        (1, b"\0\x01A"),
        (7, &[0, 2]),
        (1, b"\0\x01f"),
        (1, b"\0\x01I"),
        (12, &[0, 4, 0, 5]),
    ] {
        bytes.push(tag);
        bytes.extend_from_slice(body);
    }
    let other = Pool::parse(&bytes).expect("a valid pool");

    assert_eq!(pool.key(8), other.key(1));
    assert_ne!(pool.key(8), other.key(6), "a name-and-type is not a field");
    assert_eq!(pool.key(0), None);
}
