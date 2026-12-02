//! The record cipher and the scalar layer.
//!
//! A record is encrypted with an AES-like block cipher in CBC mode. The cipher
//! uses the game's own S-box, key and column mixing (all from [`CipherTables`]);
//! the IV is the last 16 characters of the record's entry name.
//!
//! The decrypted bytes are the *stream*. The game's class parser does not read
//! the stream directly but through one more layer, the *scalars*: every byte is
//! mixed with the two bytes after it. Records start with the E629 header in the
//! scalars.
//!
//! ```text
//! record ──decrypt──► stream ──scalars──► E629 class bytes
//!        ◄──encrypt──        ◄──encode───
//! ```

use md5::{Digest, Md5};

use crate::tables::CipherTables;
use crate::{Error, Result};

/// First two scalar bytes of every class record.
pub const RECORD_MAGIC: [u8; 2] = [0xe6, 0x29];

/// Inverse `ShiftRows`: output byte `i` comes from input byte `INVERSE_SHIFT_ROWS[i]`.
const INVERSE_SHIFT_ROWS: [usize; 16] = [0, 13, 10, 7, 4, 1, 14, 11, 8, 5, 2, 15, 12, 9, 6, 3];

/// The inverse mixing multiplies by these powers of the field generator.
const INVERSE_MIX_EXPONENTS: [usize; 4] = [253, 134, 238, 124];

/// Record cipher of one `jvm.dll` build, ready to use.
#[derive(Debug, Clone)]
pub struct Cipher {
    salt: [u8; 16],
    round_keys: Vec<[u8; 16]>,
    substitution: [u8; 256],
    inverse_substitution: [u8; 256],

    /// Inverse mixing: four multiplication tables, one per coefficient.
    inverse_mix: [[u8; 256]; 4],

    /// Forward mixing: the inverse of the inverse mixing matrix.
    forward_mix: [[u8; 4]; 4],

    field_logarithms: [u8; 256],
    field_exponents: [u8; 256],
    stream_table: [u8; 16],
}

/// A decrypted record: the stream and the scalars the class parser reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub stream: Vec<u8>,
    pub scalars: Vec<u8>,
}

impl Cipher {
    /// Prepare the cipher: expand the key and build the mixing tables.
    ///
    /// # Errors
    ///
    /// The mixing matrix built from the tables cannot be inverted.
    pub fn new(tables: &CipherTables) -> Result<Self> {
        let logarithms = &tables.field_logarithms;
        let exponents = &tables.field_exponents;

        let inverse_mix = INVERSE_MIX_EXPONENTS.map(|exponent| {
            let mut table = [0u8; 256];
            for value in 1..256 {
                table[value] = exponents[(usize::from(logarithms[value]) + exponent) % 255];
            }
            table
        });

        // The inverse mixing matrix is circulant: each row is the previous one rotated.
        let [a, b, c, d] = inverse_mix.map(|table| table[1]);
        let matrix = [[a, b, c, d], [d, a, b, c], [c, d, a, b], [b, c, d, a]];
        let field = Field {
            logarithms,
            exponents,
        };

        Ok(Self {
            salt: tables.salt,
            round_keys: expand_key(&tables.key, &tables.substitution, &tables.round_constants),
            substitution: tables.substitution,
            inverse_substitution: tables.inverse_substitution,
            inverse_mix,
            forward_mix: field.invert(matrix)?,
            field_logarithms: *logarithms,
            field_exponents: *exponents,
            stream_table: tables.stream_table,
        })
    }

    // ------------------------------------------------------------ names

    /// Entry name of a class: `md5(internal name + salt)` in lowercase hex.
    ///
    /// Both `java.lang.Object` and `java/lang/Object` give the same name.
    #[must_use]
    pub fn entry_name(&self, class_name: &str) -> String {
        let internal = class_name.replace('.', "/");

        let mut hash = Md5::new();
        hash.update(internal.as_bytes());
        hash.update(self.salt);

        hex::encode(hash.finalize())
    }

    /// CBC IV of a record: the last 16 characters of its entry name.
    ///
    /// # Errors
    ///
    /// `entry_name` is not 32 lowercase hex digits.
    pub fn iv(entry_name: &str) -> Result<[u8; 16]> {
        let valid = entry_name.len() == 32
            && entry_name
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        if !valid {
            return Err(Error::EntryName(entry_name.to_owned()));
        }

        let mut iv = [0u8; 16];
        iv.copy_from_slice(&entry_name.as_bytes()[16..]);
        Ok(iv)
    }

    // ------------------------------------------------------------ records

    /// Decrypt a record and check that it starts with the E629 class header.
    ///
    /// # Errors
    ///
    /// The record length is not a positive multiple of 16, or the result has no class header.
    pub fn decrypt_record(&self, encrypted: &[u8], iv: &[u8; 16]) -> Result<Record> {
        let stream = self.decrypt(encrypted, iv)?;
        let scalars = self.scalars(&stream);

        if !scalars.starts_with(&RECORD_MAGIC) {
            return Err(Error::RecordHeader);
        }

        Ok(Record { stream, scalars })
    }

