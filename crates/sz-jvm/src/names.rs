//! Java names and strings as the JVM keeps them.

/// A simple name such as `classLoader`: no package separators or descriptor characters.
#[must_use]
pub fn is_identifier(text: &str) -> bool {
    !text.is_empty() && !text.contains(['.', ';', '[', '/', '<', '>', '\0'])
}

/// A field descriptor: `I`, `[J`, `Ljava/lang/String;`, up to 255 array dimensions.
#[must_use]
pub fn is_field_type(text: &str) -> bool {
    let element = text.trim_start_matches('[');
    if text.len() - element.len() > 255 {
        return false;
    }

    match element.as_bytes() {
        [b'B' | b'C' | b'D' | b'F' | b'I' | b'J' | b'S' | b'Z'] => true,
        [b'L', .., b';'] => {
            let class = &element[1..element.len() - 1];
            !class.is_empty() && !class.contains(['.', ';', '[', '\0'])
        }
        _ => false,
    }
}

/// Bytes that look like an internal class name: `[A-Za-z0-9_$/[;-]+`.
#[must_use]
pub fn is_symbol_text(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && bytes
            .iter()
            .all(|&byte| byte.is_ascii_alphanumeric() || b"_$/[;-".contains(&byte))
}

/// Bytes of a `java.lang.String` value: Latin-1 when `coder` is 0, UTF-16LE when 1.
#[must_use]
pub fn java_string(bytes: &[u8], coder: u8) -> String {
    if coder == 0 {
        bytes.iter().map(|&byte| char::from(byte)).collect()
    } else {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    }
}

#[cfg(test)]
mod tests {
    use super::{is_field_type, is_identifier, is_symbol_text, java_string};

    #[test]
    fn field_types() {
        for good in ["I", "[J", "[[Z", "Ljava/lang/String;", "[Lsz/A$B;"] {
            assert!(is_field_type(good), "{good}");
        }
        for bad in [
            "",
            "V",
            "II",
            "L;",
            "Ljava.lang.String;",
            "Ljava/lang/String",
            "name",
        ] {
            assert!(!is_field_type(bad), "{bad}");
        }
        assert!(!is_field_type(&format!("{}I", "[".repeat(256))));
    }

    #[test]
    fn identifiers() {
        assert!(is_identifier("classLoader"));
        assert!(
            is_identifier("I"),
            "a descriptor is an identifier too; callers tell them apart"
        );
        for bad in ["", "<init>", "a.b", "a/b", "[I"] {
            assert!(!is_identifier(bad), "{bad}");
        }
    }

    #[test]
    fn symbol_text_looks_like_a_class_name() {
        assert!(is_symbol_text(b"java/lang/Object"));
        assert!(is_symbol_text(b"[Lsz/A$1;"));
        assert!(!is_symbol_text(b""));
        assert!(!is_symbol_text(b"a b"));
        assert!(!is_symbol_text(b"java.lang.Object"));
    }

    #[test]
    fn strings_in_both_coders() {
        assert_eq!(java_string(b"java.lang.Class", 0), "java.lang.Class");
        assert_eq!(java_string(&[0x1f, 0x04, 0x40, 0x04], 1), "Пр");
    }
}
