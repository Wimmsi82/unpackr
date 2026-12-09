//! Reiter "Entpacken": Ablagefläche, Auftragsliste mit Fortschritt und die Rückfragen eines Auftrags.

use std::path::PathBuf;

use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, RichText, Sense, Stroke, StrokeKind};

use crate::app::{App, PromptInput};
use crate::encoding;
use crate::placement;
use crate::queue::{Answer, Job, JobState, Prompt};

const ICON_SIZE: f32 = 38.0;
const PROGRESS_HEIGHT: f32 = 6.0;
const PASSWORD_FIELD_WIDTH: f32 = 220.0;
const ZONE_RADIUS: f32 = 10.0;
const ZONE_LINE_WIDTH: f32 = 1.5;
const BOX_GAP_WIDTH: f32 = 3.0;
const ICON_RADIUS: f32 = 6.0;
const ACCENT: Color32 = Color32::from_rgb(0xE8, 0xA3, 0x17);

/// Was ein Klick in der Liste auslöst. Die Wirkung folgt nach dem Zeichnen, weil die Liste dabei geliehen ist.
enum Action {
    Cancel(u64),
    Remove(u64),
    Reveal(PathBuf),
    Answer(u64, Answer),
    PickDestination(u64),
}

fn file_name(job: &Job) -> String {
    job.archive.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Fußleiste mit Dateiauswahl und Aufräumen.
pub fn bottom_bar(app: &mut App, context: &egui::Context) {
    egui::TopBottomPanel::bottom("task_actions").show(context, |ui| {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Choose Archives …").clicked() {
                app.pick_archives();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let any_finished = app.queue.jobs.iter().any(|job| !job.is_active());
                if ui.add_enabled(any_finished, egui::Button::new("Remove Finished")).clicked() {
                    app.queue.remove_finished();
                }
            });
        });
        ui.add_space(4.0);
    });
}

/// Zeichnet die Ablagefläche oder die Auftragsliste.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    if app.queue.jobs.is_empty() {
        drop_zone(ui);
        return;
    }
    let mut actions = Vec::new();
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

fn apply(app: &mut App, action: Action) {
    match action {
        Action::Cancel(id) => app.queue.cancel(id),
        Action::Remove(id) => {
            app.queue.remove(id);
            app.inputs.remove(&id);
        }
        Action::Reveal(path) => placement::reveal_in_finder(&path),
        Action::Answer(id, answer) => app.queue.answer(id, answer),
        Action::PickDestination(id) => {
            if let Some(folder) = app.ask_destination() {
                app.queue.answer(id, Answer::Destination(folder));
            }
        }
    }
}

fn drop_zone(ui: &mut egui::Ui) {
    let area = ui.available_rect_before_wrap().shrink(12.0);
    let weak = ui.visuals().weak_text_color();
    ui.painter().rect_stroke(area, ZONE_RADIUS, Stroke::new(ZONE_LINE_WIDTH, weak), StrokeKind::Inside);
    let center = area.center();
    let box_rect = egui::Rect::from_center_size(center - egui::vec2(0.0, 34.0), egui::vec2(56.0, 44.0));
    ui.painter().rect_filled(box_rect, ICON_RADIUS, ACCENT);
    ui.painter().line_segment([box_rect.center_top(), box_rect.center_bottom()], Stroke::new(BOX_GAP_WIDTH, ui.visuals().panel_fill));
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

fn icon(ui: &mut egui::Ui, job: &Job) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ICON_SIZE, ICON_SIZE), Sense::hover());
    ui.painter().rect_filled(rect, ICON_RADIUS, ACCENT);
    let extension = job.archive.extension().unwrap_or_default().to_string_lossy().to_uppercase();
    let short: String = extension.chars().take(4).collect();
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, short, FontId::proportional(11.0), Color32::WHITE);
}

