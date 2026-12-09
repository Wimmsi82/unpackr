//! Nimmt Archive an, die der Finder per Doppelklick, "Öffnen mit" oder Ziehen auf das App-Symbol übergibt.
//! macOS schickt solche Dateien nicht als Argument, sondern als Nachricht an den App-Delegaten.

use std::ffi::{c_char, c_void, CStr};
use std::path::PathBuf;
use std::sync::Mutex;

use eframe::egui;

type Id = *mut c_void;
type Selector = *const c_void;
type Class = *mut c_void;

const OPEN_FILES: &CStr = c"application:openFiles:";
const OPEN_FILES_TYPES: &CStr = c"v@:@@";
const WILL_FINISH_LAUNCHING: &CStr = c"willFinishLaunching:";
const WILL_FINISH_LAUNCHING_TYPES: &CStr = c"v@:@";
const OBSERVER_CLASS: &CStr = c"UnpackrLaunchObserver";
// NSApplicationDelegateReplySuccess: sagt dem Finder, dass die Dateien angenommen sind.
const REPLY_SUCCESS: usize = 0;

static PENDING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static WAKER: Mutex<Option<egui::Context>> = Mutex::new(None);

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Class;
    fn sel_registerName(name: *const c_char) -> Selector;
    fn objc_allocateClassPair(superclass: Class, name: *const c_char, extra_bytes: usize) -> Class;
    fn objc_registerClassPair(class: Class);
    fn class_addMethod(class: Class, name: Selector, implementation: *const c_void, types: *const c_char) -> bool;
    fn object_getClass(object: Id) -> Class;
    fn objc_msgSend();
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSApplicationWillFinishLaunchingNotification: Id;
}

fn selector(name: &CStr) -> Selector {
    unsafe { sel_registerName(name.as_ptr()) }
}

// objc_msgSend hat keine feste Signatur. Auf arm64 muss jeder Aufruf über den exakt passenden Funktionstyp laufen.
fn message_function() -> *const c_void {
    objc_msgSend as unsafe extern "C" fn() as *const c_void
}

unsafe fn send(receiver: Id, name: &CStr) -> Id {
    let function: unsafe extern "C" fn(Id, Selector) -> Id = std::mem::transmute(message_function());
    function(receiver, selector(name))
}

unsafe fn send_object(receiver: Id, name: &CStr, argument: Id) -> Id {
    let function: unsafe extern "C" fn(Id, Selector, Id) -> Id = std::mem::transmute(message_function());
    function(receiver, selector(name), argument)
}

unsafe fn send_index(receiver: Id, name: &CStr, argument: usize) -> Id {
    let function: unsafe extern "C" fn(Id, Selector, usize) -> Id = std::mem::transmute(message_function());
    function(receiver, selector(name), argument)
}

unsafe fn shared_application() -> Id {
    send(objc_getClass(c"NSApplication".as_ptr()), c"sharedApplication")
}

/// Wird von macOS mit einer Liste von Dateipfaden (NSArray aus NSString) aufgerufen.
unsafe extern "C" fn open_files(_delegate: Id, _command: Selector, application: Id, files: Id) {
    let count = send(files, c"count") as usize;
    let mut paths = Vec::with_capacity(count);
    for index in 0..count {
        let text = send(send_index(files, c"objectAtIndex:", index), c"UTF8String") as *const c_char;
        if !text.is_null() {
            paths.push(PathBuf::from(CStr::from_ptr(text).to_string_lossy().into_owned()));
        }
    }
    if let Ok(mut pending) = PENDING.lock() {
        pending.extend(paths);
    }
    // Das Fenster schläft, solange nichts passiert. Ohne Wecken bliebe die Datei bis zur nächsten Mausbewegung liegen.
    if let Some(context) = WAKER.lock().ok().and_then(|waker| waker.clone()) {
        context.request_repaint();
    }
    send_index(application, c"replyToOpenOrPrint:", REPLY_SUCCESS);
}

/// Läuft kurz vor dem Ende des App-Starts, also bevor macOS die Dateien zustellt.
/// Der Delegat gehört der Fenster-Bibliothek und kennt die Nachricht nicht, deshalb bekommt seine Klasse sie hier dazu.
unsafe extern "C" fn will_finish_launching(observer: Id, _command: Selector, _notification: Id) {
    let application = shared_application();
    let existing = send(application, c"delegate");
    // Neuere Versionen der Fenster-Bibliothek setzen keinen Delegaten mehr. Dann übernimmt der Beobachter selbst.
    let delegate = if existing.is_null() { observer } else { existing };
    class_addMethod(
        object_getClass(delegate),
        selector(OPEN_FILES),
        open_files as *const c_void,
        OPEN_FILES_TYPES.as_ptr(),
    );
    // Erneutes Setzen, falls macOS sich beim ersten Setzen gemerkt hat, welche Nachrichten der Delegat versteht.
    send_object(application, c"setDelegate:", delegate);
}

/// Meldet sich für den App-Start an. Muss vor dem Öffnen des Fensters laufen.
pub fn install() {
    unsafe {
        let class = objc_allocateClassPair(objc_getClass(c"NSObject".as_ptr()), OBSERVER_CLASS.as_ptr(), 0);
        if class.is_null() {
            eprintln!("Finder integration not possible: class {OBSERVER_CLASS:?} already exists");
            return;
        }
        class_addMethod(
            class,
            selector(WILL_FINISH_LAUNCHING),
            will_finish_launching as *const c_void,
            WILL_FINISH_LAUNCHING_TYPES.as_ptr(),
        );
        objc_registerClassPair(class);
        // Der Beobachter lebt bewusst bis zum Programmende, das Benachrichtigungszentrum hält ihn nicht fest.
        let observer = send(class, c"new");
        let center = send(objc_getClass(c"NSNotificationCenter".as_ptr()), c"defaultCenter");
        let add_observer: unsafe extern "C" fn(Id, Selector, Id, Selector, Id, Id) = std::mem::transmute(message_function());
        add_observer(
            center,
            selector(c"addObserver:selector:name:object:"),
            observer,
            selector(WILL_FINISH_LAUNCHING),
            NSApplicationWillFinishLaunchingNotification,
            std::ptr::null_mut(),
        );
    }
}

/// Merkt sich das Fenster, damit eine neue Datei es wecken kann.
pub fn set_waker(context: egui::Context) {
    if let Ok(mut waker) = WAKER.lock() {
        *waker = Some(context);
    }
}

/// Liefert die seit dem letzten Aufruf vom Finder übergebenen Dateien.
pub fn take_pending() -> Vec<PathBuf> {
    PENDING.lock().map(|mut pending| std::mem::take(&mut *pending)).unwrap_or_default()
}
