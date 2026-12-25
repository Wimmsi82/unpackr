//! Unpackr: extracts archives of many formats.
//! Started with `--screenshot <file.png>` it saves a screenshot after 120 frames and exits.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod encoding;
mod extract;
#[cfg(target_os = "macos")]
mod finder_open;
mod formats;
mod libarchive;
mod placement;
mod platform;
mod queue;
mod safe_paths;
mod safety;
mod settings;
#[cfg(test)]
mod test_support;
#[cfg(all(test, unix))]
mod tests;
#[cfg(test)]
mod tests_lost_files;
#[cfg(all(test, windows))]
mod tests_windows;
mod ui_settings;
mod ui_tasks;
mod unpacker;
#[cfg(any(windows, test))]
mod win_names;

use std::path::PathBuf;

use eframe::egui;

/// Window title, also used as the eframe app id.
const WINDOW_TITLE: &str = "Unpackr";
// Initial window size and the minimum below which the task list becomes unreadable.
const WINDOW_SIZE: [f32; 2] = [600.0, 411.0];
const MIN_WINDOW_SIZE: [f32; 2] = [460.0, 292.0];

/// What was given on the command line.
pub struct Arguments {
    /// Target file for `--screenshot`; enables check mode.
    pub screenshot: Option<PathBuf>,
    /// Every other argument, treated as an archive to extract.
    pub archives: Vec<PathBuf>,
}

/// Splits the command line into the `--screenshot` target and archive paths. A trailing `--screenshot` without value is ignored.
fn parse_arguments() -> Arguments {
    let mut arguments = Arguments {
        screenshot: None,
        archives: Vec::new(),
    };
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

/// Opens the window. Files passed in are queued immediately.
/// With `--screenshot` the window takes no focus, so a check does not disturb work on the Mac.
fn main() -> eframe::Result {
    platform::use_utf8_locale();
    // Must be registered before the event loop starts, because macOS delivers Finder files during launch.
    #[cfg(target_os = "macos")]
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
    // Only the macOS branch below mutates the options.
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    #[cfg(target_os = "macos")]
    if checking {
        options.event_loop_builder = Some(Box::new(|builder| {
            use winit::platform::macos::EventLoopBuilderExtMacOS;
            builder.with_activate_ignoring_other_apps(false);
        }));
    }
    eframe::run_native(
        WINDOW_TITLE,
        options,
        Box::new(move |context| Ok(Box::new(app::App::new(context, arguments)))),
    )
}
