//! The right side of the "Игра" tab: a class (members, statics) or an object,
//! with back and forward through what was opened.

use eframe::egui::{self, RichText};

use crate::session::{Body, ClassView, FieldRow, ObjectView, Request, Session, Shown};
use crate::tools::{Tools, Where};

/// What the inspector shows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// A `Klass`.
    Class(u64),
    /// A Java object.
    Object(u64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Members,
    Statics,
    Bytecode,
    Java,
    Patch,
}

enum View {
    Empty,
    Loading,
    Class(ClassView),
    Object(ObjectView),
    Failed(String),
}

pub struct Inspector {
    history: Vec<Place>,
    at: usize,
    view: View,
    part: Part,
    /// Members whose name or type contain this, ignoring case.
    filter: String,
}

impl Inspector {
    pub fn new() -> Self {
        Self {
            history: Vec::new(),
            at: 0,
            view: View::Empty,
            part: Part::Statics,
            filter: String::new(),
        }
    }

    pub fn current(&self) -> Option<Place> {
        self.history.get(self.at).copied()
    }

    /// Open `place`; what was ahead of the current place is dropped.
    pub fn go(&mut self, place: Place, session: &Session) {
        if self.current() == Some(place) {
            return;
        }
        self.history.truncate(self.at + 1);
        self.history.push(place);
        self.at = self.history.len() - 1;
        self.reload(session);
    }

    /// Read the current place again.
    pub fn reload(&mut self, session: &Session) {
        let Some(place) = self.current() else {
            return;
        };
        self.view = View::Loading;
        session.send(match place {
            Place::Class(klass) => Request::Class(klass),
            Place::Object(address) => Request::Object(address),
        });
    }

    pub fn class_read(&mut self, view: Result<ClassView, String>) {
        self.view = view.map_or_else(View::Failed, View::Class);
    }

    pub fn object_read(&mut self, view: Result<ObjectView, String>) {
        self.view = view.map_or_else(View::Failed, View::Object);
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, session: &Session, tools: &mut Tools, place: &Where) {
        let mut go = None;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.at > 0, egui::Button::new("Назад"))
                .on_hover_text("к тому, что было открыто до этого")
                .clicked()
            {
                self.at -= 1;
                self.reload(session);
            }
            if ui
                .add_enabled(
                    self.at + 1 < self.history.len(),
                    egui::Button::new("Вперёд"),
                )
                .on_hover_text("обратно туда, откуда вернулись")
                .clicked()
            {
                self.at += 1;
                self.reload(session);
            }
            if ui
                .add_enabled(self.current().is_some(), egui::Button::new("Перечитать"))
                .clicked()
            {
                self.reload(session);
            }
        });
        ui.separator();

        match &self.view {
            View::Empty => {
                ui.weak("Выберите класс слева.");
            }
            View::Loading => {
                ui.spinner();
            }
            View::Failed(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            View::Class(view) => {
                go = class_ui(ui, view, &mut self.part, &mut self.filter, tools, place);
            }
            View::Object(view) => go = object_ui(ui, view),
        }
        if let Some(place) = go {
            self.go(place, session);
        }
    }
}

fn class_ui(
    ui: &mut egui::Ui,
    view: &ClassView,
    part: &mut Part,
    filter: &mut String,
    tools: &mut Tools,
    place: &Where,
) -> Option<Place> {
    let mut go = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&view.name).strong().monospace());
        ui.weak(format!("Klass {:#x}", view.klass));
    });
    if !view.supers.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.weak("extends");
            for (name, klass) in &view.supers {
                if ui.link(name).clicked() {
                    go = Some(Place::Class(*klass));
                }
            }
        });
    }
    ui.horizontal(|ui| {
        ui.selectable_value(part, Part::Statics, "Статики");
        ui.selectable_value(part, Part::Members, "Члены");
        ui.selectable_value(part, Part::Bytecode, "Байткод");
        ui.selectable_value(part, Part::Java, "Java");
        ui.selectable_value(part, Part::Patch, "Правка");
        if *part == Part::Members {
            ui.separator();
            ui.label("поиск");
            ui.text_edit_singleline(filter);
        }
    });
    ui.separator();

    match part {
        Part::Statics => {
            egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
                let statics: Vec<&FieldRow> = view
                    .fields
                    .iter()
                    .filter(|row| row.field.is_static())
                    .collect();
                if statics.is_empty() {
                    ui.weak("Статических полей нет.");
                }
                if let Some(place) = field_grid(ui, "statics", &statics) {
                    go = Some(place);
                }
            });
        }
        Part::Members => {
            egui::ScrollArea::both()
                .auto_shrink(false)
                .show(ui, |ui| members_ui(ui, view, filter));
        }
        Part::Bytecode => tools.bytecode_ui(ui, &view.name, place),
        Part::Java => tools.java_ui(ui, &view.name, place),
        Part::Patch => tools.patch_ui(ui, &view.name, place),
    }
    go
}

