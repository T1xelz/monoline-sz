//! The preload class index: one record of `classes.jar` that is not a class
//! but the names of every class of the client, one per line, encrypted with
//! AES-256-GCM (`[12-byte nonce][text][16-byte tag]`).
//!
//! Its entry name and key change with every client build, so both are found
//! by behaviour. The game reads it with a class that uses `GCMParameterSpec`
//! and zstd; the key is a static `()[B` method of that class that builds a
//! 32-byte array from constants. The entry is the record the GCM tag accepts.
//! See `docs/archive-decoder.md`.

use aes_gcm::aead::Aead;
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use cafebabe::attributes::AttributeData;
use cafebabe::bytecode::Opcode;
use cafebabe::constant_pool::{LiteralConstant, Loadable};
use cafebabe::{MethodAccessFlags, ParseOptions};

/// Names the reader refers to, as they stand in its constant pool.
const READER_USES: [&[u8]; 2] = [
    b"javax/crypto/spec/GCMParameterSpec",
    b"com/github/luben/zstd/Zstd",
];

const KEY: usize = 32;
const NONCE: usize = 12;

/// Keys built by the static `()[B` methods of the reader among `classes`.
#[must_use]
pub fn keys<'a>(classes: impl IntoIterator<Item = &'a [u8]>) -> Vec<[u8; KEY]> {
    classes
        .into_iter()
        .filter(|class| READER_USES.iter().all(|name| contains(class, name)))
        .flat_map(|class| {
            let mut options = ParseOptions::default();
            options.parse_bytecode(true);
            let Ok(parsed) = cafebabe::parse_class_with_options(class, &options) else {
                return Vec::new();
            };
            parsed
                .methods
                .iter()
                .filter(|method| {
                    method.access_flags.contains(MethodAccessFlags::STATIC)
                        && method.descriptor.to_string() == "()[B"
                })
                .filter_map(|method| {
                    method
                        .attributes
                        .iter()
                        .find_map(|attribute| match &attribute.data {
                            AttributeData::Code(code) => code.bytecode.as_ref(),
                            _ => None,
                        })
                })
                .filter_map(|bytecode| constant_array(&bytecode.opcodes))
                .collect()
        })
        .collect()
}

/// The text of the index, when `key` opens `data`.
#[must_use]
pub fn decrypt(key: &[u8; KEY], data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < NONCE {
        return None;
    }
    let (nonce, text) = data.split_at(NONCE);
    let cipher = Aes256Gcm::new_from_slice(key).ok()?;
    cipher.decrypt(&Nonce::try_from(nonce).ok()?, text).ok()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[derive(Clone, Copy)]
enum Value {
    Int(i32),
    Array,
}

/// The array a method returns when its code only fills a new byte array with
/// constants (`nop`s allowed); `None` for any other code or another length.
fn constant_array(opcodes: &[(usize, Opcode)]) -> Option<[u8; KEY]> {
    let mut stack: Vec<Value> = Vec::new();
    let mut array: Option<Vec<u8>> = None;
    for (_, opcode) in opcodes {
        let int = match opcode {
            Opcode::Nop => continue,
            Opcode::IconstM1 => Some(-1),
            Opcode::Iconst0 => Some(0),
            Opcode::Iconst1 => Some(1),
            Opcode::Iconst2 => Some(2),
            Opcode::Iconst3 => Some(3),
            Opcode::Iconst4 => Some(4),
            Opcode::Iconst5 => Some(5),
            Opcode::Bipush(value) => Some(i32::from(*value)),
            Opcode::Sipush(value) => Some(i32::from(*value)),
            Opcode::Ldc(Loadable::LiteralConstant(LiteralConstant::Integer(value)))
            | Opcode::LdcW(Loadable::LiteralConstant(LiteralConstant::Integer(value))) => {
                Some(*value)
            }
            _ => None,
        };
        if let Some(int) = int {
            stack.push(Value::Int(int));
            continue;
        }
        match opcode {
            Opcode::Newarray(_) if array.is_none() => {
                let Some(Value::Int(length)) = stack.pop() else {
                    return None;
                };
                array = Some(vec![0; usize::try_from(length).ok()?]);
                stack.push(Value::Array);
            }
            Opcode::Dup => stack.push(*stack.last()?),
            Opcode::Bastore => {
                let (Some(Value::Int(value)), Some(Value::Int(index)), Some(Value::Array)) =
                    (stack.pop(), stack.pop(), stack.pop())
                else {
                    return None;
                };
                let slot = array.as_mut()?.get_mut(usize::try_from(index).ok()?)?;
                // bastore keeps the low byte.
                *slot = value.to_le_bytes()[0];
            }
            Opcode::Areturn => {
                return matches!(stack.pop(), Some(Value::Array))
                    .then(|| array?.try_into().ok())
                    .flatten();
            }
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use cafebabe::bytecode::PrimitiveArrayType;

    #[test]
    fn a_filled_byte_array_is_read_and_other_code_is_not() {
        let mut code = vec![
            (0, Opcode::Bipush(32)),
            (0, Opcode::Newarray(PrimitiveArrayType::Byte)),
        ];
        for index in 0..32_i8 {
            code.extend([
                (0, Opcode::Dup),
                (0, Opcode::Nop),
                (0, Opcode::Bipush(index)),
                (0, Opcode::Bipush(-index)),
                (0, Opcode::Bastore),
            ]);
        }
        code.push((0, Opcode::Areturn));
        let key = constant_array(&code).unwrap();
        assert_eq!(key[0], 0);
        assert_eq!(key[1], 0xff);
        assert_eq!(key[31], (-31_i8).to_le_bytes()[0]);

        code.insert(2, (0, Opcode::AconstNull));
        assert!(constant_array(&code).is_none());
    }

    #[test]
    fn only_the_right_key_opens_the_index() {
        let key = [7; KEY];
        let nonce = [1; NONCE];
        let sealed = Aes256Gcm::new_from_slice(&key)
            .unwrap()
            .encrypt(&Nonce::from(nonce), b"java.lang.Object\n".as_slice())
            .unwrap();
        let data = [nonce.as_slice(), &sealed].concat();
        assert_eq!(decrypt(&key, &data).unwrap(), b"java.lang.Object\n");
        assert!(decrypt(&[8; KEY], &data).is_none());
    }
}
