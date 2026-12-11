//! Platform layer: everything that differs per operating system lives behind `imp`.

#[cfg(target_os = "macos")]
#[path = "platform/macos.rs"]
mod imp;

#[cfg(windows)]
#[path = "platform/windows.rs"]
mod imp;

pub use imp::*;
