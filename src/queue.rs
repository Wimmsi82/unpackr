//! Warteschlange: ein Arbeits-Thread entpackt die Aufträge nacheinander.
//! Fortschritt und Rückfragen laufen über Kanäle zum Fenster, Antworten zurück zum Arbeits-Thread.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::extract::{self, ExtractError, ExtractRequest, Outcome};

// Häufigere Meldungen bringen dem Auge nichts und kosten bei Archiven mit vielen kleinen Dateien Zeit.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);
// So oft prüft eine wartende Rückfrage, ob der Nutzer den Auftrag inzwischen abgebrochen hat.
const ANSWER_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Zustand eines Auftrags in der Liste.
pub enum JobState {
    Waiting,
    Running,
    Done { path: PathBuf, had_errors: bool },
    Failed(String),
    Cancelled,
}

/// Rückfrage an den Nutzer, während ein Auftrag läuft.
pub enum Prompt {
    Password { wrong: bool },
    Encoding { sample: Vec<u8> },
    EntryError { message: String },
    NotWritable,
}

/// Antwort des Nutzers auf eine Rückfrage.
pub enum Answer {
    Password { text: String, apply_to_all: bool },
    Encoding(u32),
    Continue { apply_to_all: bool },
    Destination(PathBuf),
    Stop,
}

enum Event {
    Started(u64),
    Progress(u64, f32, String),
    Prompt(u64, Prompt),
    Destination(u64, PathBuf),
    Finished(u64, Result<Outcome, ExtractError>),
}

/// Ein Auftrag, wie ihn das Fenster zeigt.
pub struct Job {
    pub id: u64,
    pub archive: PathBuf,
    pub destination: PathBuf,
    pub state: JobState,
    pub fraction: f32,
    pub current_item: String,
    pub prompt: Option<Prompt>,
    cancel: Arc<AtomicBool>,
    answers: Sender<Answer>,
}

impl Job {
    /// Wahr, solange der Auftrag wartet oder läuft.
    pub fn is_active(&self) -> bool {
        matches!(self.state, JobState::Waiting | JobState::Running)
    }
}

/// Verbindung eines laufenden Auftrags zum Fenster.
pub struct JobLink {
    id: u64,
    events: Sender<Event>,
    answers: Receiver<Answer>,
    cancel: Arc<AtomicBool>,
    remembered_password: Arc<Mutex<Option<String>>>,
    repaint: eframe::egui::Context,
    last_progress: Cell<Instant>,
}

impl JobLink {
    /// Wahr, wenn der Nutzer den Auftrag abgebrochen hat.
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Meldet Fortschritt (0 bis 1) und den Namen des aktuellen Objekts, gedrosselt.
    pub fn report(&self, fraction: f32, item: &str) {
        if self.last_progress.get().elapsed() < PROGRESS_INTERVAL {
            return;
        }
        self.last_progress.set(Instant::now());
        self.send(Event::Progress(self.id, fraction.clamp(0.0, 1.0), item.to_string()));
    }

    /// Stellt dem Nutzer eine Rückfrage und wartet auf die Antwort. Ein Abbruch zählt als `Stop`.
    pub fn ask(&self, prompt: Prompt) -> Answer {
        self.send(Event::Prompt(self.id, prompt));
        loop {
            match self.answers.recv_timeout(ANSWER_POLL_INTERVAL) {
                Ok(answer) => return answer,
                Err(RecvTimeoutError::Timeout) if !self.cancelled() => continue,
                Err(_) => return Answer::Stop,
            }
        }
    }

    /// Das mit "für alle anwenden" gemerkte Passwort.
    pub fn remembered_password(&self) -> Option<String> {
        self.remembered_password.lock().ok().and_then(|guard| guard.clone())
    }

    /// Merkt ein Passwort für alle weiteren Archive dieser Sitzung.
    pub fn remember_password(&self, text: String) {
        if let Ok(mut guard) = self.remembered_password.lock() {
            *guard = Some(text);
        }
    }

    /// Teilt dem Fenster mit, dass der Auftrag in einen anderen Ordner entpackt.
    pub fn destination_changed(&self, destination: &Path) {
        self.send(Event::Destination(self.id, destination.to_path_buf()));
    }