    /// Decrypt CBC blocks into the stream.
    ///
    /// # Errors
    ///
    /// The length is not a positive multiple of 16.
    pub fn decrypt(&self, encrypted: &[u8], iv: &[u8; 16]) -> Result<Vec<u8>> {
        check_length(encrypted.len())?;

        let mut stream = Vec::with_capacity(encrypted.len());
        let mut previous = *iv;

        for block in encrypted.as_chunks::<16>().0 {
            let plain = self.decrypt_block(block);

            stream.extend(xor(&plain, &previous));
            previous = *block;
        }

        Ok(stream)
    }

    /// Encrypt a stream into CBC blocks: the inverse of [`Cipher::decrypt`].
    ///
    /// # Errors
    ///
    /// The length is not a positive multiple of 16.
    pub fn encrypt(&self, stream: &[u8], iv: &[u8; 16]) -> Result<Vec<u8>> {
        check_length(stream.len())?;

        let mut encrypted = Vec::with_capacity(stream.len());
        let mut previous = *iv;

        for block in stream.as_chunks::<16>().0 {
            previous = self.encrypt_block(&xor(block, &previous));
            encrypted.extend(previous);
        }

        Ok(encrypted)
    }

    // ------------------------------------------------------------ scalar layer

    /// Scalars of a stream: byte `i` is mixed with bytes `i + 1` and `i + 2`,
    /// so the result is two bytes shorter.
    #[must_use]
    pub fn scalars(&self, stream: &[u8]) -> Vec<u8> {
        stream
            .windows(3)
            .enumerate()
            .map(|(index, window)| {
                let [value, next, after] = [window[0], window[1], window[2]];
                let mask = self.stream_table[(index + 2 + usize::from(next)) & 0x0f];

                value.rotate_left(5) ^ after ^ mask
            })
            .collect()
    }

    /// Stream for the given scalars: the inverse of [`Cipher::scalars`].
    ///
    /// The scalars are padded with zeros so that the stream is a whole number of
    /// 16-byte blocks; the last two stream bytes are zero.
    ///
    /// # Errors
    ///
    /// The scalars do not start with a complete E629 class header.
    pub fn encode_scalars(&self, scalars: &[u8]) -> Result<Vec<u8>> {
        if scalars.len() < 8 || !scalars.starts_with(&RECORD_MAGIC) {
            return Err(Error::RecordHeader);
        }

        let length = (scalars.len() + 2).div_ceil(16) * 16;
        let mut stream = vec![0u8; length];

        // Byte `i` depends on bytes `i + 1` and `i + 2`, so the stream is built from the end.
        for index in (0..length - 2).rev() {
            let scalar = scalars.get(index).copied().unwrap_or(0);
            let mask = self.stream_table[(index + 2 + usize::from(stream[index + 1])) & 0x0f];

            stream[index] = (scalar ^ stream[index + 2] ^ mask).rotate_right(5);
        }

        Ok(stream)
    }

    // ------------------------------------------------------------ blocks

    fn decrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
        let rounds = self.round_keys.len();
        let mut state = xor(block, &self.round_keys[rounds - 1]);

        for round_key in self.round_keys[1..rounds - 1].iter().rev() {
            let shifted = xor(&self.inverse_shift_substitute(&state), round_key);
            state = self.inverse_mix_columns(&shifted);
        }

        xor(&self.inverse_shift_substitute(&state), &self.round_keys[0])
    }

    fn encrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
        let rounds = self.round_keys.len();
        let mut state = self.substitute_shift(&xor(block, &self.round_keys[0]));

        for round_key in &self.round_keys[1..rounds - 1] {
            let mixed = self.mix_columns(&state);
            state = self.substitute_shift(&xor(&mixed, round_key));
        }

        xor(&state, &self.round_keys[rounds - 1])
    }

    /// Inverse `ShiftRows`, then the inverse S-box.
    fn inverse_shift_substitute(&self, state: &[u8; 16]) -> [u8; 16] {
        INVERSE_SHIFT_ROWS.map(|from| self.inverse_substitution[usize::from(state[from])])
    }

    /// S-box, then `ShiftRows`: the inverse of [`Cipher::inverse_shift_substitute`].
    fn substitute_shift(&self, state: &[u8; 16]) -> [u8; 16] {
        let mut shifted = [0u8; 16];
        for (index, &to) in INVERSE_SHIFT_ROWS.iter().enumerate() {
            shifted[to] = self.substitution[usize::from(state[index])];
        }
        shifted
    }

    fn inverse_mix_columns(&self, state: &[u8; 16]) -> [u8; 16] {
        let [m0, m1, m2, m3] = &self.inverse_mix;
        let mut mixed = [0u8; 16];

        for column in 0..4 {
            let offset = column * 4;
            let [a, b, c, d] = [0, 1, 2, 3].map(|row| usize::from(state[offset + row]));

            mixed[offset] = m0[a] ^ m1[b] ^ m2[c] ^ m3[d];
            mixed[offset + 1] = m3[a] ^ m0[b] ^ m1[c] ^ m2[d];
            mixed[offset + 2] = m2[a] ^ m3[b] ^ m0[c] ^ m1[d];
            mixed[offset + 3] = m1[a] ^ m2[b] ^ m3[c] ^ m0[d];
        }

        mixed
    }

    fn mix_columns(&self, state: &[u8; 16]) -> [u8; 16] {
        let field = Field {
            logarithms: &self.field_logarithms,
            exponents: &self.field_exponents,
        };
        let mut mixed = [0u8; 16];

        for column in 0..4 {
            let offset = column * 4;

            for (row, coefficients) in self.forward_mix.iter().enumerate() {
                mixed[offset + row] = (0..4)
                    .map(|index| field.multiply(coefficients[index], state[offset + index]))
                    .fold(0, |sum, value| sum ^ value);
            }
        }

        mixed
    }
}

