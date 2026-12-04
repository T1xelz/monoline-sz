//! What is already built for a client, read from the outputs of `sz`: when,
//! and whether the static build still matches the installed client.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::client::jvm_sha256;

/// Output folders of one client, under its results folder: `static/` for
/// what is made from the client's files, `runtime/` for what is made from
/// the running game, `mappings/` from either.
pub struct Paths {
    pub decode: PathBuf,
    pub deobfuscate: PathBuf,
    pub runtime: PathBuf,
    pub remap: PathBuf,
}

impl Paths {
    pub fn of(out: &Path) -> Self {
        Self {
            decode: out.join("static").join("decode"),
            deobfuscate: out.join("static").join("deobfuscate"),
            runtime: out.join("runtime"),
            remap: out.join("mappings"),
        }
    }

    /// The classes a remap reads: `static/deobfuscate/`, or `runtime/deobfuscate/`.
    pub fn classes(&self, source: Source) -> PathBuf {
        match source {
            Source::Static => self.deobfuscate.clone(),
            Source::Runtime => self.runtime.join("deobfuscate"),
        }
    }
}

/// Where the classes come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The client's archives: every variant of every family.
    Static,
    /// The running game: the variants it loaded.
    Runtime,
}

pub struct Build {
    pub made: SystemTime,
    /// Why the build no longer matches the client; `None` when it does or
    /// cannot be told.
    pub stale: Option<String>,
}

pub struct Mappings {
    pub made: SystemTime,
    pub source: Option<Source>,
    pub classes: usize,
    pub methods: usize,
    pub fields: usize,
    /// Processors and variant checks that failed.
    pub problems: usize,
}

/// Everything built for one client.
pub struct Builds {
    pub statics: Option<Build>,
    pub runtime: Option<Build>,
    pub mappings: Option<Mappings>,
}

impl Builds {
    pub fn read(paths: &Paths, folder: Option<&Path>) -> Self {
        let statics = made(&paths.deobfuscate.join("report.json")).map(|made| Build {
            made,
            stale: folder.and_then(|folder| stale(&paths.decode, folder)),
        });
        let runtime = made(&paths.runtime.join("deobfuscate/report.json"))
            .map(|made| Build { made, stale: None });
        Self {
            statics,
            runtime,
            mappings: mappings(paths),
        }
    }

    /// The static build is there and matches the client.
    pub fn statics_current(&self) -> bool {
        self.statics
            .as_ref()
            .is_some_and(|build| build.stale.is_none())
    }
}

#[derive(Deserialize)]
struct DecodeReport {
    jvm_sha256: String,
    #[serde(default)]
    inputs: BTreeMap<String, Input>,
}

#[derive(Deserialize, PartialEq, Eq, Debug)]
struct Input {
    size: u64,
    modified: u64,
}

/// Why the build at `decode` is not of the client in `folder`, or `None`.
fn stale(decode: &Path, folder: &Path) -> Option<String> {
    let report = decode.join("report.json");
    let Ok(text) = fs::read_to_string(&report) else {
        return Some("нет отчёта сборки".to_owned());
    };
    let Ok(report) = serde_json::from_str::<DecodeReport>(&text) else {
        return Some("отчёт сборки не читается".to_owned());
    };
    if report.inputs.is_empty() {
        return Some("собраны старой версией программы".to_owned());
    }
    if jvm_sha256(folder).ok().as_ref() != Some(&report.jvm_sha256) {
        return Some("игра обновилась (другой jvm.dll)".to_owned());
    }
    for (name, input) in &report.inputs {
        if input_of(&folder.join(name)).as_ref() != Some(input) {
            return Some(format!("игра обновилась ({name} изменился)"));
        }
    }
    None
}

fn input_of(path: &Path) -> Option<Input> {
    let metadata = fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(Input {
        size: metadata.len(),
        modified: modified.as_secs(),
    })
}

