//! The record of a patch, saved before the first write: what was in memory,
//! what was written, and the run of the game it belongs to. Restoring takes
//! the patch back from it.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sz_archive::Format;
use sz_jvm::Jvm;

use crate::apply::Change;
use crate::{Error, Plan, Result};

const FORMAT: &str = "sz-patch-1";

/// One run of the game with one `jvm.dll`: addresses in a backup mean
/// something only there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub pid: u32,
    /// Start time of the process: Windows reuses pids.
    pub created: u64,
    pub jvm_sha256: String,
    pub jvm_base: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Backup {
    pub format: String,
    pub identity: Identity,
    pub class: String,
    pub klass: u64,
    /// SHA-256 of the class file as dumped before and after the patch.
    pub before_sha256: String,
    pub after_sha256: String,
    pub methods: Vec<Saved>,
}

/// The code of one method, before and after.
#[derive(Debug, Serialize, Deserialize)]
pub struct Saved {
    pub name: String,
    pub descriptor: String,
    pub method: u64,
    pub address: u64,
    #[serde(with = "hex")]
    pub original: Vec<u8>,
    #[serde(with = "hex")]
    pub patch: Vec<u8>,
}

impl Backup {
    /// The backup of a ready plan.
    ///
    /// # Errors
    ///
    /// The plan is blocked or has nothing to write.
    pub fn of(plan: &Plan, identity: Identity) -> Result<Self> {
        let Some(after) = plan.after.as_ref().filter(|_| plan.is_ready()) else {
            return Err(Error::Refused("the plan is not ready to write".to_owned()));
        };
        let methods = plan
            .methods
            .iter()
            .filter_map(|method| match &method.status {
                crate::Status::Ready(write) => Some(Saved {
                    name: method.name.clone(),
                    descriptor: method.descriptor.clone(),
                    method: write.method,
                    address: write.address,
                    original: write.original.clone(),
                    patch: write.patch.clone(),
                }),
                _ => None,
            })
            .collect();
        Ok(Self {
            format: FORMAT.to_owned(),
            identity,
            class: plan.class.clone(),
            klass: plan.klass,
            before_sha256: sha256(&plan.before),
            after_sha256: sha256(after),
            methods,
        })
    }

    /// Save to `path`, which must not exist yet.
    ///
    /// # Errors
    ///
    /// The file exists or cannot be written.
    pub fn save(&self, path: &Path) -> Result<()> {
        let io = |source| Error::Io {
            path: path.to_owned(),
            source,
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(io)?;
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|error| Error::Refused(format!("cannot write the backup: {error}")))?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(io)?;
        file.write_all(text.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(io)
    }

    /// # Errors
    ///
    /// The file cannot be read or is not a backup of this format.
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(|source| Error::Io {
            path: path.to_owned(),
            source,
        })?;
        let backup: Self = serde_json::from_str(&text)
            .map_err(|error| Error::Refused(format!("{}: {error}", path.display())))?;
        if backup.format != FORMAT {
            return Err(Error::Refused(format!(
                "{}: format {}, not {FORMAT}",
                path.display(),
                backup.format
            )));
        }
        Ok(backup)
    }

    /// The writes that apply the patch, or with `restoring` take it back.
    #[must_use]
    pub fn changes(&self, restoring: bool) -> Vec<Change<'_>> {
        self.methods
            .iter()
            .map(|saved| {
                let (from, to) = if restoring {
                    (&saved.patch, &saved.original)
                } else {
                    (&saved.original, &saved.patch)
                };
                Change {
                    what: format!("{}{}", saved.name, saved.descriptor),
                    method: saved.method,
                    address: saved.address,
                    from,
                    to,
                }
            })
            .collect()
    }

    /// The game is the run the backup was made in, and the class and its
    /// methods are where they were.
    ///
    /// # Errors
    ///
    /// Something differs; the message says what.
    pub fn check(&self, jvm: &Jvm, identity: &Identity) -> Result<()> {
        if *identity != self.identity {
            return Err(Error::Refused(format!(
                "the backup is of another run of the game or jvm.dll: {:?}, the game is {identity:?}",
                self.identity
            )));
        }
        if jvm.find_class(&self.class)? != self.klass {
            return Err(Error::Refused(format!("{} moved", self.class)));
        }
        let methods = jvm.declared_methods(self.klass)?;
        for saved in &self.methods {
            let found = methods
                .iter()
                .find(|method| method.name == saved.name && method.descriptor == saved.descriptor);
            let in_place = found.is_some_and(|method| {
                method.address == saved.method
                    && method.code.as_ref().is_some_and(|code| {
                        code.address == saved.address && code.bytes.len() == saved.original.len()
                    })
            });
            if !in_place || saved.original.len() != saved.patch.len() {
                return Err(Error::Refused(format!(
                    "{}{} is not where the backup has it",
                    saved.name, saved.descriptor
                )));
            }
        }
        Ok(())
    }

    /// The class dumped from memory now is the one before the patch, or
    /// with `patched` the one after.
    ///
    /// # Errors
    ///
    /// The class cannot be dumped or differs.
    pub fn check_dump(&self, jvm: &Jvm, format: &Format, patched: bool) -> Result<()> {
        let dumped = sha256(&jvm.class_file(self.klass, format)?);
        let (expected, state) = if patched {
            (&self.after_sha256, "after")
        } else {
            (&self.before_sha256, "before")
        };
        if dumped == *expected {
            Ok(())
        } else {
            Err(Error::Refused(format!(
                "the class dumped from memory is not the one {state} the patch"
            )))
        }
    }
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
