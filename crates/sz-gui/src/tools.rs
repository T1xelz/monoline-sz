//! "Байткод", "Java" and "Правка" of a class in the game. They run the `sz`
//! commands that already do this from the command line, with their checks:
//! `sz live show` (javap and Vineflower), `sz live patch`, `sz live restore`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{self, RichText};
use sz_patch::Backup;

use crate::jobs::{Jobs, Outcome, Step};
use crate::widgets::folder_row;

/// The run of the game and the client's outputs the commands work with.
pub struct Where<'w> {
    pub pid: u32,
    /// `runtime/` of the client's results.
    pub out: &'w Path,
    /// `static/decode/`: the libraries the commands read.
    pub decoded: &'w Path,
}

/// What the running command is for.
enum Pending {
    Show(String),
    Plan(PathBuf),
    Apply,
    Restore,
}

/// `sz live show` of one class.
struct Shown {
    class: String,
    /// The listing and the source, or why there are none.
    javap: Result<String, String>,
    java: Result<String, String>,
}

pub struct Tools {
    jobs: Jobs,
    pending: Option<Pending>,
    shown: Option<Shown>,
    /// The edited class file chosen for "Правка".
    edited: Option<PathBuf>,
    /// The edited file whose plan passed every check.
    checked: Option<PathBuf>,
    /// Backups of this run of the game for the class: file and backup.
    backups: Vec<(PathBuf, Backup)>,
    /// The class `backups` were read for; `None` reads them again.
    backups_of: Option<String>,
}

impl Tools {
    pub fn new(root: &Path) -> Self {
        Self {
            jobs: Jobs::new(root),
            pending: None,
            shown: None,
            edited: None,
            checked: None,
            backups: Vec::new(),
            backups_of: None,
        }
    }

    /// Take the output of the running command. Returns `true` when the game's
    /// code has just changed, so the class is read again.
    pub fn poll(&mut self, ctx: &egui::Context, place: &Where) -> bool {
        if !self.jobs.poll(ctx) {
            return false;
        }
        let done = matches!(self.jobs.outcome, Some(Outcome::Done));
        self.backups_of = None;
        match self.pending.take() {
            Some(Pending::Show(class)) => {
                let read = |extension: &str| {
                    if !done {
                        return Err(self.failure());
                    }
                    let path = output(place, &class, extension);
                    fs::read_to_string(&path)
                        .map_err(|error| format!("{}: {error}", path.display()))
                };
                self.shown = Some(Shown {
                    javap: read("javap.txt"),
                    java: read("java"),
                    class,
                });
                false
            }
            Some(Pending::Plan(file)) => {
                self.checked = done.then_some(file);
                false
            }
            Some(Pending::Apply | Pending::Restore) => {
                // The code in the game changed: its listing and source are read again.
                self.checked = None;
                self.shown = None;
                true
            }
            None => false,
        }
    }

    /// The last lines of a failed command: its error.
    fn failure(&self) -> String {
        let start = self.jobs.log.len().saturating_sub(6);
        self.jobs.log[start..].join("\n")
    }

    /// Read the class with `sz live show`, unless it is read or being read.
    fn show(&mut self, class: &str, place: &Where, ctx: &egui::Context) {
        let current = self
            .shown
            .as_ref()
            .is_some_and(|shown| shown.class == class);
        if current || self.jobs.busy() {
            return;
        }
        let out = place.out;
        self.start(
            Pending::Show(class.to_owned()),
            "Класс из игры",
            vec![
                "live".into(),
                "show".into(),
                "--pid".into(),
                place.pid.to_string(),
                class.to_owned(),
                "--out".into(),
                out.join("show").display().to_string(),
                "--decoded".into(),
                place.decoded.display().to_string(),
            ],
            ctx,
        );
    }

    fn start(
        &mut self,
        pending: Pending,
        title: &str,
        arguments: Vec<String>,
        ctx: &egui::Context,
    ) {
        self.pending = Some(pending);
        self.jobs.start(
            vec![Step {
                title: title.to_owned(),
                arguments,
            }],
            ctx,
        );
    }

    pub fn bytecode_ui(&mut self, ui: &mut egui::Ui, class: &str, place: &Where) {
        self.show(class, place, ui.ctx());
        folder_row(ui, &place.out.join("show"));
        self.text_ui(ui, class, |shown| &shown.javap);
    }

    pub fn java_ui(&mut self, ui: &mut egui::Ui, class: &str, place: &Where) {
        self.show(class, place, ui.ctx());
        folder_row(ui, &place.out.join("show"));
        self.text_ui(ui, class, |shown| &shown.java);
    }

