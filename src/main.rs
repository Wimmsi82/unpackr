//! Unpackr: entpackt Archive vieler Formate.
//! Start mit `--screenshot <datei.png>` speichert nach 120 Bildern ein Bildschirmfoto und beendet.

mod app;
mod encoding;
mod extract;
mod finder_open;
mod formats;
mod libarchive;
mod placement;
mod queue;
mod safe_paths;
mod settings;
#[cfg(test)]
mod tests;
mod ui_settings;
mod ui_tasks;
mod unpacker;

use std::path::PathBuf;

use eframe::egui;

const WINDOW_TITLE: &str = "Unpackr";
// Startgröße des Fensters und Mindestgröße, unter der die Aufgabenliste nicht mehr lesbar ist.
const WINDOW_SIZE: [f32; 2] = [600.0, 411.0];
const MIN_WINDOW_SIZE: [f32; 2] = [460.0, 292.0];

/// Was auf der Kommandozeile stand.
pub struct Arguments {
    pub screenshot: Option<PathBuf>,
    pub archives: Vec<PathBuf>,
}

fn parse_arguments() -> Arguments {
    let mut arguments = Arguments { screenshot: None, archives: Vec::new() };
    let mut values = std::env::args_os().skip(1);
    while let Some(value) = values.next() {
        if value == "--screenshot" {
            arguments.screenshot = values.next().map(PathBuf::from);
        } else {
            arguments.archives.push(PathBuf::from(value));
        }
    }
    arguments
}

/// Öffnet das Fenster. Übergebene Dateien werden sofort eingereiht.
/// Mit `--screenshot` nimmt das Fenster keinen Fokus, damit eine Prüfung die Arbeit am Mac nicht stört.
fn main() -> eframe::Result {
    libarchive::use_utf8_locale();
    finder_open::install();
    let arguments = parse_arguments();
    let checking = arguments.screenshot.is_some();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(WINDOW_TITLE)
        .with_inner_size(WINDOW_SIZE)
        .with_min_inner_size(MIN_WINDOW_SIZE);
    if checking {
        viewport = viewport.with_active(false);
    }
    let mut options = eframe::NativeOptions { viewport, ..Default::default() };
    #[cfg(target_os = "macos")]
    if checking {
        options.event_loop_builder = Some(Box::new(|builder| {
            use winit::platform::macos::EventLoopBuilderExtMacOS;
            builder.with_activate_ignoring_other_apps(false);
        }));
    }
    eframe::run_native(WINDOW_TITLE, options, Box::new(move |context| Ok(Box::new(app::App::new(context, arguments)))))
}
