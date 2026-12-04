//! Where the clients are: the folder of the installed client and its
//! `jvm.dll`. [`Client`] itself is in `sz-process`, shared with `sz`.

use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
pub use sz_process::Client;

/// Where Steam keeps the list of its libraries.
// shortcut: only the default Steam folder; read HKCU\Software\Valve\Steam\SteamPath
// when Steam installed elsewhere has to be found too (the folder can be picked by hand).
const STEAM: &str = r"C:\Program Files (x86)\Steam";

/// The installed client in a Steam library, if there is one.
pub fn find(client: Client) -> Option<PathBuf> {
    let list = fs::read_to_string(Path::new(STEAM).join(r"steamapps\libraryfolders.vdf")).ok()?;
    libraries(&list)
        .into_iter()
        .map(|library| {
            library
                .join(r"steamapps\common\STALZONE")
                .join(client.folder_name())
        })
        .find(|folder| check_folder(folder).is_ok())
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
}
