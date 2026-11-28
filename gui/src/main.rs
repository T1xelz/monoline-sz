//! Desktop front end for the repository tools: status, builds and a browser for
//! the classes of the running game. Everything runs through `sz.cmd` and the
//! long-lived `sz serve` process of jvm-tools; this program only shows it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod runner;
mod serve;

use std::path::{Path, PathBuf};
use std::time::Duration;

use eframe::egui::{self, Color32, RichText};
use serde::Deserialize;

use runner::Job;
use serve::{Serve, ServeState};

fn main() -> eframe::Result {
    let root = find_root().unwrap_or_else(|| std::env::current_dir().expect("current directory"));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("monoline-sz")
            .with_inner_size([1180.0, 760.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native("monoline-sz", options, Box::new(move |_| Ok(Box::new(App::new(root)))))
}

/// The repository root: the first folder holding sz.cmd, from the exe upwards, then the working directory.
fn find_root() -> Option<PathBuf> {
    let starts = [std::env::current_exe().ok(), std::env::current_dir().ok()];
    starts
        .into_iter()
        .flatten()
        .flat_map(|start| start.ancestors().map(Path::to_path_buf).collect::<Vec<_>>())
        .find(|folder| folder.join("sz.cmd").is_file())
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Status,
    Build,
    Classes,
}

#[derive(Deserialize, Clone)]
struct StatusRow {
    group: String,
    label: String,
    ok: bool,
    detail: String,
}

struct App {
    root: PathBuf,
    tab: Tab,
    status: Vec<StatusRow>,
    status_job: Option<Job>,
    job: Option<Job>,
    job_title: String,
    serve: Option<Serve>,
    filter: String,
    selected: Option<String>,
    dump_output: String,
}

impl App {
    fn new(root: PathBuf) -> Self {
        let dump_output = root.join("out").join("gui-dump").join("classes.jar").display().to_string();
        let mut app = Self {
            root,
            tab: Tab::Status,
            status: Vec::new(),
            status_job: None,
            job: None,
            job_title: String::new(),
            serve: None,
            filter: String::new(),
            selected: None,
            dump_output,
        };
        app.refresh_status();
        app
    }

    /// sz.ps1 by full path: cmd may not search the current folder, and -File avoids cmd quoting.
    fn sz(&self, args: &[&str]) -> Job {
        let script = self.root.join("sz.ps1").display().to_string();
        let head = ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script.as_str()];
        Job::start(&self.root, "powershell", &[&head[..], args].concat())
    }

    fn refresh_status(&mut self) {
        self.status_job = Some(self.sz(&["status", "--json"]));
    }

    fn start_job(&mut self, title: &str, args: &[&str]) {
        self.job_title = title.to_string();
        self.job = Some(self.sz(args));
        self.tab = Tab::Build;
    }

    fn job_running(&self) -> bool {
        self.job.as_ref().is_some_and(Job::running)
    }

    fn poll(&mut self) {
        if let Some(job) = &self.status_job {
            if !job.running() {
                let text = job.lines().join("\n");
                let start = text.find('[').unwrap_or(0);
                if let Ok(rows) = serde_json::from_str::<Vec<StatusRow>>(&text[start..]) {
                    self.status = rows;
                }
                self.status_job = None;
            }
        }
        if let Some(serve) = &mut self.serve {
            serve.poll();
        }
    }

    fn status_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Состояние");
            if ui.add_enabled(self.status_job.is_none(), egui::Button::new("Обновить")).clicked() {
                self.refresh_status();
            }
            if self.status_job.is_some() {
                ui.spinner();
            }
        });
        ui.add_space(6.0);
        let mut group = String::new();
        egui::Grid::new("status").num_columns(3).spacing([16.0, 6.0]).show(ui, |ui| {
            for row in &self.status {
                if row.group != group {
                    group = row.group.clone();
                    ui.label(RichText::new(group_title(&group)).strong());
                    ui.end_row();
                }
                let (mark, color) = if row.ok { ("ok", Color32::from_rgb(80, 190, 110)) } else { ("нет", Color32::from_rgb(220, 170, 60)) };
                ui.label(RichText::new(mark).color(color));
                ui.label(&row.label);
                ui.label(RichText::new(&row.detail).weak());
                ui.end_row();
            }
        });
        if self.status.is_empty() && self.status_job.is_none() {
            ui.label("Не удалось получить состояние: запустите «Установка» на вкладке «Сборка».");
        }
    }

    fn build_tab(&mut self, ui: &mut egui::Ui) {
        let busy = self.job_running();
        ui.heading("Сборка");
        ui.add_space(4.0);
        let actions: [(&str, &str, &[&str]); 7] = [
            ("Установка", "поставить недостающее и всё собрать", &["setup", "-NoInstall"]),
            ("Статика", "классы из установленного клиента -> class-repairing\\out\\final.jar", &["build"]),
            ("Рантайм", "классы из запущенной игры -> class-repairing\\out-runtime\\final.jar", &["build-runtime"]),
            ("Mappings", "найти классы игры -> remapper\\out\\global", &["map"]),
            ("jvm-native", "собрать C++-библиотеку и обёртки", &["native"]),
            ("Тесты", "все тесты без игры", &["test"]),
            ("Состояние", "то же, что вкладка «Состояние», текстом", &["status"]),
        ];
        egui::Grid::new("actions").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            for (title, hint, args) in actions {
                if ui.add_enabled(!busy, egui::Button::new(title).min_size([120.0, 0.0].into())).clicked() {
                    self.start_job(title, args);
                }
                ui.label(RichText::new(hint).weak());
                ui.end_row();
            }
        });
        ui.separator();
        if let Some(job) = &self.job {
            ui.horizontal(|ui| {
                ui.strong(&self.job_title);
                match job.exit_code() {
                    None => {
                        ui.spinner();
                        ui.label(format!("{:.0} с", job.elapsed().as_secs_f32()));
                        if ui.button("Остановить").clicked() {
                            job.kill();
                        }
                    }
                    Some(0) => {
                        ui.label(RichText::new(format!("готово за {:.0} с", job.elapsed().as_secs_f32())).color(Color32::from_rgb(80, 190, 110)));
                    }
                    Some(code) => {
                        ui.label(RichText::new(format!("ошибка, код {code}")).color(Color32::from_rgb(230, 90, 80)));
                    }
                }
            });
            let lines = job.lines();
            egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                for line in lines.iter() {
                    ui.label(RichText::new(line).monospace());
                }
            });
        } else {
            ui.label("Выберите действие. Вывод появится здесь.");
        }
    }

    fn classes_tab(&mut self, ui: &mut egui::Ui) {
        let Some(serve) = &mut self.serve else {
            ui.heading("Классы игры");
            ui.label("Список загруженных классов, карточка класса и выгрузка в .class. Игра должна быть запущена.");
            if ui.button("Подключиться к игре").clicked() {
                self.serve = Some(Serve::start(&self.root));
            }
            return;
        };
        match serve.state() {
            ServeState::Starting => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Подключение к игре…");
                });
                return;
            }
            ServeState::Failed(error) => {
                ui.colored_label(Color32::from_rgb(230, 90, 80), format!("Не удалось подключиться: {error}"));
                if ui.button("Попробовать снова").clicked() {
                    self.serve = Some(Serve::start(&self.root));
                }
                return;
            }
            ServeState::Ready => {}
        }
        // The panels only read; requests go out after drawing, when nothing borrows `serve`.
        let mut clicked: Option<String> = None;
        let mut refresh = false;
        let mut dump: Option<(Vec<String>, bool)> = None;
        let classes = serve.classes();
        let filter = self.filter.replace('.', "/").to_lowercase();
        let shown: Vec<&String> = classes.iter().filter(|name| filter.is_empty() || name.to_lowercase().contains(&filter)).collect();

        egui::Panel::left("class_list").resizable(true).default_size(340.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("поиск: org.lwjgl или 1000…").desired_width(220.0));
                refresh = ui.button("обновить").on_hover_text("перечитать список классов: игра могла загрузить новые").clicked();
            });
            ui.label(RichText::new(format!("{} из {}", shown.len(), classes.len())).weak());
            let row_height = ui.text_style_height(&egui::TextStyle::Body);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_height, shown.len(), |ui, range| {
                for name in &shown[range] {
                    let selected = self.selected.as_deref() == Some(name.as_str());
                    if ui.selectable_label(selected, name.as_str()).clicked() {
                        clicked = Some((*name).clone());
                    }
                }
            });
        });

        let found = shown.len();
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Выгрузить в");
                ui.add(egui::TextEdit::singleline(&mut self.dump_output).desired_width(380.0))
                    .on_hover_text(".jar — один архив, иначе папка с .class");
                let idle = !serve.dumping();
                if ui.add_enabled(idle && self.selected.is_some(), egui::Button::new("выбранный")).clicked() {
                    dump = self.selected.clone().map(|name| (vec![name], false));
                }
                let pattern = (!self.filter.is_empty()).then(|| format!("*{}*", self.filter.replace('.', "/")));
                if ui.add_enabled(idle && pattern.is_some(), egui::Button::new(format!("по поиску ({found})"))).clicked() {
                    dump = pattern.map(|pattern| (vec![pattern], false));
                }
                if ui.add_enabled(idle, egui::Button::new("все")).clicked() {
                    dump = Some((Vec::new(), true));
                }
            });
            if let Some(line) = serve.dump_status() {
                ui.label(line);
            }
            ui.separator();
            match serve.details() {
                None if self.selected.is_some() => {
                    ui.spinner();
                }
                None => {
                    ui.label("Выберите класс слева.");
                }
                Some(Err(error)) => {
                    ui.colored_label(Color32::from_rgb(230, 90, 80), error);
                }
                Some(Ok(info)) => class_card(ui, info),
            }
        });
        if refresh {
            serve.refresh();
        }
        if let Some(name) = clicked {
            serve.request_class(&name);
            self.selected = Some(name);
        }
        if let Some((names, all)) = dump {
            serve.dump(names, all, &self.dump_output);
        }
    }
}

