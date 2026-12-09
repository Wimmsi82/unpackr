//! Receives archives that Finder hands over via double-click, "Open With" or dropping onto the app icon.
//! macOS does not pass such files as arguments but as a message to the app delegate.

use std::ffi::{c_char, c_void, CStr};
use std::path::PathBuf;
use std::sync::Mutex;

use eframe::egui;

/// Objective-C object pointer (`id`).
type Id = *mut c_void;
/// Objective-C method selector (`SEL`).
type Selector = *const c_void;
/// Objective-C class pointer (`Class`).
type Class = *mut c_void;

const OPEN_FILES: &CStr = c"application:openFiles:";
const OPEN_FILES_TYPES: &CStr = c"v@:@@";
const WILL_FINISH_LAUNCHING: &CStr = c"willFinishLaunching:";
const WILL_FINISH_LAUNCHING_TYPES: &CStr = c"v@:@";
const OBSERVER_CLASS: &CStr = c"UnpackrLaunchObserver";
// NSApplicationDelegateReplySuccess: tells Finder the files were accepted.
const REPLY_SUCCESS: usize = 0;

/// Files delivered by Finder that the UI thread has not collected yet.
static PENDING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
/// Handle to wake the egui event loop when Finder delivers a file.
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

/// Registers `name` with the Objective-C runtime and returns its selector.
fn selector(name: &CStr) -> Selector {
    // SAFETY: `name` is a valid NUL-terminated string for the duration of the call.
    unsafe { sel_registerName(name.as_ptr()) }
}

/// Address of `objc_msgSend`, to be cast to the exact function type of each call.
// objc_msgSend has no fixed signature. On arm64 every call must go through the exactly matching function type.
fn message_function() -> *const c_void {
    objc_msgSend as unsafe extern "C" fn() as *const c_void
}

/// Sends a message without arguments and returns the object result.
///
/// # Safety
/// `receiver` must be a valid object or class that responds to `name` with an object return value.
unsafe fn send(receiver: Id, name: &CStr) -> Id {
    let function: unsafe extern "C" fn(Id, Selector) -> Id = std::mem::transmute(message_function());
    function(receiver, selector(name))
}

/// Sends a message with one object argument and returns the object result.
///
/// # Safety
/// `receiver` must respond to `name` with the signature `(id) -> id`.
unsafe fn send_object(receiver: Id, name: &CStr, argument: Id) -> Id {
    let function: unsafe extern "C" fn(Id, Selector, Id) -> Id = std::mem::transmute(message_function());
    function(receiver, selector(name), argument)
}

/// Sends a message with one integer argument and returns the object result.
///
/// # Safety
/// `receiver` must respond to `name` with the signature `(NSUInteger) -> id`.
unsafe fn send_index(receiver: Id, name: &CStr, argument: usize) -> Id {
    let function: unsafe extern "C" fn(Id, Selector, usize) -> Id = std::mem::transmute(message_function());
    function(receiver, selector(name), argument)
}

/// Returns the shared `NSApplication` instance.
///
/// # Safety
/// `AppKit` must be loaded, which is the case in any running app.
unsafe fn shared_application() -> Id {
    send(objc_getClass(c"NSApplication".as_ptr()), c"sharedApplication")
}

/// Called by macOS with a list of file paths (`NSArray` of `NSString`).
/// Queues the paths, wakes the window and tells Finder the files were accepted.
///
/// # Safety
/// Only macOS may call this, as the `application:openFiles:` method; `files` is then a valid `NSArray` of `NSString`.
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
    // The window sleeps while idle. Without a wake-up the file would wait until the next mouse movement.
    if let Some(context) = WAKER.lock().ok().and_then(|waker| waker.clone()) {
        context.request_repaint();
    }
    send_index(application, c"replyToOpenOrPrint:", REPLY_SUCCESS);
}

/// Runs shortly before app launch finishes, that is before macOS delivers the files.
/// The delegate belongs to the windowing library and does not know the message, so its class gets it added here.
///
/// # Safety
/// Only `NSNotificationCenter` may call this, as the observer method for `NSApplicationWillFinishLaunchingNotification`.
unsafe extern "C" fn will_finish_launching(observer: Id, _command: Selector, _notification: Id) {
    let application = shared_application();
    let existing = send(application, c"delegate");
    // Newer versions of the windowing library no longer set a delegate. Then the observer takes over itself.
    let delegate = if existing.is_null() { observer } else { existing };
    class_addMethod(
        object_getClass(delegate),
        selector(OPEN_FILES),
        open_files as *const c_void,
        OPEN_FILES_TYPES.as_ptr(),
    );
    // Set again because macOS caches which messages the delegate understands when it is first set.
    send_object(application, c"setDelegate:", delegate);
}

/// Registers for the app launch notification. Must run before the window opens.
/// Prints a message and does nothing if the observer class already exists.
pub fn install() {
    // SAFETY: plain Objective-C runtime calls with valid class and selector names. The signatures match
    // the methods called, and the observer's method has the type string registered with it.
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
        // The observer deliberately lives until the program ends, the notification center does not retain it.
        let observer = send(class, c"new");
        let center = send(objc_getClass(c"NSNotificationCenter".as_ptr()), c"defaultCenter");
        let add_observer: unsafe extern "C" fn(Id, Selector, Id, Selector, Id, Id) =
            std::mem::transmute(message_function());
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

/// Stores the window context so that a newly delivered file can wake it.
pub fn set_waker(context: egui::Context) {
    if let Ok(mut waker) = WAKER.lock() {
        *waker = Some(context);
    }
}

/// Returns the files Finder delivered since the last call.
pub fn take_pending() -> Vec<PathBuf> {
    PENDING
        .lock()
        .map(|mut pending| std::mem::take(&mut *pending))
        .unwrap_or_default()
}
