//! Where results go when no folder is given: `out/<client>/`, the same
//! folders the window uses.
//!
//! ```text
//! out/<client>/static/decode         sz decode
//! out/<client>/static/deobfuscate    sz deobfuscate, sz build
//! out/<client>/runtime/              sz build --runtime: input/, deobfuscate/
//! out/<client>/runtime/show          sz live show
//! out/<client>/runtime/patch         sz live patch; backups in runtime/patches
//! out/<client>/mappings              sz remap
//! ```
//!
//! The client is the one asked for with `--client`, else the one of the
//! client folder (`--game`, `SZ_GAME`), else the one of the running game.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use sz_process::{Client, Process};

/// The game's executable, as `--process` defaults to.
pub const GAME: &str = "stalzonew.exe";

pub struct Outputs(PathBuf);

impl Outputs {
    pub fn of(client: Client) -> Self {
        Self(client.out(Path::new("")))
    }

    pub fn decode(&self) -> PathBuf {
        self.0.join("static").join("decode")
    }

    pub fn deobfuscate(&self) -> PathBuf {
        self.0.join("static").join("deobfuscate")
    }

    pub fn runtime(&self) -> PathBuf {
        self.0.join("runtime")
    }

    pub fn show(&self) -> PathBuf {
        self.runtime().join("show")
    }

    pub fn patch(&self) -> PathBuf {
        self.runtime().join("patch")
    }

    pub fn patches(&self) -> PathBuf {
        self.runtime().join("patches")
    }

    pub fn mappings(&self) -> PathBuf {
        self.0.join("mappings")
    }
}

/// The client whose results are meant: asked for, of the client folder
/// `game` (or `SZ_GAME`), or of the running game.
pub fn client(asked: Option<Client>, game: Option<&Path>) -> Result<Client> {
    if let Some(client) = asked {
        return Ok(client);
    }
    let from_env = std::env::var_os("SZ_GAME")
        .filter(|game| !game.is_empty())
        .map(PathBuf::from);
    if let Some(game) = game.or(from_env.as_deref()) {
        return Client::of_path(game).with_context(|| {
            format!(
                "{} is not bin_global or bin_ru: pass --client global or --client ru",
                game.display()
            )
        });
    }
    running(None, GAME)
        .context("cannot tell the client: pass --client global or --client ru, or start the game")
}

/// The client of the running game `pid` (or the one named `process`).
pub fn running(pid: Option<u32>, process: &str) -> Option<Client> {
    let opened = match pid {
        Some(pid) => Process::open(pid),
        None => Process::find(process),
    };
    let executable = opened.ok()?.module(process).ok()?.path;
    Client::of_path(&executable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_client_asked_for_wins_then_the_client_folder() {
        let ru = Path::new(r"D:\STALZONE\bin_ru");
        assert_eq!(
            client(Some(Client::Global), Some(ru)).unwrap(),
            Client::Global
        );
        assert_eq!(client(None, Some(ru)).unwrap(), Client::Ru);
        assert!(client(None, Some(Path::new(r"D:\copy"))).is_err());
    }

    #[test]
    fn results_go_under_the_client() {
        let outputs = Outputs::of(Client::Ru);
        assert_eq!(outputs.decode(), Path::new("out/ru/static/decode"));
        assert_eq!(outputs.patches(), Path::new("out/ru/runtime/patches"));
        assert_eq!(outputs.mappings(), Path::new("out/ru/mappings"));
    }
}
