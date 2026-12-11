//! "Extract" tab: drop zone, job list with progress and the prompts of a job.

use std::path::PathBuf;

use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, RichText, Sense, Stroke, StrokeKind};

use crate::app::{App, PromptInput};
use crate::encoding;
use crate::platform;
use crate::queue::{Answer, Job, JobState, Prompt};
use crate::safety::{human_size, ExpansionCause};
use crate::ui_settings::REVEAL_BUTTON_LABEL;

/// Edge length of the archive icon in a job row.
const ICON_SIZE: f32 = 38.0;
/// Height of a job's progress bar.
const PROGRESS_HEIGHT: f32 = 6.0;
/// Width of the password input in the password prompt.
const PASSWORD_FIELD_WIDTH: f32 = 220.0;
/// Corner radius of the dashed-looking drop zone frame.
const ZONE_RADIUS: f32 = 10.0;
/// Line width of the drop zone frame.
const ZONE_LINE_WIDTH: f32 = 1.5;
/// Width of the seam line drawn across the box icon.
const BOX_GAP_WIDTH: f32 = 3.0;
/// Corner radius of the box and archive icons.
const ICON_RADIUS: f32 = 6.0;
/// Brand color of the icons.
const ACCENT: Color32 = Color32::from_rgb(0xE8, 0xA3, 0x17);

/// What a click in the list triggers. It takes effect after drawing, because the list is borrowed while drawing.
/// This is how the UI talks to the background queue: widgets only record an action, `apply` forwards it to `Queue`.
enum Action {
    /// Cancel the running or waiting job with this id.
    Cancel(u64),
    /// Remove the finished job with this id from the list.
    Remove(u64),
    /// Show the extraction result in the system file manager (Finder or Explorer).
    Reveal(PathBuf),
    /// Answer the open prompt of the job with this id.
    Answer(u64, Answer),
    /// Ask for a new destination folder, then answer the job's prompt with it.
    PickDestination(u64),
}

/// File name of the job's archive, empty if the path has none.
fn file_name(job: &Job) -> String {
    job.archive
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Bottom bar with the file picker and "Remove Finished".
pub fn bottom_bar(app: &mut App, context: &egui::Context) {
    egui::TopBottomPanel::bottom("task_actions").show(context, |ui| {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Choose Archives …").clicked() {
                app.pick_archives();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let any_finished = app.queue.jobs.iter().any(|job| !job.is_active());
                if ui
                    .add_enabled(any_finished, egui::Button::new("Remove Finished"))
                    .clicked()
                {
                    app.queue.remove_finished();
                }
            });
        });
        ui.add_space(4.0);
    });
}

/// Draws the drop zone when the list is empty, otherwise the job list. Collected actions run after drawing.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    if app.queue.jobs.is_empty() {
        drop_zone(ui);
        return;
    }
    let mut actions = Vec::new();
    // Per-job input state (typed password, chosen encoding) lives in `app.inputs`, because egui redraws
    // from scratch every frame and would otherwise lose it.
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        for job in &app.queue.jobs {
            let input = app.inputs.entry(job.id).or_default();
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                job_row(ui, job, &mut actions);
                if let Some(prompt) = &job.prompt {
                    ui.separator();
                    prompt_area(ui, job, prompt, input, &mut actions);
                }
            });
        }
    });
    for action in actions {
        apply(app, action);
    }
}

/// Runs one recorded action against the queue. Dropping the job also drops its prompt input.
fn apply(app: &mut App, action: Action) {
    match action {
        Action::Cancel(id) => app.queue.cancel(id),
        Action::Remove(id) => {
            app.queue.remove(id);
            app.inputs.remove(&id);
        }
        Action::Reveal(path) => platform::reveal(&path),
        Action::Answer(id, answer) => app.queue.answer(id, answer),
        Action::PickDestination(id) => {
            if let Some(folder) = app.ask_destination() {
                app.queue.answer(id, Answer::Destination(folder));
            }
        }
    }
}

/// Empty-state hint: frame, box icon and caption. The drop itself is handled in `App::take_dropped_files`.
fn drop_zone(ui: &mut egui::Ui) {
    let area = ui.available_rect_before_wrap().shrink(12.0);
    let weak = ui.visuals().weak_text_color();
    ui.painter().rect_stroke(
        area,
        ZONE_RADIUS,
        Stroke::new(ZONE_LINE_WIDTH, weak),
        StrokeKind::Inside,
    );
    let center = area.center();
    let box_rect = egui::Rect::from_center_size(center - egui::vec2(0.0, 34.0), egui::vec2(56.0, 44.0));
    ui.painter().rect_filled(box_rect, ICON_RADIUS, ACCENT);
    ui.painter().line_segment(
        [box_rect.center_top(), box_rect.center_bottom()],
        Stroke::new(BOX_GAP_WIDTH, ui.visuals().panel_fill),
    );
    let text_color = ui.visuals().text_color();
    ui.painter().text(
        center + egui::vec2(0.0, 14.0),
        Align2::CENTER_CENTER,
        "Drop Archives Here",
        FontId::proportional(17.0),
        text_color,
    );
    ui.painter().text(
        center + egui::vec2(0.0, 38.0),
        Align2::CENTER_CENTER,
        "ZIP, RAR, 7z, TAR, GZ, BZ2, XZ, CAB, ISO and more",
        FontId::proportional(12.0),
        weak,
    );
    ui.allocate_rect(area, Sense::hover());
}

