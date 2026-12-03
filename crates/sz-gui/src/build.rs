//! The "Сборка" tab: classes from the client or the game, mappings, the log.

use std::path::Path;
use std::process::Command;

use eframe::egui::{self, RichText};

use crate::builds::{Build, Builds, Paths, Source, ago};
use crate::client::Client;
use crate::jobs::{Jobs, Outcome, Step};

pub struct BuildTab {
    jobs: Jobs,
    builds: Builds,
    /// Which build the mappings are made from.
    source: Source,
}

/// What the tab needs to know about the window's choices.
pub struct Context<'c> {
    pub client: Client,
    pub root: &'c Path,
    pub folder: Option<&'c Path>,
    /// The game process, when the running game is this client.
    pub pid: Option<u32>,
}

impl BuildTab {
    pub fn new(root: &Path) -> Self {
        Self {
            jobs: Jobs::new(root),
            builds: Builds {
                statics: None,
                runtime: None,
                mappings: None,
            },
            source: Source::Static,
        }
    }

    /// Read what is built again: after a step, or for another client.
    pub fn refresh(&mut self, context: &Context) {
        self.builds = Builds::read(&Paths::of(context.client, context.root), context.folder);
    }

    pub fn busy(&self) -> bool {
        self.jobs.busy()
    }

    /// The log at the bottom of the window; shown on every tab.
    pub fn log_panel(&mut self, ui: &mut egui::Ui, context: &Context) {
        if self.jobs.poll(ui.ctx()) {
            self.refresh(context);
        }
        egui::Panel::bottom("log")
            .resizable(true)
            .default_size(220.0)
            .show(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    match self.jobs.running() {
                        Some((title, elapsed)) => {
                            ui.spinner();
                            ui.label(format!("{title}, {} с", elapsed.as_secs()));
                            if ui.button("Остановить").clicked() {
                                self.jobs.stop();
                                self.refresh(context);
                            }
                        }
                        None => match &self.jobs.outcome {
                            Some(Outcome::Done) => {
                                ui.label("готово");
                            }
                            Some(Outcome::Failed(message)) => {
                                ui.colored_label(ui.visuals().error_fg_color, message);
                            }
                            Some(Outcome::Stopped) => {
                                ui.label("остановлено");
                            }
                            None => {
                                ui.weak("лог");
                            }
                        },
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Открыть папку результата").clicked() {
                            let out = context.client.out(context.root);
                            let _ = std::fs::create_dir_all(&out);
                            let _ = Command::new("explorer").arg(out).spawn();
                        }
                    });
                });
                egui::ScrollArea::both()
                    .stick_to_bottom(true)
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        for line in &self.jobs.log {
                            ui.monospace(line);
                        }
                    });
            });
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, context: &Context) {
        let paths = Paths::of(context.client, context.root);
        let idle = !self.jobs.busy();
        let Some(folder) = context.folder else {
            ui.weak("Выберите папку клиента вверху.");
            return;
        };

        egui::Grid::new("builds")
            .num_columns(3)
            .spacing([16.0, 10.0])
            .show(ui, |ui| {
                ui.label(RichText::new("Классы").strong());
                ui.label("статика (архив клиента, все варианты)");
                ui.end_row();

                ui.label("");
                status(ui, self.builds.statics.as_ref());
                if ui.add_enabled(idle, egui::Button::new("Собрать")).clicked() {
                    self.jobs
                        .start(vec![static_build(folder, &paths)], ui.ctx());
                }
                ui.end_row();

                ui.label("");
                ui.label("из игры (загруженный вариант каждого семейства)");
                ui.end_row();

                ui.label("");
                status(ui, self.builds.runtime.as_ref());
                let button =
                    ui.add_enabled(idle && context.pid.is_some(), egui::Button::new("Собрать"));
                if context.pid.is_none() {
                    button.clone().on_disabled_hover_text(format!(
                        "запустите игру {}",
                        context.client.label()
                    ));
                }
                if let (true, Some(pid)) = (button.clicked(), context.pid) {
                    self.jobs
                        .start(vec![runtime_build(folder, &paths, pid)], ui.ctx());
                }
                ui.end_row();

                ui.label(RichText::new("Маппинги").strong());
                ui.horizontal(|ui| {
                    ui.label("из");
                    ui.radio_value(&mut self.source, Source::Static, "статики");
                    ui.radio_value(&mut self.source, Source::Runtime, "сборки из игры");
                });
                let ready = match self.source {
                    Source::Static => self.builds.statics.is_some(),
                    Source::Runtime => self.builds.runtime.is_some(),
                };
                if ui
                    .add_enabled(idle && ready, egui::Button::new("Ремап"))
                    .on_disabled_hover_text("сначала соберите классы")
                    .clicked()
                {
                    self.jobs.start(vec![remap(&paths, self.source)], ui.ctx());
                }
                ui.end_row();

                ui.label("");
                self.mappings_status(ui);
                ui.end_row();
            });

        ui.add_space(12.0);
        let rebuild = !self.builds.statics_current();
        let label = if rebuild {
            "Сборка и маппинги"
        } else {
            "Маппинги из статики (она для этого клиента)"
        };
        if ui.add_enabled(idle, egui::Button::new(label)).clicked() {
            let mut steps = Vec::new();
            if rebuild {
                steps.push(static_build(folder, &paths));
            }
            steps.push(remap(&paths, Source::Static));
            self.jobs.start(steps, ui.ctx());
        }
    }

    fn mappings_status(&self, ui: &mut egui::Ui) {
        let Some(mappings) = &self.builds.mappings else {
            ui.weak("ещё не сделаны");
            return;
        };
        let source = match mappings.source {
            Some(Source::Static) => "из статики",
            Some(Source::Runtime) => "из игры",
            None => "из другой сборки",
        };
        let text = format!(
            "{}, {source}: {} классов, {} методов, {} полей",
            ago(mappings.made),
            mappings.classes,
            mappings.methods,
            mappings.fields
        );
        if mappings.problems == 0 {
            ui.label(text);
        } else {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!("{text}; проблем: {} (см. лог)", mappings.problems),
            );
        }
    }
}

