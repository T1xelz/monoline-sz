//! Container checks: a small jar built in the test, and the installed game client.
//!
//! The client test is ignored by default because the game is not in the
//! repository. Run it with the path to the client's `bin_global`:
//!
//! ```powershell
//! $env:SZ_GAME = "C:\Program Files (x86)\Steam\steamapps\common\STALZONE\bin_global"
//! cargo test -p sz-archive --test container -- --ignored --nocapture
//! ```

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use sz_archive::container::is_record_name;
use sz_archive::{Cipher, Container, Error, Tables};
use zip::write::{SimpleFileOptions, ZipWriter};

const JVM_SHA256: &str = "39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb";

fn cipher() -> Cipher {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/jvm-tables.json");
    let tables = Tables::load(&path, JVM_SHA256).expect("saved tables load");

    Cipher::new(&tables.cipher).expect("cipher builds")
}

/// A jar with one encrypted record of `java/lang/Object` and one plain file.
fn small_jar(cipher: &Cipher, scalars: &[u8]) -> Vec<u8> {
    let entry = cipher.entry_name("java/lang/Object");
    let iv = Cipher::iv(&entry).unwrap();
    let record = cipher
        .encrypt(&cipher.encode_scalars(scalars).unwrap(), &iv)
        .unwrap();

    let mut jar = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();

    jar.start_file(&entry, options).unwrap();
    jar.write_all(&record).unwrap();

    jar.start_file("strings.dat", options).unwrap();
    jar.write_all(b"plain").unwrap();

    jar.finish().unwrap().into_inner()
}

#[test]
fn jar_entries_and_records_are_read() {
    let cipher = cipher();
    let scalars: Vec<u8> = [0xe6, 0x29].into_iter().chain(2..40).collect();
    let container = Container::from_bytes(small_jar(&cipher, &scalars)).unwrap();
    let entry = cipher.entry_name("java/lang/Object");

    assert_eq!(
        container.names().unwrap(),
        vec![entry.clone(), "strings.dat".to_owned()]
    );
    assert_eq!(container.record_names().unwrap(), vec![entry.clone()]);
    assert_eq!(container.read("strings.dat").unwrap(), b"plain");

    let record = container
        .read_record(&cipher, &entry, &Cipher::iv(&entry).unwrap())
        .unwrap();
    assert_eq!(&record.scalars[..scalars.len()], scalars.as_slice());
}

#[test]
fn missing_entries_and_garbage_are_reported() {
    let cipher = cipher();
    let container =
        Container::from_bytes(small_jar(&cipher, &[0xe6, 0x29, 0, 0, 0, 0, 0x41, 0x12])).unwrap();

    assert!(matches!(container.read("absent"), Err(Error::MissingEntry(name)) if name == "absent"));
    assert!(matches!(
        Container::from_bytes(b"not an archive".to_vec()),
        Err(Error::Archive(_))
    ));
}

#[test]
fn record_names_are_32_lowercase_hex_digits() {
    assert!(is_record_name("c14f5b29590d12e945cb0f3a42112a91"));
    assert!(!is_record_name("C14F5B29590D12E945CB0F3A42112A91"));
    assert!(!is_record_name("strings.dat"));
}

/// Decrypt every record of the installed client with its own entry name as IV.
///
/// Variants of class families use another IV, so they fail the header check here.
/// `classes.jar` also has one hex-named blob that is not a record at all (its
/// length is not a multiple of 16). Everything else must decrypt.
#[test]
#[ignore = "needs the game client: set SZ_GAME to its bin_global folder"]
fn every_record_of_the_client_decrypts() {
    let game = PathBuf::from(std::env::var("SZ_GAME").expect("SZ_GAME is set"));
    let cipher = cipher();

    for archive in ["classes.jar", "libs.jar", "win64/java/lib/modules"] {
        let (decrypted, failed) = decrypt_all(&cipher, &game.join(archive));
        println!("{archive}: {decrypted} decrypted, {failed} variants or blobs");

        assert!(decrypted > 0, "{archive} has no records");
        if archive != "classes.jar" {
            assert_eq!(failed, 0, "{archive} has records that do not decrypt");
        }
    }
}

fn decrypt_all(cipher: &Cipher, path: &Path) -> (usize, usize) {
    let container = Container::open(path).unwrap();
    let mut decrypted = 0;
    let mut failed = 0;

    for name in container.record_names().unwrap() {
        let iv = Cipher::iv(&name).unwrap();

        match container.read_record(cipher, &name, &iv) {
            Ok(record) => {
                record.constant_pool_count().unwrap();
                decrypted += 1;
            }
            Err(Error::RecordHeader | Error::RecordLength(_)) => failed += 1,
            Err(error) => panic!("{}: {name}: {error}", path.display()),
        }
    }

    (decrypted, failed)
}