/// Square icon with the archive's extension (at most four characters).
fn icon(ui: &mut egui::Ui, job: &Job) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ICON_SIZE, ICON_SIZE), Sense::hover());
    ui.painter().rect_filled(rect, ICON_RADIUS, ACCENT);
    let extension = job
        .archive
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_uppercase();
    let short: String = extension.chars().take(4).collect();
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        short,
        FontId::proportional(11.0),
        Color32::WHITE,
    );
}

/// One job: icon, name, status line, progress bar while running, and the buttons on the right.
fn job_row(ui: &mut egui::Ui, job: &Job, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        icon(ui, job);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            row_buttons(ui, job, actions);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.add(egui::Label::new(RichText::new(file_name(job)).strong()).truncate());
                status_line(ui, job);
                report_line(ui, job);
                if matches!(job.state, JobState::Running) {
                    ui.add(egui::ProgressBar::new(job.fraction).desired_height(PROGRESS_HEIGHT));
                }
            });
        });
    });
}

/// Buttons on the right of a row: "Cancel" while active, otherwise remove and, on success, the button that shows the result (`REVEAL_BUTTON_LABEL`).
fn row_buttons(ui: &mut egui::Ui, job: &Job, actions: &mut Vec<Action>) {
    if job.is_active() {
        if ui.button("Cancel").clicked() {
            actions.push(Action::Cancel(job.id));
        }
        return;
    }
    if ui.button("✕").on_hover_text("Remove from List").clicked() {
        actions.push(Action::Remove(job.id));
    }
    if let JobState::Done { path, .. } = &job.state {
        if ui.button(REVEAL_BUTTON_LABEL).clicked() {
            actions.push(Action::Reveal(path.clone()));
        }
    }
}

/// One-line status text; errors in the error color and wrapped, everything else greyed and truncated.
fn status_line(ui: &mut egui::Ui, job: &Job) {
    let weak = ui.visuals().weak_text_color();
    let error = ui.visuals().error_fg_color;
    let (text, color) = match &job.state {
        JobState::Waiting => ("Waiting …".to_string(), weak),
        JobState::Running if job.current_item.is_empty() => ("Preparing to extract …".to_string(), weak),
        JobState::Running => (format!("Extracting: {}", job.current_item), weak),
        JobState::Done {
            path,
            had_errors: false,
        } => (format!("Extracted to {}", path.display()), weak),
        JobState::Done { path, had_errors: true } => (format!("Extracted with errors to {}", path.display()), error),
        JobState::Failed(message) => (message.clone(), error),
        JobState::Cancelled => ("Cancelled".to_string(), weak),
    };
    let label = egui::Label::new(RichText::new(text).small().color(color));
    // Error texts must stay fully readable, paths may be truncated.
    if matches!(job.state, JobState::Failed(_)) {
        ui.add(label.wrap());
    } else {
        ui.add(label.truncate());
    }
}

/// Second small line of a finished job: what the archive tried to do. Warning color if anything was caught.
fn report_line(ui: &mut egui::Ui, job: &Job) {
    let (JobState::Done { .. }, Some(report)) = (&job.state, &job.report) else {
        return;
    };
    let color = if report.findings() == 0 {
        ui.visuals().weak_text_color()
    } else {
        ui.visuals().warn_fg_color
    };
    // Wrapped, not truncated: a warning that is cut off in the middle is worse than a taller row.
    ui.add(egui::Label::new(RichText::new(report.summary()).small().color(color)).wrap());
}

/// Dispatches to the prompt widget that matches the job's open question.
fn prompt_area(ui: &mut egui::Ui, job: &Job, prompt: &Prompt, input: &mut PromptInput, actions: &mut Vec<Action>) {
    match prompt {
        Prompt::Password { wrong } => password_prompt(ui, job, *wrong, input, actions),
        Prompt::Encoding { sample } => encoding_prompt(ui, job, sample, input, actions),
        Prompt::EntryError { message } => error_prompt(ui, job, message, actions),
        Prompt::NotWritable => not_writable_prompt(ui, job, actions),
        Prompt::LargeExpansion { .. } => expansion_prompt(ui, job, prompt, actions),
    }
}

