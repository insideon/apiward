//! OS-specific facts and helpers. Only macOS is supported for now. The shared
//! values live in `apiward_core::platform`; installing is daemon-only.

pub use apiward_core::platform::*;
#[cfg(target_os = "macos")]
pub mod macos_install;
#[cfg(target_os = "macos")]
pub mod macos_runner;
