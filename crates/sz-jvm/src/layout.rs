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
pub const VERSION: u32 = 4;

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
    /// u16 access flags; the class-file ones are under `CLASS_MODIFIERS`.
    #[serde(with = "hex")]
    pub klass_access_flags: u32,
    /// u16 minor version, then u16 major.
    #[serde(with = "hex")]
    pub klass_version: u32,
    /// `Array<Klass*>` of all interfaces the class implements, its superclass's included.
    #[serde(with = "hex")]
    pub klass_interfaces: u32,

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
    /// The protector renumbered the tags of constant pool entries; these are its values.
    pub cp_utf8_tag: u8,
    /// A resolved class: the slot holds the `Klass*`.
    pub cp_class_tag: u8,
    /// A class not resolved yet: the slot holds the `Symbol*` of its name.
    pub cp_unresolved_class_tag: u8,
    pub cp_string_tag: u8,
    pub cp_integer_tag: u8,
    pub cp_float_tag: u8,
    pub cp_long_tag: u8,
    pub cp_double_tag: u8,
    pub cp_field_tag: u8,
    pub cp_method_tag: u8,
    pub cp_interface_method_tag: u8,
    pub cp_name_and_type_tag: u8,
    /// `ConstantPoolCache*`, null until the class is linked.
    #[serde(with = "hex")]
    pub cp_cache: u32,
    /// `Array<u2>*`: the constant pool index of each resolved reference (`ldc`
    /// of a string after linking names one by its resolved reference index).
    #[serde(with = "hex")]
    pub cp_reference_map: u32,

    // ConstantPoolCache: field and invoke instructions name an entry, not a pool index
    /// Pointer back to the `ConstantPool`.
    #[serde(with = "hex")]
    pub cache_pool: u32,
    /// u32 count of entries.
    #[serde(with = "hex")]
    pub cache_length: u32,
    /// u16 constant pool index of the first entry; the next one is `cache_stride` further.
    #[serde(with = "hex")]
    pub cache_first_index: u32,
    #[serde(with = "hex")]
    pub cache_stride: u32,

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

    // Methods: the Klass slot that reaches the method array, the method count in Klass
    pub slot_method_array: u32,
    #[serde(with = "hex")]
    pub klass_method_count: u32,

    // Method and ConstMethod
    #[serde(with = "hex")]
    pub method_const_method: u32,
    #[serde(with = "hex")]
    pub const_method_constants: u32,
    #[serde(with = "hex")]
    pub const_method_size_of_parameters: u32,
    #[serde(with = "hex")]
    pub method_flags: u32,
    /// Functions that give the constant pool index of a method's name and
    /// descriptor (`RCX` = `Method*`), as offsets from the start of `jvm.dll`.
    #[serde(with = "hex")]
    pub method_name_decoder: u32,
    #[serde(with = "hex")]
    pub method_signature_decoder: u32,
    #[serde(with = "hex")]
    pub method_i2i_entry: u32,
    #[serde(with = "hex")]
    pub method_from_interpreted_entry: u32,
    #[serde(with = "hex")]
    pub method_from_compiled_entry: u32,
    /// The `nmethod` of compiled code, or zero.
    #[serde(with = "hex")]
    pub method_code: u32,
    /// Native methods only: their implementation, after the `Method`.
    #[serde(with = "hex")]
    pub method_native_function: u32,
    /// Function that gives the code size of a method (`RCX` = `Method*`), from the start of `jvm.dll`.
    #[serde(with = "hex")]
    pub method_code_size_decoder: u32,

    // ConstMethod: the class file of a method
    /// u32 size of the whole `ConstMethod` in 8-byte words.
    #[serde(with = "hex")]
    pub const_method_size: u32,
    /// Where the code starts: the size of the header. Tables follow the code.
    #[serde(with = "hex")]
    pub const_method_code: u32,
    /// u16 flags of the tables after the code (`HotSpot` meanings).
    #[serde(with = "hex")]
    pub const_method_flags: u32,
    #[serde(with = "hex")]
    pub const_method_max_stack: u32,
    #[serde(with = "hex")]
    pub const_method_max_locals: u32,
    /// `Array<u1>*` with the `StackMapTable` attribute, or null.
    #[serde(with = "hex")]
    pub const_method_stack_map: u32,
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
        let layout: Self = serde_json::from_value(saved).map_err(|source| Error::Json {
            path: path.to_owned(),
            source,
        })?;
        if layout.jvm_sha256 != jvm_sha256 {
            return Err(Error::Layout(format!(
                "{}: entry for {jvm_sha256} contains layout for {}",
                path.display(),
                layout.jvm_sha256
            )));
        }
        Ok(Some(layout))
    }

    /// Save into the layout file next to the other builds, replacing this build.
    ///
    /// # Errors
    ///
    /// The file cannot be read or written, or is not a layout file.
    pub fn save(&self, path: &Path) -> Result<()> {
        Ok(sz_archive::build_cache::save(path, &self.jvm_sha256, self)?)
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

    /// The layout measured on the first analysed build (`jvm-tools/data/jvm_layout.json` and
    /// `jvm-native` of `master`).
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
            klass_access_flags: 0x90,
            klass_version: 0x120,
            klass_interfaces: 0x118,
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
            cp_class_tag: 15,
            cp_unresolved_class_tag: 100,
            cp_string_tag: 18,
            cp_integer_tag: 11,
            cp_float_tag: 9,
            cp_long_tag: 8,
            cp_double_tag: 5,
            cp_field_tag: 4,
            cp_method_tag: 6,
            cp_interface_method_tag: 3,
            cp_name_and_type_tag: 7,
            cp_cache: 0x40,
            cp_reference_map: 0x30,
            cache_pool: 0x8,
            cache_length: 0x0,
            cache_first_index: 0x20,
            cache_stride: 0x20,
            symbol_header: 6,
            slot_constant_pool: 9,
            slot_field_array: 20,
            field_stride: 9,
            field_flags: 0,
            field_name: 4,
            field_signature: 1,
            field_offset: 5,
            field_initval: 3,
            slot_method_array: 21,
            klass_method_count: 0x130,
            method_const_method: 0x28,
            const_method_constants: 0x40,
            const_method_size_of_parameters: 0x20,
            method_flags: 0x10,
            method_name_decoder: 0x00ef_dc70,
            method_signature_decoder: 0x00ef_d9c0,
            method_i2i_entry: 0x8,
            method_from_interpreted_entry: 0x50,
            method_from_compiled_entry: 0x38,
            method_code: 0x20,
            method_native_function: 0x60,
            method_code_size_decoder: 0x00cc_42a0,
            const_method_size: 0xc,
            const_method_code: 0x48,
            const_method_flags: 0x10,
            const_method_max_stack: 0xa,
            const_method_max_locals: 0x36,
            const_method_stack_map: 0x18,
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

        let sha = &first_build().jvm_sha256;
        std::fs::write(&path, text.replacen(sha, "wrong-build", 1)).unwrap();
        assert!(Layout::load(&path, "wrong-build").is_err());

        std::fs::remove_dir_all(folder).unwrap();
    }
}
