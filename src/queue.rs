//! Job queue: one worker thread extracts the jobs one after another.
//! Progress and prompts travel over channels to the window, answers travel back to the worker.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::extract::{self, ExtractError, ExtractRequest, Outcome};
use crate::safety::{ExpansionCause, SafetyReport};

/// Minimum gap between progress events. Faster updates are invisible and slow down archives with many small files.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);
/// How often a pending prompt checks whether the user cancelled the job in the meantime.
const ANSWER_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// State of a job in the list.
pub enum JobState {
    Waiting,
    Running,
    Done { path: PathBuf, had_errors: bool },
    Failed(String),
    Cancelled,
}

/// Question to the user while a job is running.
pub enum Prompt {
    Password {
        wrong: bool,
    },
    Encoding {
        sample: Vec<u8>,
    },
    EntryError {
        message: String,
    },
    NotWritable,
    /// The output looks like an archive bomb. `cause` says which limit tripped; `written` and `archive` are
    /// byte counts, `entries` the number of entries seen so far.
    LargeExpansion {
        cause: ExpansionCause,
        written: u64,
        archive: u64,
        entries: u64,
    },
}

/// The user's answer to a [`Prompt`].
pub enum Answer {
    Password { text: String, apply_to_all: bool },
    Encoding(u32),
    Continue { apply_to_all: bool },
    Destination(PathBuf),
    Stop,
}

/// Message from the worker thread to the window, tagged with the job id.
enum Event {
    Started(u64),
    Progress(u64, f32, String),
    Prompt(u64, Prompt),
    Destination(u64, PathBuf),
    Finished(u64, Result<Outcome, ExtractError>),
}

/// A job as the window shows it.
pub struct Job {
    pub id: u64,
    pub archive: PathBuf,
    pub destination: PathBuf,
    pub state: JobState,
    pub fraction: f32,
    pub current_item: String,
    pub prompt: Option<Prompt>,
    /// What the archive tried to do; set once the job finished successfully.
    pub report: Option<SafetyReport>,
    cancel: Arc<AtomicBool>,
    answers: Sender<Answer>,
}

impl Job {
    /// True while the job is waiting or running.
    pub fn is_active(&self) -> bool {
        matches!(self.state, JobState::Waiting | JobState::Running)
    }
}

/// Connection between a running job and the window; handed to the worker thread.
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
    /// True if the user cancelled the job.
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Reports progress (0 to 1) and the current item name, throttled to `PROGRESS_INTERVAL`.
    pub fn report(&self, fraction: f32, item: &str) {
        if self.last_progress.get().elapsed() < PROGRESS_INTERVAL {
            return;
        }
        self.last_progress.set(Instant::now());
        self.send(Event::Progress(self.id, fraction.clamp(0.0, 1.0), item.to_string()));
    }

    /// Asks the user a question and blocks until the answer arrives.
    /// Returns [`Answer::Stop`] on cancel or when the window is gone.
    pub fn ask(&self, prompt: Prompt) -> Answer {
        self.send(Event::Prompt(self.id, prompt));
        // Poll with a timeout so a cancel click ends the wait even if no answer ever comes.
        loop {
            match self.answers.recv_timeout(ANSWER_POLL_INTERVAL) {
                Ok(answer) => return answer,
                Err(RecvTimeoutError::Timeout) if !self.cancelled() => {}
                Err(_) => return Answer::Stop,
            }
        }
    }

    /// The password remembered via "apply to all", if any.
    pub fn remembered_password(&self) -> Option<String> {
        self.remembered_password.lock().ok().and_then(|guard| guard.clone())
    }

    /// Remembers a password for all further archives of this session.
    pub fn remember_password(&self, text: String) {
        if let Ok(mut guard) = self.remembered_password.lock() {
            *guard = Some(text);
        }
    }

    /// Tells the window that the job extracts into a different folder.
    pub fn destination_changed(&self, destination: &Path) {
        self.send(Event::Destination(self.id, destination.to_path_buf()));
    }

    /// Sends an event to the window and wakes it for a repaint.
    fn send(&self, event: Event) {
        // Without a window there is no receiver. The job then finishes silently.
        let _ = self.events.send(event);
        self.repaint.request_repaint();
    }
}

/// The job list together with its worker thread.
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
    /// Starts the worker thread. `repaint` wakes the window whenever there is news.
    pub fn new(repaint: eframe::egui::Context) -> Queue {
        let (work, work_receiver) = mpsc::channel::<(ExtractRequest, JobLink)>();
        let (event_sender, events) = mpsc::channel();
        // A single worker serializes jobs: extractions are disk bound, parallel runs would only slow each other down.
        std::thread::spawn(move || {
            for (request, link) in work_receiver {
                link.send(Event::Started(link.id));
                let result = extract::run(&request, &link);
                link.send(Event::Finished(link.id, result));
            }
        });
        Queue {
            jobs: Vec::new(),
            next_id: 1,
            work,
            events,
            event_sender,
            remembered_password: Arc::default(),
            repaint,
        }
    }

    /// Queues an archive and creates its job entry.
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
            report: None,
            cancel,
            answers,
        });
        if self.work.send((request, link)).is_err() {
            eprintln!("Worker thread has stopped, job {id} cannot start");
        }
    }

    /// Applies all pending worker events to the job list. Call once per frame.
    pub fn poll(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            let (Event::Started(id)
            | Event::Progress(id, ..)
            | Event::Prompt(id, _)
            | Event::Destination(id, _)
            | Event::Finished(id, _)) = &event;
            // The job may have been removed from the list while its event was in flight.
            let Some(job) = self.jobs.iter_mut().find(|job| job.id == *id) else {
                continue;
            };
            apply_event(job, event);
        }
    }

    /// Sends the answer to a job's open prompt.
    pub fn answer(&mut self, id: u64, answer: Answer) {
        if let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) {
            job.prompt = None;
            // The receiver is only gone once the job has ended. Then nobody needs the answer.
            let _ = job.answers.send(answer);
        }
    }

    /// Cancels a waiting or running job.
    pub fn cancel(&mut self, id: u64) {
        if let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) {
            job.cancel.store(true, Ordering::Relaxed);
            job.prompt = None;
        }
    }

    /// Removes a finished job from the list. Active jobs stay.
    pub fn remove(&mut self, id: u64) {
        self.jobs.retain(|job| job.id != id || job.is_active());
    }

    /// Removes all finished jobs from the list.
    pub fn remove_finished(&mut self) {
        self.jobs.retain(Job::is_active);
    }
}

/// Applies one worker event to its job.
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
                Ok(outcome) => {
                    job.report = Some(outcome.report);
                    JobState::Done {
                        path: outcome.path,
                        had_errors: outcome.had_errors,
                    }
                }
                Err(ExtractError::Cancelled) => JobState::Cancelled,
                Err(ExtractError::Failed(message)) => JobState::Failed(message),
            };
        }
    }
}