fn members_ui(ui: &mut egui::Ui, view: &ClassView, filter: &str) {
    let filter = filter.to_lowercase();
    let wanted = |name: &str, descriptor: &str| {
        filter.is_empty()
            || name.to_lowercase().contains(&filter)
            || descriptor.to_lowercase().contains(&filter)
    };

    ui.label(RichText::new(format!("Поля: {}", view.fields.len())).strong());
    egui::Grid::new("fields").striped(true).show(ui, |ui| {
        for row in &view.fields {
            let field = &row.field;
            if !wanted(&field.name, &field.descriptor) {
                continue;
            }
            ui.monospace(format!("+{:#x}", field.offset));
            ui.monospace(format!("{:04x}", field.flags));
            ui.monospace(if field.is_static() { "static" } else { "" });
            ui.monospace(&field.descriptor);
            ui.monospace(&field.name);
            ui.end_row();
        }
    });

    ui.add_space(8.0);
    ui.label(RichText::new(format!("Методы: {}", view.methods.len())).strong());
    egui::Grid::new("methods").striped(true).show(ui, |ui| {
        for method in &view.methods {
            if !wanted(&method.name, &method.descriptor) {
                continue;
            }
            ui.monospace(format!("{:04x}", method.flags));
            ui.monospace(format!("{}{}", method.name, method.descriptor));
            match &method.code {
                Some(code) => ui.weak(code),
                None => ui.weak("без кода"),
            };
            ui.end_row();
        }
    });
}

fn object_ui(ui: &mut egui::Ui, view: &ObjectView) -> Option<Place> {
    let mut go = None;
    ui.horizontal_wrapped(|ui| {
        ui.monospace(format!("{:#x}", view.address));
        if ui
            .link(RichText::new(&view.class).strong().monospace())
            .clicked()
        {
            go = Some(Place::Class(view.klass));
        }
        ui.weak(format!("Klass {:#x}", view.klass));
    });
    ui.separator();

    egui::ScrollArea::both()
        .auto_shrink(false)
        .show(ui, |ui| match &view.body {
            Body::String(text) => {
                ui.monospace(format!("{text:?}"));
            }
            Body::Array { length, elements } => {
                ui.label(format!("длина {length}"));
                egui::Grid::new("elements").striped(true).show(ui, |ui| {
                    for (index, element) in elements.iter().enumerate() {
                        ui.monospace(format!("[{index}]"));
                        if let Some(place) = value_ui(ui, element) {
                            go = Some(place);
                        }
                        ui.end_row();
                    }
                });
                if *length as usize > elements.len() {
                    ui.weak(format!("… ещё {}", *length as usize - elements.len()));
                }
            }
            Body::Fields(groups) => {
                for (class, rows) in groups {
                    ui.label(RichText::new(class).strong());
                    let rows: Vec<&FieldRow> = rows.iter().collect();
                    if let Some(place) = field_grid(ui, class, &rows) {
                        go = Some(place);
                    }
                    ui.add_space(6.0);
                }
            }
        });
    go
}

/// Offset, type, name and value of each field; a reference opens its object.
fn field_grid(ui: &mut egui::Ui, id: &str, rows: &[&FieldRow]) -> Option<Place> {
    let mut go = None;
    egui::Grid::new(id).striped(true).show(ui, |ui| {
        for row in rows {
            ui.monospace(format!("+{:#x}", row.field.offset));
            ui.monospace(&row.field.descriptor);
            ui.monospace(&row.field.name);
            if let Some(value) = &row.value
                && let Some(place) = value_ui(ui, value)
            {
                go = Some(place);
            }
            ui.end_row();
        }
    });
    go
}

fn value_ui(ui: &mut egui::Ui, value: &Shown) -> Option<Place> {
    if let Some(address) = value.object {
        return ui
            .link(RichText::new(&value.text).monospace())
            .clicked()
            .then_some(Place::Object(address));
    }
    ui.monospace(&value.text);
    None
}
