//! Desktop front end for the repository tools: status, builds and a browser for
//! the classes of the running game. Everything runs through `sz.cmd` and the
//! long-lived `sz serve` process of jvm-tools; this program only shows it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod runner;
mod serve;
mod browser;

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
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
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([940.0, 620.0]),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native("monoline-sz", options, Box::new(move |cc| {
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            cc.egui_ctx.style_mut_of(theme, |style| {
                style.spacing.item_spacing = egui::vec2(10.0, 8.0);
                style.spacing.button_padding = egui::vec2(12.0, 8.0);
            });
        }
        Ok(Box::new(App::new(root)))
    }))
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
    Help,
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
    browser: browser::Browser,
    object_open: bool,
    object_history: Vec<String>,
    object_limit: u32,
    dialog: Option<Job>,
    pending_dump: Option<(Vec<String>, bool)>,
    pending_patch: Option<String>,
    notice: Option<String>,
    dump_folder: bool,
}

impl App {
    fn new(root: PathBuf) -> Self {
        let dump_output = root.join("out").join("gui-dump").join("classes.jar").display().to_string();
        let mut app = Self {
            root,
            tab: Tab::Classes,
            status: Vec::new(),
            status_job: None,
            job: None,
            job_title: String::new(),
            serve: None,
            filter: String::new(),
            selected: None,
            dump_output,
            browser: browser::Browser::default(),
            object_open: false,
            object_history: Vec::new(),
            object_limit: 50,
            dialog: None,
            pending_dump: None,
            pending_patch: None,
            notice: None,
            dump_folder: false,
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
        if self.dialog.as_ref().is_some_and(|job| !job.running()) {
            let job = self.dialog.take().unwrap();
            let output = job.lines().join("\n");
            let patch_target = self.pending_patch.take();
            match serde_json::from_str::<Option<String>>(output.trim()) {
                Ok(Some(path)) if job.exit_code() == Some(0) => {
                    if let Some(name) = patch_target {
                        if self.selected.as_deref() == Some(name.as_str()) {
                            self.browser.set_patch_source(path);
                            if let Some(serve) = &mut self.serve {
                                serve.clear_patch();
                            }
                        }
                    } else if let Some((names, all)) = self.pending_dump.take() {
                        self.dump_output = path;
                        if let Some(serve) = &mut self.serve {
                            serve.dump(names, all, &self.dump_output);
                        }
                    }
                }
                Ok(None) if job.exit_code() == Some(0) => {
                    self.pending_dump = None;
                }
                _ => {
                    self.pending_dump = None;
                    self.notice = Some(format!("Не удалось выбрать файл: {output}"));
                }
            }
        }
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

    fn choose_dump(&mut self, names: Vec<String>, all: bool, folder: bool) {
        let script = self.root.join("gui").join("select-output.ps1");
        self.notice = None;
        self.pending_dump = Some((names, all));
        self.pending_patch = None;
        self.dialog = Some(Job::start(&self.root, "powershell", &[
            "-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File",
            &script.display().to_string(),
            "-Mode", if folder { "Folder" } else { "Archive" },
            "-InitialPath", &self.dump_output,
        ]));
    }

    fn choose_patch(&mut self, name: String) {
        if self.dialog.is_some() {
            return;
        }
        let script = self.root.join("gui").join("select-output.ps1");
        let initial = if self.browser.patch_source().is_empty() {
            self.root.join("out").display().to_string()
        } else {
            self.browser.patch_source().to_string()
        };
        self.notice = None;
        self.pending_dump = None;
        self.pending_patch = Some(name);
        self.dialog = Some(Job::start(&self.root, "powershell", &[
            "-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File",
            &script.display().to_string(), "-Mode", "OpenClass", "-InitialPath", &initial,
        ]));
    }

    fn open_result(&mut self, path: &Path) {
        if let Err(error) = open_folder(path) {
            self.notice = Some(error);
        }
    }

    fn open_document(&mut self, relative: &str) {
        let path = self.root.join(relative);
        if !path.is_file() {
            self.notice = Some(format!("Документ не найден: {}", path.display()));
            return;
        }
        if let Err(error) = Command::new("explorer.exe").arg(&path).creation_flags(runner::NO_WINDOW).spawn() {
            self.notice = Some(format!("Не удалось открыть документ: {error}"));
        }
    }

    fn help_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Помощь");
            ui.add_space(8.0);
            ui.strong("Обычные классы в формат STALZONE");
            ui.label("1. Подготовьте .class, папку class-файлов или обычный JAR. Для своих исходников выберите Java 9.");
            ui.label("2. Из папки проекта выполните команду ниже, подставив свой путь.");
            let command = r#".\sz.cmd encode "C:\work\compiled" --out ".\out\library-e629.jar"#;
            ui.horizontal_wrapped(|ui| {
                ui.monospace(command);
                if ui.button("Копировать команду").clicked() {
                    ui.ctx().copy_text(command.to_string());
                }
            });
            ui.label("3. Дождитесь сообщения «wrote ... encrypted records». Результат появится в out.");
            ui.label("4. Подключите архив через загрузчик — варианты описаны в инструкции.");
            if ui.button("Открыть пошаговую инструкцию (.md)").clicked() {
                self.open_document("class-repairing/docs/encoding.md");
            }
            ui.add_space(12.0);
            ui.separator();
            ui.strong("Что важно знать");
            ui.label("Поддерживаются классы до Java 9 включительно. Не каждый сторонний JAR подходит для преобразования.");
            ui.label("Конвертация создаёт архив. Она сама не подключает его к игре и не заменяет уже загруженный класс.");
            ui.label("Во вкладке «Изменения» выберите готовый .class, проверьте план, примените совместимые тела методов и при необходимости восстановите копию.");
            if ui.button("Подробнее об ограничениях и live-правках (.md)").clicked() {
                self.open_document("class-repairing/docs/limitations.md");
            }
        });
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
            ui.vertical_centered(|ui| {
                ui.add_space(90.0);
                ui.heading("Подключиться. Найти. Выгрузить.");
                ui.add_space(12.0);
                ui.label("Запустите STALZONE и подключитесь к игре.");
                ui.label("Найдите нужный класс и сохраните его в архив или папку.");
                ui.add_space(20.0);
                if ui.add_sized([240.0, 44.0], egui::Button::new("Подключиться к игре")).clicked() {
                    self.serve = Some(Serve::start(&self.root));
                }
                ui.add_space(12.0);
                if ui.link("Проверить установку и состояние игры").clicked() {
                    self.tab = Tab::Status;
                    self.refresh_status();
                }
            });
            return;
        };
        match serve.state() {
            ServeState::Starting => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Подключение к игре…");
                });
                ui.label("При первом подключении чтение метаданных может занять некоторое время.");
                return;
            }
            ServeState::Failed(error) => {
                ui.colored_label(Color32::from_rgb(230, 90, 80), format!("Не удалось подключиться: {error}"));
                ui.label("Проверьте, что игра запущена. Если инструменты ещё не настроены, откройте «Состояние».");
                if ui.button("Попробовать снова").clicked() {
                    self.serve = Some(Serve::start(&self.root));
                }
                return;
            }
            ServeState::Ready => {}
        }
        // The panels only read; requests go out after drawing, when nothing borrows `serve`.
        let mut clicked: Option<String> = None;
        let mut pick_patch = None;
        let mut refresh = false;
        let mut dump: Option<(Vec<String>, bool)> = None;
        let mut open_output = None;
        let mut browser_action = None;
        let classes = serve.classes();
        let filter = normalized_filter(&self.filter);
        let shown: Vec<&String> = classes.iter().filter(|name| matches_filter(name, &filter)).collect();

        egui::Panel::left("class_list").resizable(true).default_size(340.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("1. Найти класс");
                if serve.classes_loading() {
                    ui.spinner();
                }
            });
            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Имя класса или пакет…").desired_width(f32::INFINITY));
            ui.horizontal(|ui| {
                refresh = ui.add_enabled(!serve.busy(), egui::Button::new("Обновить список")).clicked();
                if !self.filter.is_empty() && ui.button("Сбросить поиск").clicked() {
                    self.filter.clear();
                }
            });
            ui.label(RichText::new(format!("{} из {}", shown.len(), classes.len())).weak());
            if shown.is_empty() && !serve.classes_loading() {
                ui.label("Ничего не найдено. Попробуйте часть имени или название пакета.");
            }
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
            ui.heading("2. Сохранить классы");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.dump_folder, false, "Архив .jar");
                ui.selectable_value(&mut self.dump_folder, true, "Папка с .class");
            });
            ui.label(RichText::new("Выберите, что сохранить. Место выберете в диалоге Windows.").weak());
            ui.horizontal_wrapped(|ui| {
                let idle = !serve.busy() && self.dialog.is_none();
                if ui.add_enabled(idle && self.selected.is_some(), egui::Button::new("Выбранный класс")).clicked() {
                    dump = self.selected.clone().map(|name| (vec![name], false));
                }
                if ui.add_enabled(idle && found > 0 && !filter.is_empty(), egui::Button::new(format!("Найденные ({found})"))).clicked() {
                    dump = Some((shown.iter().map(|name| (*name).clone()).collect(), false));
                }
                if ui.add_enabled(idle && !classes.is_empty(), egui::Button::new(format!("Все ({})", classes.len()))).clicked() {
                    dump = Some((Vec::new(), true));
                }
            });
            if self.dialog.is_some() {
                ui.label(if self.pending_patch.is_some() {
                    "Выберите изменённый .class в открытом диалоге Windows."
                } else {
                    "Выберите место сохранения в открытом диалоге Windows."
                });
            }
            if let Some((done, total)) = serve.dump_progress() {
                ui.add(egui::ProgressBar::new(if total > 0 { done as f32 / total as f32 } else { 0.0 }).show_percentage());
            }
            if let Some(line) = serve.dump_status() {
                ui.label(line);
            }
            if let Some(output) = serve.dump_output() {
                if ui.button("Открыть папку с результатом").clicked() {
                    open_output = Some(output.to_path_buf());
                }
            }
            if !serve.dump_errors().is_empty() {
                egui::CollapsingHeader::new(format!("Не удалось выгрузить: {}", serve.dump_errors().len())).show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(100.0).show(ui, |ui| {
                        for (name, error) in serve.dump_errors() {
                            ui.label(format!("{name}: {error}"));
                        }
                    });
                });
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
                Some(Ok(info)) => browser_action = self.browser.show(ui, info, serve),
            }
        });
        if refresh {
            serve.refresh();
        }
        if let Some(name) = clicked {
            serve.request_class(&name);
            self.selected = Some(name);
            self.browser = browser::Browser::default();
            browser_action = None;
        }
        if let Some(action) = browser_action {
            match action {
                browser::Action::Statics => {
                    if let Some(name) = &self.selected {
                        serve.request_statics(name);
                    }
                }
                browser::Action::Preview { kind, method } => {
                    if let Some(name) = &self.selected {
                        serve.request_preview(name, kind, method.as_ref().map(|m| m.0.as_str()), method.as_ref().map(|m| m.1.as_str()));
                    }
                }
                browser::Action::Object(address) => {
                    serve.request_object(&address, self.object_limit);
                    self.object_history = vec![address];
                    self.object_open = true;
                }
                browser::Action::Help => self.tab = Tab::Help,
                browser::Action::PickPatch => pick_patch = self.selected.clone(),
                browser::Action::ClearPatch => serve.clear_patch(),
                browser::Action::PlanPatch { source, method } => {
                    if let Some(name) = &self.selected {
                        serve.request_patch_plan(name, &source, method.as_ref().map(|m| m.0.as_str()), method.as_ref().map(|m| m.1.as_str()));
                    }
                }
                browser::Action::ApplyPatch(token) => serve.request_patch_apply(&token),
                browser::Action::RestorePatch(backup) => serve.request_patch_restore(&backup),
            }
        }
        if let Some((names, all)) = dump {
            self.choose_dump(names, all, self.dump_folder);
        }
        if let Some(name) = pick_patch {
            self.choose_patch(name);
        }
        if let Some(output) = open_output {
            self.open_result(&output);
        }
    }

    fn object_window(&mut self, ctx: &egui::Context) {
        let Some(serve) = &mut self.serve else { return };
        let mut requested = None;
        egui::Window::new("Объект").open(&mut self.object_open).default_size([720.0, 440.0]).show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(self.object_history.len() > 1 && !serve.busy(), egui::Button::new("Назад")).clicked() {
                    self.object_history.pop();
                    requested = self.object_history.last().cloned();
                }
                if ui.add_enabled(!serve.busy(), egui::Button::new("Обновить")).clicked() {
                    requested = self.object_history.last().cloned();
                }
                ui.label("Показать полей / элементов:");
                ui.add(egui::DragValue::new(&mut self.object_limit).range(1..=200));
            });
            ui.label(RichText::new("Снимок памяти: если объект переместился, перечитайте исходное static-поле.").weak());
            if serve.object_loading() {
                ui.spinner();
            } else {
                match serve.object() {
                    Some(Ok(inspection)) => {
                        ui.heading(&inspection.name);
                        if let Some(address) = &inspection.address {
                            ui.monospace(address);
                        }
                        if let Some(length) = inspection.length {
                            ui.label(format!("Элементов: {length}"));
                        }
                        if inspection.truncated {
                            ui.label("Показана часть значений. Увеличьте лимит и нажмите «Обновить».");
                        }
                        if let Some(address) = browser::inspection_table(ui, inspection, "") {
                            self.object_history.push(address.clone());
                            requested = Some(address);
                        }
                    }
                    Some(Err(error)) => { ui.colored_label(Color32::LIGHT_RED, error); }
                    None => { ui.label("Выберите объект в static-поле."); }
                }
            }
        });
        if let Some(address) = requested {
            serve.request_object(&address, self.object_limit);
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

fn normalized_filter(value: &str) -> String {
    value.trim().replace('.', "/").to_lowercase()
}

fn matches_filter(value: &str, filter: &str) -> bool {
    filter.is_empty() || value.replace('.', "/").to_lowercase().contains(filter)
}

fn open_folder(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("Результат ещё не создан: {}", path.display()));
    }
    let folder = if path.is_dir() { path } else {
        path.parent().ok_or_else(|| "Не удалось определить папку результата".to_string())?
    };
    Command::new("explorer.exe").arg(folder).creation_flags(runner::NO_WINDOW)
        .spawn().map(|_| ()).map_err(|error| format!("Не удалось открыть папку: {error}"))
}

