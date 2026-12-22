//! The Dock's size setting.

#[cfg(windows)]
#[path = "size_pref_win.rs"]
mod imp;
#[cfg(windows)]
pub use imp::*;

/// (the Linux build has no Dock: the value is only carried in the file)
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockSizePref { Small, #[default] Medium, Large, ExtraLarge }
