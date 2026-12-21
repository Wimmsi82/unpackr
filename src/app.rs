//! Window state: tabs, settings, job list and the screenshot taken for visual checks.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui;

use crate::encoding;
use crate::extract::ExtractRequest;
#[cfg(target_os = "macos")]
use crate::finder_open;
use crate::queue::Queue;
use crate::safety::ExpansionLimit;
use crate::settings::{DestinationMode, Settings};
use crate::{ui_settings, ui_tasks, Arguments};

// Frame number at which `--screenshot` captures; gives egui time to lay out and load fonts first.
const SCREENSHOT_FRAME: u32 = 120;

/// Window tabs. The last three are the settings.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Tasks,
    Formats,
    Extraction,
    Advanced,
}

/// Tab order and titles as shown in the tab bar.
const TABS: [(Tab, &str); 4] = [
    (Tab::Tasks, "Extract"),
    (Tab::Formats, "Formats"),
    (Tab::Extraction, "Extraction"),
    (Tab::Advanced, "Advanced"),
];

/// What the user typed into a job's prompt.
pub struct PromptInput {
    pub password: String,
    pub apply_to_all: bool,
    pub encoding: u32,
}

impl Default for PromptInput {
    /// Empty password, not applied to all, second entry of the encoding list as preselection.
    fn default() -> Self {
        PromptInput {
            password: String::new(),
            apply_to_all: false,
            encoding: encoding::ENCODINGS[1].0,
        }
    }
}

/// The application window.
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
    /// Builds the window and queues archives passed on the command line.
    /// In check mode the default settings apply and nothing is saved.
    pub fn new(context: &eframe::CreationContext, arguments: Arguments) -> App {
        #[cfg(target_os = "macos")]
        finder_open::set_waker(context.egui_ctx.clone());
        let settings = if arguments.screenshot.is_some() {
            Settings::default()
        } else {
            Settings::load()
        };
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

    /// Queues archives. The destination follows the setting; with "ask" a folder dialog appears.
    /// Does nothing if the dialog is cancelled.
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
            self.queue.add(ExtractRequest {
                archive,
                destination,
                settings: self.settings.clone(),
                expansion_limit: ExpansionLimit::default(),
            });
        }
        self.tab = Tab::Tasks;
    }

    /// Folder dialog starting in the last chosen folder. Returns `None` if cancelled; remembers the choice otherwise.
    pub fn ask_destination(&mut self) -> Option<PathBuf> {
        let mut dialog = rfd::FileDialog::new().set_title("Extract Archive");
        if let Some(last) = &self.settings.last_destination {
            dialog = dialog.set_directory(last);
        }
        let folder = dialog.pick_folder()?;
        self.settings.last_destination = Some(folder.clone());
        Some(folder)
    }

    /// File dialog for choosing archives to queue.
    pub fn pick_archives(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Choose Archives to Extract")
            .pick_files();
        self.add_archives(picked.unwrap_or_default());
    }

    /// Queues files dropped onto the window this frame.
    fn take_dropped_files(&mut self, context: &egui::Context) {
        let dropped: Vec<PathBuf> = context.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect()
        });
        self.add_archives(dropped);
    }

    /// Writes the settings to disk when they differ from the last saved state. Check mode never saves.
    fn save_settings_if_changed(&mut self) {
        if self.settings == self.saved_settings {
            return;
        }
        self.saved_settings = self.settings.clone();
        if self.screenshot.is_none() {
            self.settings.save();
        }
    }

    /// Check mode only: after `SCREENSHOT_FRAME` frames saves a screenshot to the given path, then closes the window.
    fn handle_screenshot(&mut self, context: &egui::Context) {
        let Some(path) = self.screenshot.clone() else {
            return;
        };
        // Without focus egui only repaints on demand, but the check needs a steady stream of frames.
        context.request_repaint();
        self.frames += 1;
        if self.frames >= SCREENSHOT_FRAME && !self.screenshot_requested {
            self.screenshot_requested = true;
            context.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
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
        // The screenshot arrives as a later event, not as the direct result of the command above.
        let [width, height] = image.size;
        let bytes: Vec<u8> = image.pixels.iter().flat_map(egui::Color32::to_array).collect();
        if let Some(directory) = path.parent() {
            let _ = std::fs::create_dir_all(directory);
        }
        #[allow(clippy::cast_possible_truncation)] // window dimensions are far below u32::MAX
        let (width, height) = (width as u32, height as u32);
        if let Err(error) = image::save_buffer(&path, &bytes, width, height, image::ColorType::Rgba8) {
            eprintln!("Screenshot to {} failed: {error}", path.display());
        }
        context.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

/// Draws the tab strip at the top of the window.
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
    /// One frame: collect queue updates and new files, draw the active tab, then save settings and handle check mode.
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        // egui redraws on input only; the queue's worker threads and Finder (see `finder_open`) wake it via
        // `request_repaint`, so polling here sees their results in the next frame.
        self.queue.poll();
        self.take_dropped_files(context);
        #[cfg(target_os = "macos")]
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