fn made(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

#[derive(Deserialize)]
struct MappingsFile {
    inputs: MappingsInputs,
    processors: Vec<Processor>,
    #[serde(rename = "detectionChecks")]
    detection_checks: Vec<Check>,
    classes: serde_json::Map<String, serde_json::Value>,
    methods: serde_json::Map<String, serde_json::Value>,
    fields: serde_json::Map<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct MappingsInputs {
    jar: Option<String>,
}

#[derive(Deserialize)]
struct Processor {
    status: String,
}

#[derive(Deserialize)]
struct Check {
    ok: bool,
}

fn mappings(paths: &Paths) -> Option<Mappings> {
    let path = paths.remap.join("mappings.json");
    let file: MappingsFile = serde_json::from_str(&fs::read_to_string(&path).ok()?).ok()?;
    // The remapper records the absolute path of the jar it read.
    let jar = file.inputs.jar.map(PathBuf::from);
    let source = [Source::Static, Source::Runtime]
        .into_iter()
        .find(|source| {
            jar.as_deref().and_then(Path::parent) == Some(paths.classes(*source).as_path())
        });
    let problems = file
        .processors
        .iter()
        .filter(|processor| processor.status != "ok")
        .count()
        + file
            .detection_checks
            .iter()
            .filter(|check| !check.ok)
            .count();
    Some(Mappings {
        made: made(&path)?,
        source,
        classes: file.classes.len(),
        methods: file.methods.len(),
        fields: file.fields.len(),
        problems,
    })
}

/// "5 мин назад" and the like.
pub fn ago(time: SystemTime) -> String {
    let seconds = SystemTime::now()
        .duration_since(time)
        .map_or(0, |elapsed| elapsed.as_secs());
    match seconds {
        0..60 => "только что".to_owned(),
        60..3600 => format!("{} мин назад", seconds / 60),
        3600..86_400 => format!("{} ч назад", seconds / 3600),
        _ => format!("{} дн назад", seconds / 86_400),
    }
}

/// `n` with the word in its Russian form: `[1 класс, 2 класса, 5 классов]`.
pub fn count(n: usize, forms: [&str; 3]) -> String {
    let form = match (n % 10, n % 100) {
        (_, 11..=14) => forms[2],
        (1, _) => forms[0],
        (2..=4, _) => forms[1],
        _ => forms[2],
    };
    format!("{n} {form}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A client folder with `jvm.dll` and the three inputs, and a decode
    /// report of it, in a fresh temporary folder.
    fn client_and_report(name: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("sz-gui-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let folder = base.join("bin_global");
        let decode = base.join("decode");
        fs::create_dir_all(folder.join("win64/java/bin/server")).unwrap();
        fs::create_dir_all(folder.join("win64/java/lib")).unwrap();
        fs::create_dir_all(&decode).unwrap();
        fs::write(folder.join("win64/java/bin/server/jvm.dll"), b"jvm").unwrap();
        let mut inputs = serde_json::Map::new();
        for input in ["classes.jar", "libs.jar", "win64/java/lib/modules"] {
            fs::write(folder.join(input), input).unwrap();
            let found = input_of(&folder.join(input)).unwrap();
            inputs.insert(
                input.to_owned(),
                serde_json::json!({"size": found.size, "modified": found.modified}),
            );
        }
        let report = serde_json::json!({
            "jvm_sha256": jvm_sha256(&folder).unwrap(),
            "inputs": inputs,
        });
        fs::write(decode.join("report.json"), report.to_string()).unwrap();
        (folder, decode)
    }

    #[test]
    fn a_build_of_this_client_is_current() {
        let (folder, decode) = client_and_report("current");
        assert_eq!(stale(&decode, &folder), None);
    }

    #[test]
    fn a_changed_archive_or_jvm_makes_the_build_stale() {
        let (folder, decode) = client_and_report("archive");
        fs::write(folder.join("libs.jar"), "a longer libs.jar").unwrap();
        assert!(stale(&decode, &folder).is_some_and(|reason| reason.contains("libs.jar")));

        let (folder, decode) = client_and_report("jvm");
        fs::write(folder.join("win64/java/bin/server/jvm.dll"), b"another").unwrap();
        assert!(stale(&decode, &folder).is_some_and(|reason| reason.contains("jvm.dll")));
    }

    #[test]
    fn a_report_without_inputs_is_stale() {
        let (folder, decode) = client_and_report("old");
        fs::write(decode.join("report.json"), r#"{"jvm_sha256": "x"}"#).unwrap();
        assert!(stale(&decode, &folder).is_some());
    }

    #[test]
    fn counts_take_the_russian_form() {
        let forms = ["поле", "поля", "полей"];
        assert_eq!(count(71, forms), "71 поле");
        assert_eq!(count(65, forms), "65 полей");
        assert_eq!(count(3, forms), "3 поля");
        assert_eq!(count(12, forms), "12 полей");
        assert_eq!(count(111, forms), "111 полей");
    }
}
