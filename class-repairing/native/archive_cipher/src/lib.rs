//! Record cipher of the STALZONE class archive, the hot loop of szdeob.decoder.
//!
//! Same algorithm as `ClassArchiveDecoder` in class_archive.py (which stays as the
//! reference and the fallback): AES-like block decryption with the game's tables
//! in CBC mode, then the "scalar" byte stream the JVM's class parser reads.
//! All tables come from Python, so nothing here is tied to one jvm.dll build.

use std::slice;

/// Decrypt one record.
///
/// * `data`, `len` — the encrypted record, `len` a multiple of 16
/// * `iv` — 16 bytes
/// * `round_keys` — `rounds` keys of 16 bytes, in expansion order
/// * `inverse` — inverse S-box (256), `mix` — four inverse-mix tables (4 * 256),
///   `shift` — inverse ShiftRows permutation (16), `stream_table` — 16 bytes
/// * `stream_out` — `len` bytes: the decrypted stream
/// * `decoded_out` — `len - 2` bytes: the bytes seen by the scalar readers
///
/// Returns 0, or -1 for a length that is not a positive multiple of 16.
///
/// # Safety
/// Every pointer must be valid for the sizes above.
#[no_mangle]
pub unsafe extern "C" fn decrypt_record(
    data: *const u8,
    len: usize,
    iv: *const u8,
    round_keys: *const u8,
    rounds: usize,
    inverse: *const u8,
    mix: *const u8,
    shift: *const u8,
    stream_table: *const u8,
    stream_out: *mut u8,
    decoded_out: *mut u8,
) -> i32 {
    if len == 0 || len % 16 != 0 || rounds < 2 {
        return -1;
    }
    let data = slice::from_raw_parts(data, len);
    let iv = slice::from_raw_parts(iv, 16);
    let keys = slice::from_raw_parts(round_keys, rounds * 16);
    let inverse = slice::from_raw_parts(inverse, 256);
    let mix = slice::from_raw_parts(mix, 4 * 256);
    let shift = slice::from_raw_parts(shift, 16);
    let table = slice::from_raw_parts(stream_table, 16);
    let stream = slice::from_raw_parts_mut(stream_out, len);
    let decoded = slice::from_raw_parts_mut(decoded_out, len - 2);
    let (m0, m1, m2, m3) = (&mix[0..256], &mix[256..512], &mix[512..768], &mix[768..1024]);
    let key = |round: usize| &keys[round * 16..round * 16 + 16];

    let mut previous = [0u8; 16];
    previous.copy_from_slice(iv);
    for (block, out) in data.chunks_exact(16).zip(stream.chunks_exact_mut(16)) {
        let mut state = [0u8; 16];
        let last = key(rounds - 1);
        for i in 0..16 {
            state[i] = block[i] ^ last[i];
        }
        for round in (1..rounds - 1).rev() {
            let k = key(round);
            let mut shifted = [0u8; 16];
            for i in 0..16 {
                shifted[i] = inverse[state[shift[i] as usize] as usize] ^ k[i];
            }
            for column in 0..4 {
                let o = column * 4;
                let (a, b, c, d) = (shifted[o] as usize, shifted[o + 1] as usize,
                                    shifted[o + 2] as usize, shifted[o + 3] as usize);
                state[o] = m0[a] ^ m1[b] ^ m2[c] ^ m3[d];
                state[o + 1] = m3[a] ^ m0[b] ^ m1[c] ^ m2[d];
                state[o + 2] = m2[a] ^ m3[b] ^ m0[c] ^ m1[d];
                state[o + 3] = m1[a] ^ m2[b] ^ m3[c] ^ m0[d];
            }
        }
        let first = key(0);
        for i in 0..16 {
            out[i] = inverse[state[shift[i] as usize] as usize] ^ first[i] ^ previous[i];
        }
        previous.copy_from_slice(block);
    }

    // The class parser's scalar readers use the next two encoded bytes.
    for i in 0..len - 2 {
        let value = stream[i];
        decoded[i] = value.rotate_left(5)
            ^ stream[i + 2]
            ^ table[(i + 2 + stream[i + 1] as usize) & 0x0f];
    }
    0
}

mod restore;

/// Parse the table blob of restore_class._native_tables(); null when it is invalid.
///
/// # Safety
/// `blob` must be valid for `len` bytes. The result lives until the process exits.
#[no_mangle]
pub unsafe extern "C" fn restore_config(blob: *const u8, len: usize) -> *mut restore::Config {
    let blob = slice::from_raw_parts(blob, len);
    match std::panic::catch_unwind(|| restore::Config::parse(blob)) {
        Ok(Ok(config)) => Box::into_raw(Box::new(config)),
        _ => std::ptr::null_mut(),
    }
}

/// Restore one decrypted record (`stream`) into a class file.
///
/// Returns 0 with `out` = name length (u32 LE), name bytes, class bytes and
/// `out_len` set; 1 when the record needs the Python decoder; 2 when `out` is
/// too small (`out_len` = bytes needed).
///
/// # Safety
/// `config` from restore_config; other pointers valid for their sizes.
#[no_mangle]
pub unsafe extern "C" fn restore_record(
    config: *const restore::Config,
    stream: *const u8,
    len: usize,
    count: u32,
    major: u16,
    minor: u16,
    out: *mut u8,
    capacity: usize,
    out_len: *mut usize,
) -> i32 {
    let config = &*config;
    let stream = slice::from_raw_parts(stream, len);
    let result = std::panic::catch_unwind(|| restore::restore(stream, count as usize, major, minor, config));
    let (name, class) = match result {
        Ok(Ok(value)) => value,
        _ => return 1,
    };
    let needed = 4 + name.len() + class.len();
    *out_len = needed;
    if needed > capacity {
        return 2;
    }
    let out = slice::from_raw_parts_mut(out, needed);
    out[..4].copy_from_slice(&(name.len() as u32).to_le_bytes());
    out[4..4 + name.len()].copy_from_slice(&name);
    out[4 + name.len()..].copy_from_slice(&class);
    0
}