fn group_title(group: &str) -> &str {
    match group {
        "Setup" => "Установка",
        "Game" => "Игра",
        "Outputs" => "Результаты",
        other => other,
    }
}

fn class_card(ui: &mut egui::Ui, info: &serve::ClassInfo) {
    ui.heading(&info.name);
    egui::Grid::new("class_head").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
        ui.label("Klass");
        ui.monospace(&info.klass);
        ui.end_row();
        ui.label("модификаторы");
        ui.label(format!("{}  ({:#06x}), class file {}", info.modifiers.join(" "), info.flags, info.version));
        ui.end_row();
        ui.label("наследует");
        ui.label(if info.superclasses.is_empty() { "—".to_string() } else { info.superclasses.join("  <  ") });
        ui.end_row();
        ui.label("интерфейсы");
        ui.label(if info.interfaces.is_empty() { "—".to_string() } else { info.interfaces.join(", ") });
        ui.end_row();
    });
    ui.add_space(6.0);
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        egui::CollapsingHeader::new(format!("Поля ({})", info.fields.len())).default_open(true).show(ui, |ui| {
            egui::Grid::new("fields").striped(true).num_columns(4).show(ui, |ui| {
                for field in &info.fields {
                    ui.monospace(format!("+{:#x}", field.offset));
                    ui.monospace(format!("{:04x}", field.flags));
                    ui.label(if field.r#static { "static" } else { "" });
                    ui.monospace(format!("{} {}", field.descriptor, field.name));
                    ui.end_row();
                }
            });
        });
        egui::CollapsingHeader::new(format!("Методы ({})", info.methods.len())).default_open(true).show(ui, |ui| {
            egui::Grid::new("methods").striped(true).num_columns(2).show(ui, |ui| {
                for method in &info.methods {
                    ui.monospace(format!("{:04x}", method.flags));
                    ui.monospace(format!("{}{}", method.name, method.descriptor));
                    ui.end_row();
                }
            });
        });
    });
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll();
        egui::Panel::top("tabs").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Status, "Состояние");
                ui.selectable_value(&mut self.tab, Tab::Build, "Сборка");
                ui.selectable_value(&mut self.tab, Tab::Classes, "Классы игры");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(self.root.display().to_string()).weak());
                });
            });
        });
        egui::CentralPanel::default().show(ui, |ui| match self.tab {
            Tab::Status => self.status_tab(ui),
            Tab::Build => self.build_tab(ui),
            Tab::Classes => self.classes_tab(ui),
        });
        // Child processes report on their own threads; keep the view current while any runs.
        let busy = self.job_running() || self.status_job.is_some() || self.serve.as_ref().is_some_and(Serve::busy);
        if busy {
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }
    }
}