impl Drop for App {
    fn drop(&mut self) {
        if let Some(dialog) = &self.dialog {
            if dialog.running() {
                dialog.kill();
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll();
        egui::Panel::top("tabs").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Classes, "Классы игры");
                ui.selectable_value(&mut self.tab, Tab::Status, "Состояние");
                ui.selectable_value(&mut self.tab, Tab::Build, "Сборка и инструменты");
                ui.selectable_value(&mut self.tab, Tab::Help, "Помощь");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.job_running() && ui.button(format!("Выполняется: {}", self.job_title)).clicked() {
                        self.tab = Tab::Build;
                    }
                    ui.label(RichText::new("monoline-sz").weak()).on_hover_text(self.root.display().to_string());
                });
            });
        });
        if let Some(notice) = self.notice.clone() {
            egui::Panel::top("notice").show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(Color32::from_rgb(230, 90, 80), notice);
                    if ui.button("Закрыть").clicked() {
                        self.notice = None;
                    }
                });
            });
        }
        egui::CentralPanel::default().show(ui, |ui| match self.tab {
            Tab::Status => self.status_tab(ui),
            Tab::Build => self.build_tab(ui),
            Tab::Classes => self.classes_tab(ui),
            Tab::Help => self.help_tab(ui),
        });
        self.object_window(ui.ctx());
        // Child processes report on their own threads; keep the view current while any runs.
        let busy = self.job_running() || self.status_job.is_some() || self.dialog.is_some() || self.serve.as_ref().is_some_and(Serve::busy);
        if busy {
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{matches_filter, normalized_filter, open_folder};
    use std::path::Path;

    #[test]
    fn search_matches_package_case_and_member_types() {
        let query = normalized_filter("  Org.LWJGL  ");
        assert!(matches_filter("org/lwjgl/system/MemoryUtil", &query));
        assert!(matches_filter("(Lorg/lwjgl/Pointer;)V", &query));
        assert!(!matches_filter("java/lang/Object", &query));
        assert!(matches_filter("anything", &normalized_filter("  ")));
    }

    #[test]
    fn missing_result_does_not_open_explorer() {
        assert!(open_folder(Path::new("C:\\missing-sz-test-result\\classes.jar")).is_err());
    }
}