fn status(ui: &mut egui::Ui, build: Option<&Build>) {
    match build {
        None => ui.weak("не собрана"),
        Some(Build {
            made,
            stale: Some(reason),
        }) => ui.colored_label(
            ui.visuals().warn_fg_color,
            format!("{}, устарела: {reason}", ago(*made)),
        ),
        Some(Build { made, stale: None }) => ui.label(ago(*made)),
    };
}

fn static_build(folder: &Path, paths: &Paths) -> Step {
    Step {
        title: "Сборка статики".to_owned(),
        arguments: arguments([
            "build",
            "--game",
            &text(folder),
            "--out",
            &text(&paths.decode),
            "--deobfuscate-out",
            &text(&paths.deobfuscate),
        ]),
    }
}

fn runtime_build(folder: &Path, paths: &Paths, pid: u32) -> Step {
    Step {
        title: "Сборка из игры".to_owned(),
        arguments: arguments([
            "build",
            "--game",
            &text(folder),
            "--out",
            &text(&paths.decode),
            "--runtime",
            "--runtime-out",
            &text(&paths.runtime),
            "--pid",
            &pid.to_string(),
        ]),
    }
}

fn remap(paths: &Paths, source: Source) -> Step {
    Step {
        title: "Ремап".to_owned(),
        arguments: arguments([
            "remap",
            "--deobfuscated",
            &text(&paths.classes(source)),
            "--out",
            &text(&paths.remap),
        ]),
    }
}

fn arguments<const N: usize>(items: [&str; N]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn text(path: &Path) -> String {
    path.display().to_string()
}