    fn text_ui(
        &self,
        ui: &mut egui::Ui,
        class: &str,
        part: impl Fn(&Shown) -> &Result<String, String>,
    ) {
        let shown = self.shown.as_ref().filter(|shown| shown.class == class);
        let Some(shown) = shown else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("класс выгружается и разбирается…");
            });
            return;
        };
        match part(shown) {
            Ok(text) => {
                egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut text.as_str())
                            .code_editor()
                            .desired_width(f32::INFINITY),
                    );
                });
            }
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
        }
    }

    pub fn patch_ui(&mut self, ui: &mut egui::Ui, class: &str, place: &Where) {
        let current = output(place, class, "class");
        // The class file to edit; read once, so the log of a patch stays on screen.
        if !current.is_file() {
            self.show(class, place, ui.ctx());
        }
        if self.backups_of.as_deref() != Some(class) {
            self.backups = backups(&place.out.join("patches"), place.pid, class);
            self.backups_of = Some(class.to_owned());
        }
        let idle = !self.jobs.busy();

        ui.label(
            "Правка меняет тела методов: те же длина кода, стек и локальные. \
             Возьмите класс из игры, измените методы, выберите правленый файл.",
        );
        ui.horizontal(|ui| {
            ui.label("Класс из игры, чтобы править:");
            ui.monospace(current.display().to_string());
        });
        folder_row(ui, &place.out.join("show"));
        ui.horizontal(|ui| {
            if ui
                .add_enabled(idle, egui::Button::new("Выбрать правленый .class…"))
                .clicked()
                && let Some(file) = rfd::FileDialog::new()
                    .set_title("Правленый класс")
                    .add_filter("class", &["class"])
                    .set_directory(current.parent().unwrap_or(place.out))
                    .pick_file()
            {
                self.edited = Some(file);
                self.checked = None;
                self.plan(class, place, ui.ctx(), false);
            }
            if let Some(edited) = &self.edited {
                ui.monospace(edited.display().to_string());
            }
        });
        ui.horizontal(|ui| {
            let edited = self.edited.is_some();
            if ui
                .add_enabled(idle && edited, egui::Button::new("Проверить"))
                .clicked()
            {
                self.plan(class, place, ui.ctx(), false);
            }
            let ready = self.edited.is_some() && self.checked == self.edited;
            if ui
                .add_enabled(idle && ready, egui::Button::new("Применить к игре"))
                .on_hover_text("сохраняет бэкап, пишет код и проверяет класс после")
                .clicked()
            {
                self.plan(class, place, ui.ctx(), true);
            }
        });

        self.backups_ui(ui, place, idle);
        ui.separator();
        self.log_ui(ui);
    }

    /// `sz live patch`: the plan and its checks; with `apply` written to the game.
    fn plan(&mut self, class: &str, place: &Where, ctx: &egui::Context, apply: bool) {
        let Some(edited) = self.edited.clone() else {
            return;
        };
        let mut arguments: Vec<String> = vec![
            "live".into(),
            "patch".into(),
            "--pid".into(),
            place.pid.to_string(),
            class.to_owned(),
            "--from".into(),
            edited.display().to_string(),
            "--decoded".into(),
            place.decoded.display().to_string(),
            "--out".into(),
            place.out.join("patch").display().to_string(),
        ];
        if apply {
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |time| time.as_secs());
            let backup = place.out.join("patches").join(format!(
                "{time}-{}-{}.json",
                place.pid,
                file_stem(class)
            ));
            arguments.extend([
                "--apply".into(),
                "--backup".into(),
                backup.display().to_string(),
            ]);
            self.start(Pending::Apply, "Правка", arguments, ctx);
        } else {
            self.start(Pending::Plan(edited), "Проверка правки", arguments, ctx);
        }
    }

    fn backups_ui(&mut self, ui: &mut egui::Ui, place: &Where, idle: bool) {
        if self.backups.is_empty() {
            return;
        }
        ui.add_space(6.0);
        ui.label(RichText::new("Правки этого запуска игры").strong());
        folder_row(ui, &place.out.join("patches"));
        let mut restore = None;
        egui::Grid::new("backups").striped(true).show(ui, |ui| {
            for (path, backup) in &self.backups {
                ui.monospace(path.file_name().unwrap_or_default().to_string_lossy());
                let methods: Vec<String> = backup
                    .methods
                    .iter()
                    .map(|method| format!("{}{}", method.name, method.descriptor))
                    .collect();
                ui.label(methods.join(", "));
                if ui
                    .add_enabled(idle, egui::Button::new("Откатить"))
                    .clicked()
                {
                    restore = Some(path.clone());
                }
                ui.end_row();
            }
        });
        if let Some(path) = restore {
            self.start(
                Pending::Restore,
                "Откат",
                vec![
                    "live".into(),
                    "restore".into(),
                    "--pid".into(),
                    place.pid.to_string(),
                    path.display().to_string(),
                ],
                ui.ctx(),
            );
        }
    }

    fn log_ui(&self, ui: &mut egui::Ui) {
        if let Some((title, elapsed)) = self.jobs.running() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("{title}, {} с", elapsed.as_secs()));
            });
        }
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &self.jobs.log {
                    ui.monospace(line);
                }
            });
    }
}

/// A file `sz live show` writes for `class`: `runtime/show/a.b.C.<extension>`.
fn output(place: &Where, class: &str, extension: &str) -> PathBuf {
    place
        .out
        .join("show")
        .join(format!("{}.{extension}", file_stem(class)))
}

/// The name of a class in file names: `a.b.C`.
fn file_stem(class: &str) -> String {
    class.replace('/', ".")
}

/// Backups of the run `pid` of the game for `class`, oldest first.
fn backups(folder: &Path, pid: u32, class: &str) -> Vec<(PathBuf, Backup)> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let class = class.replace('.', "/");
    let mut found: Vec<(PathBuf, Backup)> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .filter_map(|path| Backup::load(&path).ok().map(|backup| (path, backup)))
        .filter(|(_, backup)| backup.identity.pid == pid && backup.class == class)
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}
