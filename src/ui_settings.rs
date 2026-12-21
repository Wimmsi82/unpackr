//! The three settings tabs: formats, extraction, advanced.

use eframe::egui::{self, RichText};

use crate::app::App;
#[cfg(not(windows))]
use crate::encoding;
use crate::formats::FORMATS;
use crate::settings::{DestinationMode, FolderDate, FolderMode};

/// Vertical space between settings sections.
const SECTION_GAP: f32 = 12.0;
/// Bounds of the detection threshold in percent.
#[cfg(not(windows))]
const MIN_THRESHOLD: u8 = 0;
#[cfg(not(windows))]
const MAX_THRESHOLD: u8 = 100;
/// Label of the "show the result" option.
#[cfg(not(windows))]
const REVEAL_LABEL: &str = "Show extracted items in Finder";
#[cfg(windows)]
const REVEAL_LABEL: &str = "Show extracted items in Explorer";
/// Label of the per-job button that shows the result; the text differs from `REVEAL_LABEL`, so it needs its own constant.
#[cfg(not(windows))]
pub const REVEAL_BUTTON_LABEL: &str = "Show in Finder";
#[cfg(windows)]
pub const REVEAL_BUTTON_LABEL: &str = "Show in Explorer";
/// Label of the "dispose of the archive" option.
#[cfg(not(windows))]
const TRASH_LABEL: &str = "Move archive to Trash";
#[cfg(windows)]
const TRASH_LABEL: &str = "Move archive to Recycle Bin";

/// "Formats" tab: all known formats and whether Unpackr can extract them.
pub fn show_formats(ui: &mut egui::Ui) {
    let supported = FORMATS.iter().filter(|format| format.supported).count();
    ui.label(format!(
        "{supported} of {} format groups can be extracted.",
        FORMATS.len()
    ));
    ui.add_space(4.0);
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        egui::Grid::new("formats")
            .striped(true)
            .num_columns(3)
            .spacing([16.0, 6.0])
            .show(ui, |ui| {
                ui.label(RichText::new("File Format").strong());
                ui.label(RichText::new("Extensions").strong());
                ui.label(RichText::new("Status").strong());
                ui.end_row();
                for format in &FORMATS {
                    ui.label(format.name);
                    ui.label(format.extensions.join(", "));
                    if format.supported {
                        ui.label("supported");
                    } else {
                        ui.label(RichText::new("not yet").color(ui.visuals().weak_text_color()));
                    }
                    ui.end_row();
                }
            });
    });
}

/// Menu text for a destination mode; the fixed-folder entry shows the chosen folder's name.
fn destination_label(app: &App, mode: DestinationMode) -> String {
    match mode {
        DestinationMode::SameFolder => "Same Folder as Archive".to_string(),
        DestinationMode::AskEveryTime => "Ask for Destination".to_string(),
        DestinationMode::FixedFolder => {
            let folder = app
                .settings
                .destination_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            format!("Folder “{folder}”")
        }
    }
}

/// Destination drop-down plus "Other …" button, which picks a folder and switches to the fixed-folder mode.
fn destination_picker(app: &mut App, ui: &mut egui::Ui) {
    ui.label("Extract archives to:");
    ui.horizontal(|ui| {
        let current = destination_label(app, app.settings.destination_mode);
        egui::ComboBox::from_id_salt("destination")
            .selected_text(current)
            .show_ui(ui, |ui| {
                for mode in [
                    DestinationMode::SameFolder,
                    DestinationMode::AskEveryTime,
                    DestinationMode::FixedFolder,
                ] {
                    let label = destination_label(app, mode);
                    ui.selectable_value(&mut app.settings.destination_mode, mode, label);
                }
            });
        if ui.button("Other …").clicked() {
            if let Some(folder) = rfd::FileDialog::new()
                .set_title("Choose Destination Folder")
                .pick_folder()
            {
                app.settings.destination_path = folder;
                app.settings.destination_mode = DestinationMode::FixedFolder;
            }
        }
    });
}

/// "Extraction" tab: destination, folder rule, dates and what happens after extraction.
pub fn show_extraction(app: &mut App, ui: &mut egui::Ui) {
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        destination_picker(app, ui);
        ui.add_space(SECTION_GAP);

        let settings = &mut app.settings;
        ui.label("Create a new folder for extracted files:");
        ui.radio_value(&mut settings.folder_mode, FolderMode::Never, "Never");
        ui.radio_value(
            &mut settings.folder_mode,
            FolderMode::OnlyIfMultiple,
            "Only if there is more than one top-level item",
        );
        ui.radio_value(&mut settings.folder_mode, FolderMode::Always, "Always");
        ui.add_space(SECTION_GAP);

        // Without a created folder there is no folder whose date could be set.
        ui.add_enabled_ui(settings.folder_mode != FolderMode::Never, |ui| {
            ui.label("Modification date of the created folder:");
            ui.radio_value(&mut settings.folder_date, FolderDate::Current, "Current time and date");
            ui.radio_value(
                &mut settings.folder_date,
                FolderDate::Archive,
                "Modification date of the archive file",
            );
            ui.checkbox(
                &mut settings.change_date_of_items,
                "Also set the date of individual top-level items",
            );
        });
        ui.add_space(SECTION_GAP);

        ui.label("After successful extraction:");
        ui.checkbox(&mut settings.reveal_item, REVEAL_LABEL);
        ui.checkbox(&mut settings.trash_archive, TRASH_LABEL);
    });
}

/// "Advanced" tab on Windows: only a note, because libarchive already returns UTF-8 names there.
#[cfg(windows)]
pub fn show_advanced(_app: &mut App, ui: &mut egui::Ui) {
    ui.label("File names are decoded by Windows. A legacy character encoding cannot be chosen on this platform.");
}

/// "Advanced" tab: file name encoding and the threshold for automatic detection.
#[cfg(not(windows))]
pub fn show_advanced(app: &mut App, ui: &mut egui::Ui) {
    let settings = &mut app.settings;
    ui.label("Character encoding of file names:");
    let current = settings
        .filename_encoding
        .map_or("Detect Automatically", encoding::label);
    egui::ComboBox::from_id_salt("filename_encoding")
        .selected_text(current)
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut settings.filename_encoding, None, "Detect Automatically");
            for (id, name) in encoding::ENCODINGS {
                ui.selectable_value(&mut settings.filename_encoding, Some(id), name);
            }
        });
    ui.add_space(SECTION_GAP);

    ui.add_enabled_ui(settings.filename_encoding.is_none(), |ui| {
        ui.label("Automatic encoding detection");
        ui.horizontal(|ui| {
            ui.label("Threshold:");
            ui.add(egui::DragValue::new(&mut settings.detection_threshold).range(MIN_THRESHOLD..=MAX_THRESHOLD));
            ui.label("% confidence");
        });
        let hint = "If the confidence is below this, the app asks for the encoding instead of choosing one itself.";
        ui.label(RichText::new(hint).small().color(ui.visuals().weak_text_color()));
    });
}
