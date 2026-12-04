//! What the window remembers: the chosen client, the folder of each client
//! and where its results go.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::client::Client;

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub client: Client,
    pub folders: BTreeMap<Client, PathBuf>,
    /// Results folders chosen by hand; the others are `out/<client>`.
    pub outputs: BTreeMap<Client, PathBuf>,
}

impl Settings {
    /// Where the results of `client` go.
    pub fn out(&self, client: Client, root: &Path) -> PathBuf {
        self.outputs
            .get(&client)
            .cloned()
            .unwrap_or_else(|| client.out(root))
    }

    /// The saved settings; defaults when there are none or they cannot be read.
    pub fn load() -> Self {
        path()
            .and_then(|path| fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// # Errors
    ///
    /// The settings file cannot be written.
    pub fn save(&self) -> Result<(), String> {
        let path = path().ok_or("нет переменной APPDATA")?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))
    }
}

/// `%APPDATA%\sz\gui.json`.
fn path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|appdata| PathBuf::from(appdata).join("sz").join("gui.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip_and_tolerate_missing_keys() {
        let mut settings = Settings {
            client: Client::Ru,
            ..Settings::default()
        };
        settings
            .folders
            .insert(Client::Ru, PathBuf::from(r"D:\STALZONE\bin_ru"));
        let text = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), settings);
        assert_eq!(
            serde_json::from_str::<Settings>("{}").unwrap(),
            Settings::default()
        );
    }

    #[test]
    fn a_chosen_results_folder_replaces_the_default() {
        let mut settings = Settings::default();
        let root = Path::new("repo");
        assert_eq!(settings.out(Client::Ru, root), Path::new("repo/out/ru"));
        settings
            .outputs
            .insert(Client::Ru, PathBuf::from(r"D:\results\ru"));
        assert_eq!(settings.out(Client::Ru, root), Path::new(r"D:\results\ru"));
        assert_eq!(
            settings.out(Client::Global, root),
            Path::new("repo/out/global")
        );
    }
}
