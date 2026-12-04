//! Small pieces the tabs share: a folder with a button that opens it.

use std::fs;
use std::path::Path;
use std::process::Command;

use eframe::egui;

/// Open `folder` in Explorer; it is made first if it is not there yet.
pub fn open_folder(folder: &Path) {
    let _ = fs::create_dir_all(folder);
    let _ = Command::new("explorer").arg(folder).spawn();
}

/// `folder` as text, and "Открыть" next to it.
pub fn folder_row(ui: &mut egui::Ui, folder: &Path) {
    ui.horizontal(|ui| {
        if ui
            .small_button("Открыть")
            .on_hover_text("открыть папку в проводнике")
            .clicked()
        {
            open_folder(folder);
        }
        ui.weak(egui::RichText::new(folder.display().to_string()).monospace());
    });
}