fn job_row(ui: &mut egui::Ui, job: &Job, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        icon(ui, job);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            row_buttons(ui, job, actions);
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.add(egui::Label::new(RichText::new(file_name(job)).strong()).truncate());
                status_line(ui, job);
                if matches!(job.state, JobState::Running) {
                    ui.add(egui::ProgressBar::new(job.fraction).desired_height(PROGRESS_HEIGHT));
                }
            });
        });
    });
}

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
        if ui.button("Show in Finder").clicked() {
            actions.push(Action::Reveal(path.clone()));
        }
    }
}

fn status_line(ui: &mut egui::Ui, job: &Job) {
    let weak = ui.visuals().weak_text_color();
    let error = ui.visuals().error_fg_color;
    let (text, color) = match &job.state {
        JobState::Waiting => ("Waiting …".to_string(), weak),
        JobState::Running if job.current_item.is_empty() => ("Preparing to extract …".to_string(), weak),
        JobState::Running => (format!("Extracting: {}", job.current_item), weak),
        JobState::Done { path, had_errors: false } => (format!("Extracted to {}", path.display()), weak),
        JobState::Done { path, had_errors: true } => (format!("Extracted with errors to {}", path.display()), error),
        JobState::Failed(message) => (message.clone(), error),
        JobState::Cancelled => ("Cancelled".to_string(), weak),
    };
    let label = egui::Label::new(RichText::new(text).small().color(color));
    // Fehlertexte müssen ganz lesbar sein, Pfade dürfen abgeschnitten werden.
    if matches!(job.state, JobState::Failed(_)) {
        ui.add(label.wrap());
    } else {
        ui.add(label.truncate());
    }
}

fn prompt_area(ui: &mut egui::Ui, job: &Job, prompt: &Prompt, input: &mut PromptInput, actions: &mut Vec<Action>) {
    match prompt {
        Prompt::Password { wrong } => password_prompt(ui, job, *wrong, input, actions),
        Prompt::Encoding { sample } => encoding_prompt(ui, job, sample, input, actions),
        Prompt::EntryError { message } => error_prompt(ui, job, message, actions),
        Prompt::NotWritable => not_writable_prompt(ui, job, actions),
    }
}

fn stop_button(ui: &mut egui::Ui, job: &Job, actions: &mut Vec<Action>) {
    if ui.button("Stop").clicked() {
        actions.push(Action::Answer(job.id, Answer::Stop));
    }
}

fn password_prompt(ui: &mut egui::Ui, job: &Job, wrong: bool, input: &mut PromptInput, actions: &mut Vec<Action>) {
    ui.label(format!("Enter the password for “{}”.", file_name(job)));
    if wrong {
        ui.colored_label(ui.visuals().error_fg_color, "The password you entered is incorrect.");
    }
    let field = egui::TextEdit::singleline(&mut input.password).password(true).desired_width(PASSWORD_FIELD_WIDTH);
    let response = ui.add(field);
    let confirmed = response.lost_focus() && ui.input(|state| state.key_pressed(egui::Key::Enter));
    ui.checkbox(&mut input.apply_to_all, "Apply to All Archives");
    ui.horizontal(|ui| {
        stop_button(ui, job, actions);
        if ui.button("Continue").clicked() || confirmed {
            let text = std::mem::take(&mut input.password);
            actions.push(Action::Answer(job.id, Answer::Password { text, apply_to_all: input.apply_to_all }));
        }
    });
}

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

fn not_writable_prompt(ui: &mut egui::Ui, job: &Job, actions: &mut Vec<Action>) {
    ui.label("This folder is not writable. The archive cannot be extracted here.");
    ui.horizontal(|ui| {
        stop_button(ui, job, actions);
        if ui.button("Extract to Desktop").clicked() {
            actions.push(Action::Answer(job.id, Answer::Destination(placement::desktop_dir())));
        }
        if ui.button("Other Folder …").clicked() {
            actions.push(Action::PickDestination(job.id));
        }
    });
}