    fn send(&self, event: Event) {
        // Ist das Fenster schon zu, gibt es keinen Empfänger mehr. Der Auftrag läuft dann still zu Ende.
        let _ = self.events.send(event);
        self.repaint.request_repaint();
    }
}

/// Die Auftragsliste samt Arbeits-Thread.
pub struct Queue {
    pub jobs: Vec<Job>,
    next_id: u64,
    work: Sender<(ExtractRequest, JobLink)>,
    events: Receiver<Event>,
    event_sender: Sender<Event>,
    remembered_password: Arc<Mutex<Option<String>>>,
    repaint: eframe::egui::Context,
}

impl Queue {
    /// Startet den Arbeits-Thread. `repaint` weckt das Fenster, sobald es Neues gibt.
    pub fn new(repaint: eframe::egui::Context) -> Queue {
        let (work, work_receiver) = mpsc::channel::<(ExtractRequest, JobLink)>();
        let (event_sender, events) = mpsc::channel();
        std::thread::spawn(move || {
            for (request, link) in work_receiver {
                link.send(Event::Started(link.id));
                let result = extract::run(&request, &link);
                link.send(Event::Finished(link.id, result));
            }
        });
        Queue { jobs: Vec::new(), next_id: 1, work, events, event_sender, remembered_password: Arc::default(), repaint }
    }

    /// Reiht ein Archiv ein.
    pub fn add(&mut self, request: ExtractRequest) {
        let id = self.next_id;
        self.next_id += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        let (answers, answer_receiver) = mpsc::channel();
        let link = JobLink {
            id,
            events: self.event_sender.clone(),
            answers: answer_receiver,
            cancel: cancel.clone(),
            remembered_password: self.remembered_password.clone(),
            repaint: self.repaint.clone(),
            last_progress: Cell::new(Instant::now()),
        };
        self.jobs.push(Job {
            id,
            archive: request.archive.clone(),
            destination: request.destination.clone(),
            state: JobState::Waiting,
            fraction: 0.0,
            current_item: String::new(),
            prompt: None,
            cancel,
            answers,
        });
        if self.work.send((request, link)).is_err() {
            eprintln!("Worker thread has stopped, job {id} cannot start");
        }
    }

    /// Übernimmt alle Meldungen des Arbeits-Threads in die Auftragsliste.
    pub fn poll(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            let (Event::Started(id)
            | Event::Progress(id, ..)
            | Event::Prompt(id, _)
            | Event::Destination(id, _)
            | Event::Finished(id, _)) = &event;
            let Some(job) = self.jobs.iter_mut().find(|job| job.id == *id) else {
                continue;
            };
            apply_event(job, event);
        }
    }

    /// Schickt die Antwort auf die offene Rückfrage eines Auftrags.
    pub fn answer(&mut self, id: u64, answer: Answer) {
        if let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) {
            job.prompt = None;
            // Der Empfänger fehlt nur, wenn der Auftrag schon beendet ist. Dann braucht niemand die Antwort.
            let _ = job.answers.send(answer);
        }
    }

    /// Bricht einen wartenden oder laufenden Auftrag ab.
    pub fn cancel(&mut self, id: u64) {
        if let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) {
            job.cancel.store(true, Ordering::Relaxed);
            job.prompt = None;
        }
    }

    /// Entfernt einen beendeten Auftrag aus der Liste.
    pub fn remove(&mut self, id: u64) {
        self.jobs.retain(|job| job.id != id || job.is_active());
    }

    /// Entfernt alle beendeten Aufträge aus der Liste.
    pub fn remove_finished(&mut self) {
        self.jobs.retain(Job::is_active);
    }
}

fn apply_event(job: &mut Job, event: Event) {
    match event {
        Event::Started(_) => job.state = JobState::Running,
        Event::Progress(_, fraction, item) => {
            job.fraction = fraction;
            job.current_item = item;
        }
        Event::Prompt(_, prompt) => job.prompt = Some(prompt),
        Event::Destination(_, destination) => job.destination = destination,
        Event::Finished(_, result) => {
            job.prompt = None;
            job.state = match result {
                Ok(outcome) => JobState::Done { path: outcome.path, had_errors: outcome.had_errors },
                Err(ExtractError::Cancelled) => JobState::Cancelled,
                Err(ExtractError::Failed(message)) => JobState::Failed(message),
            };
        }
    }
}
