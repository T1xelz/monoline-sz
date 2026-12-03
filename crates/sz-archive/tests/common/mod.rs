//! Helpers the test files share.

use std::path::PathBuf;

use sz_archive::Format;

const JVM_SHA256: &str = "39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb";

/// 1 Utf8 "s", 2 String #1, 3 Utf8 "A", 4 Class #3, 5 Utf8 "f", 6 Utf8 "I",
/// 7 `NameAndType` #5 #6, 8 `Fieldref` #4 #7.
pub fn pool_bytes() -> Vec<u8> {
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

pub fn format() -> Format {
    let data = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data");
    Format::load(&data.join("formats"), JVM_SHA256).expect("saved format loads")
}
