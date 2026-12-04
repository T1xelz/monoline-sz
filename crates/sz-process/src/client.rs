//! The two versions of the game client, told apart by their folder:
//! `bin_global` or `bin_ru`. The project keeps the results of each in
//! `out/global` and `out/ru`.

use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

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

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Ru => "RU",
        }
    }

    /// Name in paths and on the command line: `global`, `ru`.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Ru => "ru",
        }
    }

    /// Folder of this client inside the game folder.
    #[must_use]
    pub fn folder_name(self) -> &'static str {
        match self {
            Self::Global => "bin_global",
            Self::Ru => "bin_ru",
        }
    }

    /// The project's results for this client: `<root>/out/global`, `<root>/out/ru`.
    #[must_use]
    pub fn out(self, root: &Path) -> PathBuf {
        root.join("out").join(self.key())
    }

    /// The client a path belongs to: it goes through `bin_global` or `bin_ru`.
    #[must_use]
    pub fn of_path(path: &Path) -> Option<Self> {
        path.components().find_map(|component| match component {
            Component::Normal(name) => Self::ALL
                .into_iter()
                .find(|client| name.eq_ignore_ascii_case(client.folder_name())),
            _ => None,
        })
    }
}

impl FromStr for Client {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|client| text.eq_ignore_ascii_case(client.key()))
            .ok_or_else(|| format!("unknown client {text}: global or ru"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn each_client_has_its_own_results_and_name() {
        let root = Path::new("repo");
        assert_ne!(Client::Global.out(root), Client::Ru.out(root));
        assert_eq!(Client::Ru.out(root), Path::new("repo/out/ru"));
        assert_eq!("RU".parse::<Client>(), Ok(Client::Ru));
        assert!("eu".parse::<Client>().is_err());
    }
}
