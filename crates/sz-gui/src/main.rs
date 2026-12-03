//! `sz-gui`: the window over the project's tools. See `docs/gui.md`.
//!
//! - `client.rs`: global and RU clients, their folders and outputs.
//! - `settings.rs`: what the window remembers.
//! - `game.rs`: whether the game is running.
//! - `build.rs`: the "Сборка" tab; `builds.rs` reads what is built,
//!   `jobs.rs` runs the `sz` commands.
//! - `live.rs`: the "Игра" tab; `session.rs` reads the game on its thread,
//!   `inspect.rs` shows a class or an object.

// No console window behind the GUI in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod build;
mod builds;
mod client;
mod game;
mod inspect;
mod jobs;
mod live;
mod session;
mod settings;

use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText};

use crate::build::BuildTab;
use crate::client::{Client, check_folder, jvm_sha256};
use crate::game::Watcher;
use crate::live::LiveTab;
use crate::settings::Settings;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("sz")
            .with_inner_size([1100.0, 720.0]),
        ..Default::default()
    };
    eframe::run_native("sz", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Build,
    Game,
}

struct App {
    /// The repository: `data/` and `out/` are here.
    root: PathBuf,
    settings: Settings,
    watcher: Watcher,
    tab: Tab,
    /// `jvm.dll` of the chosen client's folder, or why it is not known.
    jvm: Result<String, String>,
    /// The last error to show, such as a wrong folder.
    message: Option<String>,
    build: BuildTab,
    live: LiveTab,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let mut settings = Settings::load();
        for client in Client::ALL {
            if !settings.folders.contains_key(&client)
                && let Some(folder) = client.find()
            {
                settings.folders.insert(client, folder);
            }
        }
        let root = repository_root();
        let mut app = Self {
            build: BuildTab::new(&root),
            live: LiveTab::new(),
            root,
            settings,
            watcher: Watcher::start(cc.egui_ctx.clone()),
            tab: Tab::Build,
            jvm: Err(String::new()),
            message: None,
        };
        app.client_changed();
        app
    }

    fn folder(&self) -> Option<&Path> {
        self.settings
            .folders
            .get(&self.settings.client)
            .map(PathBuf::as_path)
    }

    /// Read what depends on the chosen client again and remember the choice.
    fn client_changed(&mut self) {
        self.jvm = match self.folder() {
            None => Err("папка клиента не задана".to_owned()),
            Some(folder) => check_folder(folder)
                .and_then(|()| jvm_sha256(folder).map_err(|error| error.to_string())),
        };
        if let Err(error) = self.settings.save() {
            self.message = Some(format!("настройки не сохранены: {error}"));
        }
        let context = context(&self.root, &self.settings, &self.watcher);
        self.build.refresh(&context);
    }

    fn pick_folder(&mut self) {
        let client = self.settings.client;
        let mut dialog =
            rfd::FileDialog::new().set_title(format!("Папка клиента {}", client.label()));
        if let Some(folder) = self.folder() {
            dialog = dialog.set_directory(folder);
        }
        let Some(folder) = dialog.pick_folder() else {
            return;
        };
        self.message = match (check_folder(&folder), Client::of_path(&folder)) {
            (Err(error), _) => Some(format!("{}: {error}", folder.display())),
            (Ok(()), Some(other)) if other != client => Some(format!(
                "{} — папка клиента {}, а выбран {}",
                folder.display(),
                other.label(),
                client.label()
            )),
            (Ok(()), _) => {
                self.settings.folders.insert(client, folder);
                None
            }
        };
        self.client_changed();
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        // The outputs of a running step belong to the chosen client: keep it.
        let idle = !self.build.busy();
        ui.horizontal(|ui| {
            ui.label("Клиент");
            let before = self.settings.client;
            ui.add_enabled_ui(idle, |ui| {
                for client in Client::ALL {
                    ui.selectable_value(&mut self.settings.client, client, client.label());
                }
            });
            if self.settings.client != before {
                self.message = None;
                self.client_changed();
            }

            ui.separator();
            match self.folder() {
                Some(folder) => ui.monospace(folder.display().to_string()),
                None => ui.weak("папка не найдена"),
            };
            if ui
                .add_enabled(idle, egui::Button::new("Изменить…"))
                .clicked()
            {
                self.pick_folder();
            }
        });

        ui.horizontal(|ui| {
            match &self.jvm {
                Ok(sha) => ui.label(format!("jvm.dll {}…", &sha[..8])),
                Err(error) => ui.weak(format!("jvm.dll: {error}")),
            };
            ui.separator();
            let out = self.settings.client.out(&self.root);
            ui.label(format!(r"результаты: out\{}", self.settings.client.key()))
                .on_hover_text(out.display().to_string());
            ui.separator();
            self.game_status(ui);
        });

        if let Some(message) = &self.message {
            ui.colored_label(ui.visuals().error_fg_color, message);
        }
    }

    fn game_status(&self, ui: &mut egui::Ui) {
        let Some(running) = self.watcher.running() else {
            ui.weak("игра не запущена");
            return;
        };
        let client = running.client.map_or("неизвестный клиент", Client::label);
        let text = format!("игра запущена: pid {}, {client}", running.pid);
        if running.client == Some(self.settings.client) {
            ui.label(RichText::new(text).strong());
        } else {
            ui.label(text)
                .on_hover_text(running.executable.display().to_string());
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui);
            ui.add_space(4.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Build, "Сборка");
                ui.selectable_value(&mut self.tab, Tab::Game, "Игра");
            });
            ui.add_space(2.0);
        });
        let context = context(&self.root, &self.settings, &self.watcher);
        self.build.log_panel(ui, &context);
        egui::CentralPanel::default().show(ui, |ui| match self.tab {
            Tab::Build => self.build.ui(ui, &context),
            Tab::Game => self.live.ui(ui, &context),
        });
    }
}

/// What the tabs need of the window's choices.
fn context<'a>(root: &'a Path, settings: &'a Settings, watcher: &Watcher) -> build::Context<'a> {
    let client = settings.client;
    build::Context {
        client,
        root,
        folder: settings.folders.get(&client).map(PathBuf::as_path),
        pid: watcher
            .running()
            .filter(|running| running.client == Some(client))
            .map(|running| running.pid),
    }
}

/// The repository the window works in: the first folder up from the current
/// one or from the executable that holds `data/` and `Cargo.toml`.
fn repository_root() -> PathBuf {
    let current = std::env::current_dir().unwrap_or_default();
    let executable = std::env::current_exe().unwrap_or_default();
    [current.as_path(), executable.as_path()]
        .into_iter()
        .flat_map(Path::ancestors)
        .find(|folder| folder.join("data").is_dir() && folder.join("Cargo.toml").is_file())
        .map_or(current.clone(), Path::to_path_buf)
}
