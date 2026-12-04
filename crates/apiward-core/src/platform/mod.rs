//! OS-specific facts and helpers. Only macOS is supported for now.

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(not(target_os = "macos"))]
compile_error!("apiward currently supports macOS only; Linux and Windows are planned");