/// "Stop" button shared by all prompts.
fn stop_button(ui: &mut egui::Ui, job: &Job, actions: &mut Vec<Action>) {
    if ui.button("Stop").clicked() {
        actions.push(Action::Answer(job.id, Answer::Stop));
    }
}

/// Password prompt. Enter in the field confirms like "Continue"; the typed text is taken out of the input state on submit.
fn password_prompt(ui: &mut egui::Ui, job: &Job, wrong: bool, input: &mut PromptInput, actions: &mut Vec<Action>) {
    ui.label(format!("Enter the password for “{}”.", file_name(job)));
    if wrong {
        ui.colored_label(ui.visuals().error_fg_color, "The password you entered is incorrect.");
    }
    let field = egui::TextEdit::singleline(&mut input.password)
        .password(true)
        .desired_width(PASSWORD_FIELD_WIDTH);
    let response = ui.add(field);
    // egui reports Enter in a single-line field as losing focus, so check the key in the same frame.
    let confirmed = response.lost_focus() && ui.input(|state| state.key_pressed(egui::Key::Enter));
    ui.checkbox(&mut input.apply_to_all, "Apply to All Archives");
    ui.horizontal(|ui| {
        stop_button(ui, job, actions);
        if ui.button("Continue").clicked() || confirmed {
            let text = std::mem::take(&mut input.password);
            actions.push(Action::Answer(
                job.id,
                Answer::Password {
                    text,
                    apply_to_all: input.apply_to_all,
                },
            ));
        }
    });
}

/// Encoding prompt with a live preview of the file name sample decoded in the chosen encoding.
fn encoding_prompt(ui: &mut egui::Ui, job: &Job, sample: &[u8], input: &mut PromptInput, actions: &mut Vec<Action>) {
    ui.label("Choose the character encoding of the file names in this archive.");
    egui::ComboBox::from_id_salt(("prompt_encoding", job.id))
        .selected_text(encoding::label(input.encoding))
        .show_ui(ui, |ui| {
            for (id, name) in encoding::ENCODINGS {
                ui.selectable_value(&mut input.encoding, id, name);
            }
        });
    let preview = encoding::decode(sample, input.encoding).unwrap_or_else(|| "(unreadable)".to_string());
    ui.label(format!("Result: {preview}"));
    ui.horizontal(|ui| {
        stop_button(ui, job, actions);
        if ui.button("Continue").clicked() {
            actions.push(Action::Answer(job.id, Answer::Encoding(input.encoding)));
        }
    });
}

/// Prompt for a single failed entry: stop, continue, or continue for all later errors.
fn error_prompt(ui: &mut egui::Ui, job: &Job, message: &str, actions: &mut Vec<Action>) {
    ui.add(egui::Label::new(message).wrap());
    ui.horizontal(|ui| {
        stop_button(ui, job, actions);
        if ui.button("Continue").clicked() {
            actions.push(Action::Answer(job.id, Answer::Continue { apply_to_all: false }));
        }
        if ui.button("Continue for All").clicked() {
            actions.push(Action::Answer(job.id, Answer::Continue { apply_to_all: true }));
        }
    });
}

/// Prompt for a destination without write permission: stop, use the Desktop, or pick another folder.
fn not_writable_prompt(ui: &mut egui::Ui, job: &Job, actions: &mut Vec<Action>) {
    ui.label("This folder is not writable. The archive cannot be extracted here.");
    ui.horizontal(|ui| {
        stop_button(ui, job, actions);
        if ui.button("Extract to Desktop").clicked() {
            actions.push(Action::Answer(job.id, Answer::Destination(platform::desktop_dir())));
        }
        if ui.button("Other Folder …").clicked() {
            actions.push(Action::PickDestination(job.id));
        }
    });
}

/// Prompt for a suspected archive bomb (huge output or a huge number of entries): stop or continue.
fn expansion_prompt(ui: &mut egui::Ui, job: &Job, prompt: &Prompt, actions: &mut Vec<Action>) {
    let grown = match *prompt {
        Prompt::LargeExpansion {
            cause: ExpansionCause::Entries,
            entries,
            ..
        } => format!("holds over {entries} items"),
        Prompt::LargeExpansion { written, archive, .. } => {
            format!(
                "has unpacked to {} from a {} archive",
                human_size(written),
                human_size(archive)
            )
        }
        _ => return,
    };
    let text = format!(
        "“{}” {grown} and is still growing. This can be an archive bomb.",
        file_name(job)
    );
    ui.add(egui::Label::new(text).wrap());
    ui.horizontal(|ui| {
        stop_button(ui, job, actions);
        if ui.button("Continue").clicked() {
            actions.push(Action::Answer(job.id, Answer::Continue { apply_to_all: false }));
        }
    });
}
