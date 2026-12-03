//! OS-specific facts and helpers. Only macOS is supported for now.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;
#[cfg(target_os = "macos")]
pub mod macos_install;
#[cfg(target_os = "macos")]
pub mod macos_runner;

#[cfg(not(target_os = "macos"))]
compile_error!("apiward currently supports macOS only; Linux and Windows are planned");
