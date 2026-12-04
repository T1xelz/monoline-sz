//! Class inspection and previews, using the same live runtime as the class list.
use eframe::egui::{self, Color32, RichText};

use crate::serve::{ClassInfo, Inspection, Preview, Serve};
use crate::{matches_filter, normalized_filter};

#[derive(Default, PartialEq)]
enum View {
    #[default]
    Members,
    Statics,
    Bytecode,
    Java,
    Changes,
}

pub enum Action {
    Statics,
    Preview { kind: &'static str, method: Option<(String, String)> },
    Object(String),
    Help,
    PickPatch,
    ClearPatch,
    PlanPatch { source: String, method: Option<(String, String)> },
    ApplyPatch(String),
    RestorePatch(String),
}

#[derive(Default)]
pub struct Browser {
    view: View,
    method: Option<(String, String)>,
    filter: String,
    patch_source: String,
    patch_method: Option<(String, String)>,
}

impl Browser {
    pub fn show(&mut self, ui: &mut egui::Ui, info: &ClassInfo, serve: &Serve) -> Option<Action> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.heading(&info.name);
            if ui.button("Копировать имя").clicked() {
                ui.ctx().copy_text(info.name.clone());
            }
        });
        egui::CollapsingHeader::new("Сведения о классе").show(ui, |ui| {
            ui.monospace(format!("Klass {}", info.klass));
            ui.label(format!("{} ({:#06x}), class file {}", info.modifiers.join(" "), info.flags, info.version));
            ui.label(format!("Наследует: {}", info.superclasses.join(" < ")));
            ui.label(format!("Интерфейсы: {}", info.interfaces.join(", ")));
        });
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.view, View::Members, "Поля и методы");
            ui.selectable_value(&mut self.view, View::Statics, "Статики");
            ui.selectable_value(&mut self.view, View::Bytecode, "Байткод");
            ui.selectable_value(&mut self.view, View::Java, "Java");
            ui.selectable_value(&mut self.view, View::Changes, "Изменения");
        });
        match self.view {
            View::Members => action = self.members(ui, info, serve.busy()),
            View::Changes => {
                action = egui::ScrollArea::vertical().id_salt("class_changes")
                    .auto_shrink([false, false]).show(ui, |ui| self.changes(ui, info, serve)).inner;
            }
            View::Statics => {
                ui.label(RichText::new("Текущие значения из памяти игры. Обновление выполняется по запросу.").weak());
                if ui.add_enabled(!serve.busy(), egui::Button::new("Обновить значения")).clicked() {
                    action = Some(Action::Statics);
                }
                if serve.statics_loading() {
                    ui.spinner();
                } else {
                    match serve.statics() {
                        None if !serve.busy() => action = Some(Action::Statics),
                        None => { ui.label("Дождитесь завершения текущей операции."); }
                        Some(Err(error)) => { ui.colored_label(Color32::LIGHT_RED, error); }
                        Some(Ok(inspection)) => {
                            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Поиск по полям и типам…"));
                            action = inspection_table(ui, inspection, &self.filter).map(Action::Object);
                        }
                    }
                }
            }
            View::Bytecode | View::Java => {
                let kind = if self.view == View::Java { "decompile" } else { "bytecode" };
                if self.view == View::Bytecode {
                    egui::ComboBox::from_id_salt("preview_method")
                        .selected_text(self.method.as_ref().map(|(name, descriptor)| format!("{name}{descriptor}")).unwrap_or_else(|| "Весь класс".into()))
                        .width(ui.available_width().min(500.0))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.method, None, "Весь класс");
                            for method in &info.methods {
                                ui.selectable_value(&mut self.method, Some((method.name.clone(), method.descriptor.clone())), format!("{}{}", method.name, method.descriptor));
                            }
                        });
                }
                ui.horizontal(|ui| {
                    if ui.add_enabled(!serve.busy(), egui::Button::new(if kind == "decompile" { "Декомпилировать класс" } else { "Показать байткод" })).clicked() {
                        action = Some(Action::Preview { kind, method: if kind == "bytecode" { self.method.clone() } else { None } });
                    }
                    if serve.preview_loading() {
                        ui.spinner();
                        ui.label("Подготовка кода…");
                    }
                });
                ui.label(RichText::new("Код восстанавливается из текущей JVM. Java — результат декомпиляции.").weak());
                if ui.link("О редактировании и применении изменений").clicked() {
                    action = Some(Action::Help);
                }
                if !serve.preview_loading() {
                    let method = if kind == "bytecode" { self.method.as_ref() } else { None };
                    match serve.preview_for(kind, method.map(|m| m.0.as_str()), method.map(|m| m.1.as_str())) {
                        Some(Ok(preview)) if preview_matches(preview, kind, self.method.as_ref()) => {
                            if ui.button("Копировать код").clicked() {
                                ui.ctx().copy_text(preview.text.clone());
                            }
                            egui::ScrollArea::both().id_salt("code_preview").auto_shrink([false, false]).show(ui, |ui| {
                                let mut text = preview.text.as_str();
                                ui.add(egui::TextEdit::multiline(&mut text).code_editor().desired_width(f32::INFINITY));
                            });
                        }
                        Some(Err(error)) => { ui.colored_label(Color32::LIGHT_RED, error); }
                        _ => { ui.label("Нажмите кнопку выше, чтобы получить код."); }
                    }
                }
            }
        }
        action
    }

    pub fn patch_source(&self) -> &str {
        &self.patch_source
    }

    pub fn set_patch_source(&mut self, path: String) {
        self.patch_source = path;
        self.view = View::Changes;
    }

    fn changes(&mut self, ui: &mut egui::Ui, info: &ClassInfo, serve: &Serve) -> Option<Action> {
        let mut action = None;
        let mut changed = false;
        ui.label("Выберите отредактированный .class, проверьте план и примените готовые изменения.");
        ui.label(RichText::new("Поддерживаются тела интерпретируемых методов в пределах текущего размера и пула констант. Резервная копия создаётся автоматически.").weak());
        ui.horizontal(|ui| {
            changed = ui.add_enabled(!serve.busy(), egui::TextEdit::singleline(&mut self.patch_source)
                .hint_text("Путь к .class").desired_width(ui.available_width() - 160.0)).changed();
            if ui.add_enabled(!serve.busy(), egui::Button::new("Выбрать .class…")).clicked() {
                action = Some(Action::PickPatch);
            }
        });
        let previous_method = self.patch_method.clone();
        ui.add_enabled_ui(!serve.busy(), |ui| {
            egui::ComboBox::from_id_salt("patch_method")
                .selected_text(self.patch_method.as_ref().map(|(name, descriptor)| format!("{name}{descriptor}")).unwrap_or_else(|| "Весь класс".into()))
                .width(ui.available_width().min(500.0))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.patch_method, None, "Весь класс");
                    for method in &info.methods {
                        ui.selectable_value(&mut self.patch_method, Some((method.name.clone(), method.descriptor.clone())), format!("{}{}", method.name, method.descriptor));
                    }
                });
        });
        changed |= previous_method != self.patch_method;
        if changed {
            action = Some(Action::ClearPatch);
        }
        if ui.add_enabled(!serve.busy() && !self.patch_source.trim().is_empty(), egui::Button::new("Проверить изменения")).clicked() {
            action = Some(Action::PlanPatch { source: self.patch_source.clone(), method: self.patch_method.clone() });
        }
        if serve.patch_loading() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Сравнение класса и проверка байткода…");
            });
        }
        if serve.patch_writing() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Применение или восстановление с проверкой памяти…");
            });
        }
        let selected = self.patch_method.as_ref();
        if !changed {
            match serve.patch_for(&info.name.replace('.', "/"), &self.patch_source,
                selected.map(|method| method.0.as_str()), selected.map(|method| method.1.as_str())) {
                Some(Ok(plan)) => {
                    if let Some(error) = &plan.verification_error {
                        ui.colored_label(Color32::LIGHT_RED, error);
                    }
                    if !plan.verification.is_null() {
                        ui.label(format!("ASM: {} · HotSpot: {}",
                            plan.verification["asm"].as_str().unwrap_or("—"),
                            plan.verification["hotspot"].as_str().unwrap_or("—")));
                    }
                    egui::ScrollArea::vertical().id_salt("patch_methods").max_height(220.0).show(ui, |ui| {
                        egui::Grid::new("patch_methods_grid").striped(true).show(ui, |ui| {
                            for method in &plan.methods {
                                let label = match method.status.as_str() {
                                    "ready" => "Готов",
                                    "blocked" => "Несовместим",
                                    "unchanged" => "Без изменений",
                                    other => other,
                                };
                                ui.label(label);
                                ui.monospace(format!("{}{}", method.method, method.descriptor));
                                ui.label(method.reason.clone().unwrap_or_else(|| match (method.core_length, method.old_length) {
                                    (Some(core), Some(old)) => format!("{core} / {old} байт"),
                                    _ => String::new(),
                                }));
                                ui.end_row();
                            }
                        });
                    });
                    if let Some(token) = &plan.token {
                        if ui.add_enabled(plan.ready && !serve.busy(), egui::Button::new("Применить проверенный план")).clicked() {
                            action = Some(Action::ApplyPatch(token.clone()));
                        }
                    } else if plan.ready && !plan.methods.iter().any(|method| method.status == "ready") {
                        ui.label("Изменений для применения нет.");
                    }
                }
                Some(Err(error)) => { ui.colored_label(Color32::LIGHT_RED, error); }
                None => {}
            }
        }
        if let Some(result) = serve.patch_result() {
            match result {
                Ok(result) => {
                    ui.label(format!("Последняя операция — {}: методов {}, проверка {}.",
                        if result.restored { "Восстановлено" } else if result.applied { "Применено" } else { "Нет изменений" },
                        result.changed, if result.verified { "пройдена" } else { "не пройдена" }));
                }
                Err(error) => { ui.colored_label(Color32::LIGHT_RED, error); }
            }
        }
        if let Some(backup) = serve.patch_backup() {
            ui.separator();
            ui.label(format!("Последняя резервная копия: {backup}"));
            if ui.add_enabled(!serve.busy(), egui::Button::new("Восстановить последнюю копию")).clicked() {
                action = Some(Action::RestorePatch(backup.to_string()));
            }
        }
        action
    }

    fn members(&mut self, ui: &mut egui::Ui, info: &ClassInfo, busy: bool) -> Option<Action> {
        let mut action = None;
        ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Поиск по полям, методам и типам…").desired_width(f32::INFINITY));
        let filter = normalized_filter(&self.filter);
        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
            egui::CollapsingHeader::new(format!("Поля ({})", info.fields.len())).id_salt("fields_header").default_open(true).show(ui, |ui| {
                egui::Grid::new("fields").striped(true).show(ui, |ui| {
                    for field in &info.fields {
                        if !matches_filter(&field.name, &filter) && !matches_filter(&field.descriptor, &filter) {
                            continue;
                        }
                        ui.monospace(format!("+{:#x} {:04x}", field.offset, field.flags));
                        ui.monospace(format!("{} {}", field.descriptor, field.name));
                        if field.r#static && ui.add_enabled(!busy, egui::Button::new("Значение").small()).clicked() {
                            self.view = View::Statics;
                            self.filter = field.name.clone();
                            action = Some(Action::Statics);
                        }
                        ui.end_row();
                    }
                });
            });
            egui::CollapsingHeader::new(format!("Методы ({})", info.methods.len())).id_salt("methods_header").default_open(true).show(ui, |ui| {
                egui::Grid::new("methods").striped(true).show(ui, |ui| {
                    for method in &info.methods {
                        if !matches_filter(&method.name, &filter) && !matches_filter(&method.descriptor, &filter) {
                            continue;
                        }
                        ui.monospace(format!("{:04x}", method.flags));
                        ui.monospace(format!("{}{}", method.name, method.descriptor));
                        if ui.add_enabled(!busy, egui::Button::new("Байткод").small()).clicked() {
                            self.view = View::Bytecode;
                            self.method = Some((method.name.clone(), method.descriptor.clone()));
                            action = Some(Action::Preview { kind: "bytecode", method: self.method.clone() });
                        }
                        ui.end_row();
                    }
                });
            });
        });
        action
    }
}

