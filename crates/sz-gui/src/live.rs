//! The "Игра" tab: the running game of the chosen client. Classes are found
//! and dumped on the left, [`Inspector`] shows one on the right. Reading
//! happens on the [`Session`] thread.

use std::path::PathBuf;

use eframe::egui;
use sz_jvm::LoadedClass;

use crate::build::Context;
use crate::inspect::{Inspector, Place};
use crate::session::{Reply, Request, Session};

/// Rows of the class list.
const ROW: f32 = 18.0;

enum State {
    /// No game of this client.
    Off,
    Opening(Session),
    /// The game `pid` cannot be read; tried again when another run starts.
    Failed {
        pid: u32,
        error: String,
    },
    Ready(Box<Ready>),
}

struct Ready {
    session: Session,
    classes: Vec<LoadedClass>,
    /// Each name in the form searched: lowercase, `/` between packages.
    keys: Vec<String>,
    query: String,
    /// Indexes into `classes` of the names that match `query`.
    found: Vec<usize>,
    inspector: Inspector,
    /// Last dump: running (done, total) or its outcome.
    dumping: Option<(usize, usize)>,
    dumped: Option<String>,
}

pub struct LiveTab {
    state: State,
}

impl LiveTab {
    pub fn new() -> Self {
        Self { state: State::Off }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, context: &Context) {
        self.follow(ui.ctx(), context);
        self.receive();
        match &mut self.state {
            State::Off => {
                ui.weak(format!(
                    "Игра клиента {} не запущена. Вкладка подключится сама, когда она запустится.",
                    context.client.label()
                ));
            }
            State::Opening(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("подключение к игре…");
                });
            }
            State::Failed { error, .. } => {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    format!("игра не читается: {error}"),
                );
            }
            State::Ready(ready) => ready.ui(ui),
        }
    }

    /// Connect to the game of the chosen client, again when it restarts.
    fn follow(&mut self, ctx: &egui::Context, context: &Context) {
        let current = match &self.state {
            State::Opening(session) => Some(session.pid),
            State::Ready(ready) => Some(ready.session.pid),
            State::Failed { pid, .. } => Some(*pid),
            State::Off => None,
        };
        match context.pid {
            None => self.state = State::Off,
            Some(pid) if current != Some(pid) => {
                let data = context.root.join("data");
                self.state = State::Opening(Session::start(pid, data, ctx.clone()));
            }
            Some(_) => {}
        }
    }

    fn receive(&mut self) {
        let replies = match &self.state {
            State::Opening(session) => session.replies(),
            State::Ready(ready) => ready.session.replies(),
            State::Off | State::Failed { .. } => return,
        };
        for reply in replies {
            match reply {
                Reply::Opened(classes) => {
                    let State::Opening(session) = std::mem::replace(&mut self.state, State::Off)
                    else {
                        continue;
                    };
                    self.state = State::Ready(Box::new(Ready::new(session, classes)));
                }
                Reply::Failed(error) => {
                    let pid = context_pid(&self.state);
                    self.state = State::Failed { pid, error };
                }
                reply => {
                    if let State::Ready(ready) = &mut self.state {
                        ready.take(reply);
                    }
                }
            }
        }
    }
}

impl Ready {
    fn new(session: Session, classes: Vec<LoadedClass>) -> Self {
        let keys = classes.iter().map(|class| key(&class.name)).collect();
        let mut ready = Self {
            session,
            classes,
            keys,
            query: String::new(),
            found: Vec::new(),
            inspector: Inspector::new(),
            dumping: None,
            dumped: None,
        };
        ready.search();
        ready
    }

    fn take(&mut self, reply: Reply) {
        match reply {
            Reply::Class(view) => self.inspector.class_read(view),
            Reply::Object(view) => self.inspector.object_read(view),
            Reply::Progress { done, total } => self.dumping = Some((done, total)),
            Reply::Dumped(outcome) => {
                self.dumping = None;
                self.dumped = Some(match outcome {
                    Ok((written, failed)) if failed.is_empty() => format!("выгружено {written}"),
                    Ok((written, failed)) => format!(
                        "выгружено {written}, не вышло {}: {}",
                        failed.len(),
                        failed.first().map_or("", String::as_str)
                    ),
                    Err(error) => format!("не выгружено: {error}"),
                });
            }
            Reply::Opened(_) | Reply::Failed(_) => {}
        }
    }