impl Record {
    /// `constant_pool_count` of the class file, stored in the header as `count + 0x4111`.
    ///
    /// # Errors
    ///
    /// The header is too short or the stored count is out of range.
    pub fn constant_pool_count(&self) -> Result<u16> {
        if self.scalars.len() < 8 || !self.scalars.starts_with(&RECORD_MAGIC) {
            return Err(Error::RecordHeader);
        }

        let stored = u16::from_be_bytes([self.scalars[6], self.scalars[7]]);
        match stored.checked_sub(0x4111) {
            Some(count) if count >= 1 => Ok(count),
            _ => Err(Error::PoolCount(stored)),
        }
    }
}

// ---------------------------------------------------------------- key schedule

/// AES-style key expansion with the game's S-box: one 16-byte key per round.
fn expand_key(
    key: &[u8; 16],
    substitution: &[u8; 256],
    round_constants: &[u8; 11],
) -> Vec<[u8; 16]> {
    let mut schedule = key.to_vec();

    for &round_constant in &round_constants[1..] {
        let length = schedule.len();

        // First word: the previous word rotated by one byte, through the S-box, plus the round constant.
        let previous = &schedule[length - 4..];
        let mut word = [previous[1], previous[2], previous[3], previous[0]]
            .map(|byte| substitution[usize::from(byte)]);
        word[0] ^= round_constant;

        for index in 0..4 {
            schedule.push(schedule[length - 16 + index] ^ word[index]);
        }

        // Three more words: the word four back xor the previous word.
        for _ in 0..12 {
            let length = schedule.len();
            schedule.push(schedule[length - 16] ^ schedule[length - 4]);
        }
    }

    schedule.as_chunks::<16>().0.to_vec()
}

// ---------------------------------------------------------------- GF(2^8)

/// Multiplication in GF(2^8) through the game's logarithm tables.
struct Field<'a> {
    logarithms: &'a [u8; 256],
    exponents: &'a [u8; 256],
}

impl Field<'_> {
    fn multiply(&self, left: u8, right: u8) -> u8 {
        if left == 0 || right == 0 {
            return 0;
        }

        let sum = usize::from(self.logarithms[usize::from(left)])
            + usize::from(self.logarithms[usize::from(right)]);
        self.exponents[sum % 255]
    }

    /// `left / right`; `right` must not be zero.
    fn divide(&self, left: u8, right: u8) -> u8 {
        if left == 0 {
            return 0;
        }

        let difference = 255 + usize::from(self.logarithms[usize::from(left)])
            - usize::from(self.logarithms[usize::from(right)]);
        self.exponents[difference % 255]
    }

    /// Inverse of a 4×4 matrix by Gauss–Jordan elimination.
    fn invert(&self, matrix: [[u8; 4]; 4]) -> Result<[[u8; 4]; 4]> {
        // Each row is the matrix row followed by the identity row.
        let mut rows = [[0u8; 8]; 4];
        for (index, row) in rows.iter_mut().enumerate() {
            row[..4].copy_from_slice(&matrix[index]);
            row[4 + index] = 1;
        }

        for column in 0..4 {
            let pivot = (column..4)
                .find(|&row| rows[row][column] != 0)
                .ok_or_else(|| Error::InvalidTable {
                    name: "cipher mixing matrix".to_owned(),
                    problem: "singular, the field tables are wrong".to_owned(),
                })?;
            rows.swap(column, pivot);

            let scale = rows[column][column];
            rows[column] = rows[column].map(|value| self.divide(value, scale));

            for row in 0..4 {
                if row == column {
                    continue;
                }

                let factor = rows[row][column];
                let pivot_row = rows[column];
                for (value, pivot_value) in rows[row].iter_mut().zip(pivot_row) {
                    *value ^= self.multiply(factor, pivot_value);
                }
            }
        }

        Ok(rows.map(|row| [row[4], row[5], row[6], row[7]]))
    }
}

// ---------------------------------------------------------------- helpers

fn check_length(length: usize) -> Result<()> {
    if length == 0 || !length.is_multiple_of(16) {
        return Err(Error::RecordLength(length));
    }
    Ok(())
}

fn xor(left: &[u8; 16], right: &[u8; 16]) -> [u8; 16] {
    std::array::from_fn(|index| left[index] ^ right[index])
}