fn preview_matches(preview: &Preview, kind: &str, method: Option<&(String, String)>) -> bool {
    preview.kind == kind && (kind == "decompile" || match method {
        None => preview.method.is_none(),
        Some((name, descriptor)) => preview.method.as_ref() == Some(name) && preview.descriptor.as_ref() == Some(descriptor),
    })
}

pub fn inspection_table(ui: &mut egui::Ui, inspection: &Inspection, query: &str) -> Option<String> {
    let mut selected = None;
    let filter = normalized_filter(query);
    if inspection.fields.is_empty() {
        ui.label("Полей нет.");
    }
    egui::ScrollArea::both().id_salt("inspection").auto_shrink([false, false]).show(ui, |ui| {
        egui::Grid::new("inspection_fields").striped(true).show(ui, |ui| {
            for field in &inspection.fields {
                if !matches_filter(&field.name, &filter) && !matches_filter(&field.descriptor, &filter) {
                    continue;
                }
                ui.monospace(&field.name).on_hover_text(format!("{}: {}", field.declaring_class, field.descriptor));
                if let Some(error) = &field.error {
                    ui.colored_label(Color32::LIGHT_RED, error);
                } else if let Some(value) = &field.value {
                    ui.add(egui::Label::new(RichText::new(&value.display).monospace()).selectable(true))
                        .on_hover_text(value.class_name.as_deref().unwrap_or(&field.descriptor));
                    if let Some(address) = &value.address {
                        if ui.small_button("Раскрыть").clicked() {
                            selected = Some(address.clone());
                        }
                    }
                }
                ui.end_row();
            }
        });
    });
    selected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_is_bound_to_kind_and_overload() {
        let preview = Preview { text: "RETURN".into(), kind: "bytecode".into(), method: Some("run".into()), descriptor: Some("()V".into()) };
        assert!(preview_matches(&preview, "bytecode", Some(&("run".into(), "()V".into()))));
        assert!(!preview_matches(&preview, "bytecode", Some(&("run".into(), "(I)V".into()))));
        assert!(!preview_matches(&preview, "decompile", None));
        assert!(!preview_matches(&preview, "bytecode", None));
    }
}