    fn search(&mut self) {
        let query = key(&self.query);
        self.found = self
            .keys
            .iter()
            .enumerate()
            .filter(|(_, name)| name.contains(&query))
            .map(|(index, _)| index)
            .collect();
    }

    fn ui(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("classes")
            .resizable(true)
            .default_size(340.0)
            .show(ui, |ui| self.class_list(ui));
        egui::CentralPanel::default().show(ui, |ui| self.inspector.ui(ui, &self.session));
    }

    fn class_list(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("поиск");
            if ui.text_edit_singleline(&mut self.query).changed() {
                self.search();
            }
        });
        ui.weak(format!(
            "найдено {} из {}",
            self.found.len(),
            self.classes.len()
        ));

        self.dump_ui(ui);
        ui.separator();

        let selected = self.inspector.current();
        let mut open = None;
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(
            ui,
            ROW,
            self.found.len(),
            |ui, rows| {
                for &index in &self.found[rows] {
                    let class = &self.classes[index];
                    let chosen = selected == Some(Place::Class(class.address));
                    if ui
                        .selectable_label(chosen, egui::RichText::new(&class.name).monospace())
                        .clicked()
                    {
                        open = Some(Place::Class(class.address));
                    }
                }
            },
        );
        if let Some(place) = open {
            self.inspector.go(place, &self.session);
        }
    }

    fn dump_ui(&mut self, ui: &mut egui::Ui) {
        let idle = self.dumping.is_none();
        let selected = match self.inspector.current() {
            Some(Place::Class(klass)) => self
                .classes
                .iter()
                .find(|class| class.address == klass)
                .map(|class| class.name.clone()),
            _ => None,
        };
        let mut names = None;
        ui.horizontal_wrapped(|ui| {
            ui.label("выгрузить в .jar:");
            if ui
                .add_enabled(idle && selected.is_some(), egui::Button::new("выбранный"))
                .clicked()
            {
                names = selected.clone().map(|name| vec![name]);
            }
            let found = format!("найденные ({})", self.found.len());
            if ui
                .add_enabled(idle && !self.found.is_empty(), egui::Button::new(found))
                .clicked()
            {
                names = Some(
                    self.found
                        .iter()
                        .map(|&index| self.classes[index].name.clone())
                        .collect(),
                );
            }
            if ui.add_enabled(idle, egui::Button::new("все")).clicked() {
                names = Some(
                    self.classes
                        .iter()
                        .map(|class| class.name.clone())
                        .collect(),
                );
            }
        });
        if let Some((done, total)) = self.dumping {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("{done} / {total}"));
            });
        } else if let Some(outcome) = &self.dumped {
            ui.weak(outcome);
        }

        if let Some(names) = names
            && let Some(output) = save_dialog(selected.as_deref(), names.len())
        {
            let names = names
                .into_iter()
                .filter(|name| !name.starts_with('['))
                .map(|name| name.replace('.', "/"))
                .collect::<Vec<_>>();
            self.dumping = Some((0, names.len()));
            self.dumped = None;
            self.session.send(Request::Dump { names, output });
        }
    }
}

/// The game the current session reads.
fn context_pid(state: &State) -> u32 {
    match state {
        State::Opening(session) => session.pid,
        State::Ready(ready) => ready.session.pid,
        State::Failed { pid, .. } => *pid,
        State::Off => 0,
    }
}

/// Where to write the jar; the name of the one class when there is one.
fn save_dialog(selected: Option<&str>, count: usize) -> Option<PathBuf> {
    let name = match (count, selected) {
        (1, Some(name)) => name.rsplit(['/', '.']).next().unwrap_or(name).to_owned(),
        _ => "classes".to_owned(),
    };
    rfd::FileDialog::new()
        .set_title("Выгрузить классы")
        .add_filter("jar", &["jar"])
        .set_file_name(format!("{name}.jar"))
        .save_file()
}

/// A class name or a query in the form they are compared in: case and
/// `.` against `/` do not matter.
fn key(name: &str) -> String {
    name.to_lowercase().replace('.', "/")
}

#[cfg(test)]
mod tests {
    use super::key;

    #[test]
    fn search_ignores_case_and_package_separators() {
        assert!(key("org/lwjgl/Version").contains(&key("LWJGL.vers")));
        assert!(key("org.lwjgl.Version").contains(&key("lwjgl/Version")));
        assert!(!key("org/lwjgl/Version").contains(&key("lwjgl.gl")));
    }
}
