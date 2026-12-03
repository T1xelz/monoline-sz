//! Where the game's JVM keeps the members of its structures.
//!
//! `VMProtect` reordered the members of `Klass`, `ConstantPool` and `FieldInfo`,
//! and a rebuilt `jvm.dll` moves them again. So nothing here is written by
//! hand: [`discover`](crate::discover) measures every value on the running game,
//! and the result is saved to `data/jvm-layout.json` under the SHA-256 of
//! `jvm.dll`. A saved layout is checked against the game before it is used.
//!
//! Offsets are in bytes from the start of the structure; slots, positions and
//! strides of `FieldInfo` are in 16-bit words.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Changes when the set or meaning of the members changes; older saved layouts are measured again.
pub const VERSION: u32 = 2;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub jvm_sha256: String,
    pub version: u32,

    /// Compressed pointers (class pointers and object references) are `value << narrow_shift`.
    pub narrow_shift: u32,

    // Klass
    #[serde(with = "hex")]
    pub klass_next: u32,
    #[serde(with = "hex")]
    pub klass_loader_data: u32,
    #[serde(with = "hex")]
    pub klass_mirror: u32,
    #[serde(with = "hex")]
    pub klass_super: u32,
    #[serde(with = "hex")]
    pub klass_array_element: u32,
    #[serde(with = "hex")]
    pub klass_field_count: u32,

    // java.lang.Class (the mirror of a Klass)
    #[serde(with = "hex")]
    pub mirror_klass: u32,
    #[serde(with = "hex")]
    pub mirror_name: u32,
    #[serde(with = "hex")]
    pub mirror_class_loader: u32,

    // java.lang.String
    #[serde(with = "hex")]
    pub string_value: u32,
    #[serde(with = "hex")]
    pub string_coder: u32,

    // ClassLoaderData and java.lang.ClassLoader
    #[serde(with = "hex")]
    pub loader_data_classes: u32,
    #[serde(with = "hex")]
    pub class_loader_data: u32,
    #[serde(with = "hex")]
    pub class_loader_scl: u32,

    // ConstantPool and Symbol
    #[serde(with = "hex")]
    pub cp_tags: u32,
    #[serde(with = "hex")]
    pub cp_holder: u32,
    #[serde(with = "hex")]
    pub cp_symbols: u32,
    /// The protector permutes tag values; this one marks `Utf8` entries.
    pub cp_utf8_tag: u8,
    /// Bytes before the text of a `Symbol`.
    pub symbol_header: u32,

    // Klass virtual methods (vtable slots) that reach the constant pool and the field array
    pub slot_constant_pool: u32,
    pub slot_field_array: u32,

    // FieldInfo: one record of `field_stride` words
    pub field_stride: u32,
    pub field_flags: u32,
    pub field_name: u32,
    pub field_signature: u32,
    pub field_offset: u32,
    pub field_initval: u32,
}

impl Layout {
    /// The saved layout of this `jvm.dll`, or `None` when there is none of this [`VERSION`].
    ///
    /// # Errors
    ///
    /// The file exists but cannot be read or is not a layout file.
    pub fn load(path: &Path, jvm_sha256: &str) -> Result<Option<Self>> {
        let mut all = read_all(path)?;
        let Some(saved) = all.remove(jvm_sha256) else {
            return Ok(None);
        };

        if saved.get("version").and_then(serde_json::Value::as_u64) != Some(VERSION.into()) {
            return Ok(None);
        }
        serde_json::from_value(saved)
            .map(Some)
            .map_err(|source| Error::Json {
                path: path.to_owned(),
                source,
            })
    }

    /// Save into the layout file next to the other builds, replacing this build.
    ///
    /// # Errors
    ///
    /// The file cannot be read or written, or is not a layout file.
    pub fn save(&self, path: &Path) -> Result<()> {
        let json_error = |source| Error::Json {
            path: path.to_owned(),
            source,
        };

        let mut all = read_all(path)?;
        all.insert(
            self.jvm_sha256.clone(),
            serde_json::to_value(self).map_err(json_error)?,
        );

        let text = serde_json::to_string_pretty(&all).map_err(json_error)? + "\n";
        fs::write(path, text).map_err(|source| Error::Io {
            path: path.to_owned(),
            source,
        })
    }
}

fn read_all(path: &Path) -> Result<BTreeMap<String, serde_json::Value>> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|source| Error::Json {
            path: path.to_owned(),
            source,
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(source) => Err(Error::Io {
            path: path.to_owned(),
            source,
        }),
    }
}

/// Byte offsets are written as `"0x98"`: that is how they appear in disassembly.
mod hex {
    use serde::{Deserialize, Deserializer, Serializer, de};

    #[allow(clippy::trivially_copy_pass_by_ref)] // serde passes fields by reference
    pub fn serialize<S: Serializer>(value: &u32, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format!("{value:#x}"))
    }

    pub fn deserialize<'d, D: Deserializer<'d>>(deserializer: D) -> Result<u32, D::Error> {
        let text = String::deserialize(deserializer)?;
        let digits = text
            .strip_prefix("0x")
            .ok_or_else(|| de::Error::custom(format!("{text} is not 0x and hex digits")))?;
        u32::from_str_radix(digits, 16).map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::Layout;

    /// The layout measured on the first analysed build (`jvm-tools/data/jvm_layout.json` of `master`).
    pub fn first_build() -> Layout {
        Layout {
            jvm_sha256: "39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb".into(),
            version: super::VERSION,
            narrow_shift: 3,
            klass_next: 0x10,
            klass_loader_data: 0x30,
            klass_mirror: 0x98,
            klass_super: 0xc0,
            klass_array_element: 0xe8,
            klass_field_count: 0x1c0,
            mirror_klass: 0x50,
            mirror_name: 0x14,
            mirror_class_loader: 0x1c,
            string_value: 0xc,
            string_coder: 0x14,
            loader_data_classes: 0x30,
            class_loader_data: 0x40,
            class_loader_scl: 0x74,
            cp_tags: 0x10,
            cp_holder: 0x28,
            cp_symbols: 0x50,
            cp_utf8_tag: 10,
            symbol_header: 6,
            slot_constant_pool: 9,
            slot_field_array: 20,
            field_stride: 9,
            field_flags: 0,
            field_name: 4,
            field_signature: 1,
            field_offset: 5,
            field_initval: 3,
        }
    }

    #[test]
    fn saves_and_loads_next_to_other_builds() {
        let folder = std::env::temp_dir().join(format!("sz-jvm-layout-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("jvm-layout.json");
        std::fs::write(&path, r#"{"other": {"version": 1}}"#).unwrap();

        let layout = first_build();
        layout.save(&path).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains(r#""klass_mirror": "0x98""#),
            "offsets are hex"
        );
        assert!(text.contains(r#""other""#), "other builds stay");

        assert_eq!(
            Layout::load(&path, &layout.jvm_sha256).unwrap(),
            Some(layout)
        );
        assert_eq!(Layout::load(&path, "other").unwrap(), None, "older version");
        assert_eq!(Layout::load(&path, "missing").unwrap(), None);

        std::fs::remove_dir_all(folder).unwrap();
    }
}
