//! Class file → record → class file: the encoder against the decoder, with the
//! saved tables and format. The inputs in `fixtures/` are our own small classes,
//! built with `javac --release 8 -g Fixture.java Lambda.java`.
//!
//! The ignored test encodes every class of a jar of `sz decode`; the client is
//! not in the repository:
//!
//! ```powershell
//! $env:SZ_DECODED_JAR = "<absolute path>\out\global\static\decode\classes.jar"
//! cargo test --release -p sz-archive --test encode_class -- --ignored --nocapture
//! ```

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::PathBuf;

use cafebabe::attributes::AttributeData;
use sz_archive::record::{encode_class, restore};
use sz_archive::{Cipher, Format, Tables};

const JVM_SHA256: &str = "39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb";

fn data() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data")
}

fn tables() -> Tables {
    Tables::load(&data().join("jvm-tables.json"), JVM_SHA256).expect("saved tables load")
}

fn format() -> Format {
    Format::load(&data().join("formats"), JVM_SHA256).expect("saved format loads")
}

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    fs::read(&path).expect("fixture is checked in")
}

/// Everything of a class but its constant pool and raw code bytes, whose
/// indexes the encoder moves: names, flags, constants, parsed instructions,
/// exception tables and attributes, all with constants resolved.
fn shape(bytes: &[u8]) -> String {
    let mut class = cafebabe::parse_class(bytes).expect("a valid class");
    for method in &mut class.methods {
        for attribute in &mut method.attributes {
            if let AttributeData::Code(code) = &mut attribute.data {
                code.code = &[];
            }
        }
    }

    format!(
        "{} {} {:?} {:?} {:?} {:?}\n{:#?}\n{:#?}\n{:#?}",
        class.major_version,
        class.minor_version,
        class.access_flags,
        class.this_class,
        class.super_class,
        class.interfaces,
        class.fields,
        class.methods,
        class.attributes
    )
}

#[test]
fn fixture_restores_to_the_same_class() {
    let (tables, format) = (tables(), format());
    let cipher = Cipher::new(&tables.cipher).expect("cipher builds");
    let input = fixture("Fixture.class");

    let encoded = encode_class(&input, &tables, &format, &cipher).expect("encodes");
    assert_eq!(encoded.name, "Fixture");
    assert_eq!(encoded.entry_name, cipher.entry_name("Fixture"));

    let iv = Cipher::iv(&encoded.entry_name).unwrap();
    let record = cipher.decrypt_record(&encoded.bytes, &iv).unwrap();
    let restored = restore(&record, &tables, &format).expect("restores");
    assert_eq!(restored.name, "Fixture");

    let shape_in = shape(&input);
    assert_eq!(shape(&restored.bytes), shape_in);

    // The fixture covers what the record format holds.
    for part in [
        "ConstantValue",
        "Tableswitch",
        "Lookupswitch",
        "Ldc2W",
        "LineNumberTable",
        "StackMapTable",
        "LocalVariableTable",
        "RuntimeVisibleAnnotations",
        "ExceptionTableEntry",
        "SourceFile",
    ] {
        assert!(shape_in.contains(part), "fixture has no {part}");
    }
}

#[test]
fn invokedynamic_is_refused() {
    let (tables, format) = (tables(), format());
    let cipher = Cipher::new(&tables.cipher).expect("cipher builds");

    let error = encode_class(&fixture("Lambda.class"), &tables, &format, &cipher).unwrap_err();
    assert!(error.to_string().contains("invokedynamic"), "{error}");
}

#[test]
fn other_input_is_refused() {
    let (tables, format) = (tables(), format());
    let cipher = Cipher::new(&tables.cipher).expect("cipher builds");

    let error = encode_class(b"PK\x03\x04 not a class", &tables, &format, &cipher).unwrap_err();
    assert!(error.to_string().contains("not a class file"), "{error}");
}

/// Every class of a decoded jar restores to the same class, or is refused; the
/// reasons of refusal are counted.
#[test]
#[ignore = "needs a jar of sz decode: set SZ_DECODED_JAR"]
fn decoded_classes_restore_to_the_same_class() {
    let (tables, format) = (tables(), format());
    let cipher = Cipher::new(&tables.cipher).expect("cipher builds");
    let path = std::env::var("SZ_DECODED_JAR").expect("SZ_DECODED_JAR is set");
    let mut jar = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();

    let mut encoded = 0;
    let mut refused = BTreeMap::<String, usize>::new();
    for index in 0..jar.len() {
        let mut entry = jar.by_index(index).unwrap();
        let name = entry.name().unwrap().into_owned();
        if !name.to_ascii_lowercase().ends_with(".class") {
            continue;
        }
        let mut class = Vec::new();
        entry.read_to_end(&mut class).unwrap();

        match encode_class(&class, &tables, &format, &cipher) {
            Ok(record) => {
                let iv = Cipher::iv(&record.entry_name).unwrap();
                let decrypted = cipher.decrypt_record(&record.bytes, &iv).unwrap();
                let restored = restore(&decrypted, &tables, &format).expect("restores");
                assert_eq!(shape(&restored.bytes), shape(&class), "{name}");
                encoded += 1;
            }
            Err(error) => {
                let reason: String = error
                    .to_string()
                    .chars()
                    .filter(|character| !character.is_ascii_digit())
                    .collect();
                *refused.entry(reason).or_default() += 1;
            }
        }
    }

    println!("{encoded} classes encoded; refused: {refused:#?}");
    assert!(encoded > 0, "no class encoded");
}
