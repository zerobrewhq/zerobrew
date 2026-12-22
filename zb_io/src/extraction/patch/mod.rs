#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(target_os = "macos")]
pub mod macos;

mod java;
#[cfg(target_os = "macos")]
pub(crate) mod macho;
mod phar;
mod php_serialize;
pub(crate) mod text;

#[cfg(target_os = "linux")]
pub use linux::patch_placeholders;

#[cfg(target_os = "macos")]
pub use macos::relocate_keg;
