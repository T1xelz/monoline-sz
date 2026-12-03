//! The two versions of the game client and where they are: the folder of the
//! installed client, its `jvm.dll`, the project's output folder for it.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Where Steam keeps the list of its libraries.
// shortcut: only the default Steam folder; read HKCU\Software\Valve\Steam\SteamPath
// when Steam installed elsewhere has to be found too (the folder can be picked by hand).
const STEAM: &str = r"C:\Program Files (x86)\Steam";

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Client {
    #[default]
    Global,
    Ru,
}

impl Client {
    pub const ALL: [Self; 2] = [Self::Global, Self::Ru];

    pub fn label(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Ru => "RU",
        }
    }

    /// Folder of this client inside the game folder.
    pub fn folder_name(self) -> &'static str {
        match self {
            Self::Global => "bin_global",
            Self::Ru => "bin_ru",
        }
    }

    /// The project's outputs for this client: `out/global`, `out/ru`.
    pub fn out(self, root: &Path) -> PathBuf {
        root.join("out").join(self.key())
    }

    /// Name in paths: `global`, `ru`.
    pub fn key(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Ru => "ru",
        }
    }

    /// The client a path belongs to: it goes through `bin_global` or `bin_ru`.
    pub fn of_path(path: &Path) -> Option<Self> {
        path.components().find_map(|component| match component {
            Component::Normal(name) => Self::ALL
                .into_iter()
                .find(|client| name.eq_ignore_ascii_case(client.folder_name())),
            _ => None,
        })
    }

    /// The installed client in a Steam library, if there is one.
    pub fn find(self) -> Option<PathBuf> {
        let list =
            fs::read_to_string(Path::new(STEAM).join(r"steamapps\libraryfolders.vdf")).ok()?;
        libraries(&list)
            .into_iter()
            .map(|library| {
                library
                    .join(r"steamapps\common\STALZONE")
                    .join(self.folder_name())
            })
            .find(|folder| check_folder(folder).is_ok())
    }
}

/// Why `folder` is not a client folder, or `Ok`.
pub fn check_folder(folder: &Path) -> Result<(), String> {
    for file in ["classes.jar", "win64/java/bin/server/jvm.dll"] {
        if !folder.join(file).is_file() {
            return Err(format!("в папке нет {file}"));
        }
    }
    Ok(())
}

/// SHA-256 of the client's `jvm.dll`: the build, which tables and layouts are kept under.
pub fn jvm_sha256(folder: &Path) -> std::io::Result<String> {
    let bytes = fs::read(folder.join("win64/java/bin/server/jvm.dll"))?;
    Ok(hex::encode(Sha256::digest(&bytes)))
}

/// Library folders listed in Steam's `libraryfolders.vdf`: its `"path"` lines.
fn libraries(vdf: &str) -> Vec<PathBuf> {
    vdf.lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("\"path\"")?.trim();
            let value = rest.strip_prefix('"')?.strip_suffix('"')?;
            Some(PathBuf::from(value.replace(r"\\", r"\")))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_libraries_are_read_from_the_path_lines() {
        let vdf = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t\t\"label\"\t\t\"\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\Games\"\n\t}\n}\n";
        assert_eq!(
            libraries(vdf),
            [
                PathBuf::from(r"C:\Program Files (x86)\Steam"),
                PathBuf::from(r"D:\Games")
            ]
        );
    }

    #[test]
    fn the_client_of_a_path_is_its_bin_folder() {
        let exe = Path::new(
            r"C:\Steam\steamapps\common\STALZONE\bin_global\win64\java\bin\stalzonew.exe",
        );
        assert_eq!(Client::of_path(exe), Some(Client::Global));
        assert_eq!(
            Client::of_path(Path::new(r"D:\STALZONE\BIN_RU")),
            Some(Client::Ru)
        );
        assert_eq!(Client::of_path(Path::new(r"D:\STALZONE")), None);
    }

    #[test]
    fn each_client_has_its_own_outputs() {
        let root = Path::new("repo");
        assert_ne!(Client::Global.out(root), Client::Ru.out(root));
        assert_eq!(Client::Ru.out(root), Path::new("repo/out/ru"));
    }
}
