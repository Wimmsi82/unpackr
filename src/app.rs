//! Zustand des Fensters: Reiter, Einstellungen, Auftragsliste und das Bildschirmfoto für die Prüfung.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui;

use crate::encoding;
use crate::extract::ExtractRequest;
use crate::queue::Queue;
use crate::settings::{DestinationMode, Settings};
use crate::{finder_open, ui_settings, ui_tasks, Arguments};

const SCREENSHOT_FRAME: u32 = 120;

/// Reiter des Fensters. Die drei hinteren sind die Einstellungen.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Tasks,
    Formats,
    Extraction,
    Advanced,
}

const TABS: [(Tab, &str); 4] = [
    (Tab::Tasks, "Extract"),
    (Tab::Formats, "Formats"),
    (Tab::Extraction, "Extraction"),
    (Tab::Advanced, "Advanced"),
];

/// Was der Nutzer in die Rückfrage eines Auftrags eingetippt hat.
pub struct PromptInput {
    pub password: String,
    pub apply_to_all: bool,
    pub encoding: u32,
}

impl Default for PromptInput {
    fn default() -> Self {
        PromptInput { password: String::new(), apply_to_all: false, encoding: encoding::ENCODINGS[1].0 }
    }
}

/// Das Programmfenster.
pub struct App {
    pub settings: Settings,
    saved_settings: Settings,
    pub queue: Queue,
    pub tab: Tab,
    pub inputs: HashMap<u64, PromptInput>,
    screenshot: Option<PathBuf>,
    frames: u32,
    screenshot_requested: bool,
}

impl App {
    /// Baut das Fenster auf und reiht übergebene Archive ein.
    /// Im Prüfmodus gelten die Standardwerte, und nichts wird gespeichert.
    pub fn new(context: &eframe::CreationContext, arguments: Arguments) -> App {
        finder_open::set_waker(context.egui_ctx.clone());
        let settings = if arguments.screenshot.is_some() { Settings::default() } else { Settings::load() };
        let mut app = App {
            saved_settings: settings.clone(),
            settings,
            queue: Queue::new(context.egui_ctx.clone()),
            tab: Tab::Tasks,
            inputs: HashMap::new(),
            screenshot: arguments.screenshot,
            frames: 0,
            screenshot_requested: false,
        };
        app.add_archives(arguments.archives);
        app
    }

    /// Reiht Archive ein. Der Zielordner folgt der Einstellung, bei "fragen" erscheint ein Ordner-Dialog.
    pub fn add_archives(&mut self, archives: Vec<PathBuf>) {
        if archives.is_empty() {
            return;
        }
        let chosen = match self.settings.destination_mode {
            DestinationMode::AskEveryTime => match self.ask_destination() {
                Some(folder) => Some(folder),
                None => return,
            },
            DestinationMode::FixedFolder => Some(self.settings.destination_path.clone()),
            DestinationMode::SameFolder => None,
        };
        for archive in archives {
            let beside_archive = || archive.parent().unwrap_or(Path::new(".")).to_path_buf();
            let destination = chosen.clone().unwrap_or_else(beside_archive);
            self.queue.add(ExtractRequest { archive, destination, settings: self.settings.clone() });
        }
        self.tab = Tab::Tasks;
    }

    /// Ordner-Dialog, der im zuletzt gewählten Ordner startet.
    pub fn ask_destination(&mut self) -> Option<PathBuf> {
        let mut dialog = rfd::FileDialog::new().set_title("Extract Archive");
        if let Some(last) = &self.settings.last_destination {
            dialog = dialog.set_directory(last);
        }
        let folder = dialog.pick_folder()?;
        self.settings.last_destination = Some(folder.clone());
        Some(folder)
    }

    /// Datei-Dialog zum Auswählen von Archiven.
    pub fn pick_archives(&mut self) {
        let picked = rfd::FileDialog::new().set_title("Choose Archives to Extract").pick_files();
        self.add_archives(picked.unwrap_or_default());
    }

    fn take_dropped_files(&mut self, context: &egui::Context) {
        let dropped: Vec<PathBuf> =
            context.input(|input| input.raw.dropped_files.iter().filter_map(|file| file.path.clone()).collect());
        self.add_archives(dropped);
    }

    fn save_settings_if_changed(&mut self) {
        if self.settings == self.saved_settings {
            return;
        }
        self.saved_settings = self.settings.clone();
        if self.screenshot.is_none() {
            self.settings.save();
        }
    }

    fn handle_screenshot(&mut self, context: &egui::Context) {
        let Some(path) = self.screenshot.clone() else {
            return;
        };
        // Ohne Fokus zeichnet egui nur bei Bedarf. Die Prüfung braucht aber laufend neue Bilder.
        context.request_repaint();
        self.frames += 1;
        if self.frames >= SCREENSHOT_FRAME && !self.screenshot_requested {
            self.screenshot_requested = true;
            context.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
        let image = context.input(|input| {
            input.raw.events.iter().find_map(|event| match event {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        let Some(image) = image else {
            return;
        };
        let [width, height] = image.size;
        let bytes: Vec<u8> = image.pixels.iter().flat_map(|color| color.to_array()).collect();
        if let Some(directory) = path.parent() {
            let _ = std::fs::create_dir_all(directory);
        }
        if let Err(error) = image::save_buffer(&path, &bytes, width as u32, height as u32, image::ColorType::Rgba8) {
            eprintln!("Screenshot to {} failed: {error}", path.display());
        }
        context.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

fn tab_bar(app: &mut App, context: &egui::Context) {
    egui::TopBottomPanel::top("tabs").show(context, |ui| {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            for (tab, title) in TABS {
                ui.selectable_value(&mut app.tab, tab, title);
            }
        });
        ui.add_space(4.0);
    });
}

impl eframe::App for App {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.queue.poll();
        self.take_dropped_files(context);
        self.add_archives(finder_open::take_pending());
        tab_bar(self, context);
        if self.tab == Tab::Tasks {
            ui_tasks::bottom_bar(self, context);
        }
        egui::CentralPanel::default().show(context, |ui| match self.tab {
            Tab::Tasks => ui_tasks::show(self, ui),
            Tab::Formats => ui_settings::show_formats(ui),
            Tab::Extraction => ui_settings::show_extraction(self, ui),
            Tab::Advanced => ui_settings::show_advanced(self, ui),
        });
        self.save_settings_if_changed();
        self.handle_screenshot(context);
    }
}
