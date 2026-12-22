//! The parts the Dock's one switch starts (the rest of it, what holds them on or off, is rf-app's `dock/parts.rs`).

use crate::Settings;
use rf_i18n::t;

/// One of the things the one switch starts besides the islands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    /// Our desktop over Explorer's (`shell/cover.rs`).
    Desktop,
    /// Explorer's taskbar hidden while the dock runs, the dock taking its edge (`shell/taskbar_hide.rs`).
    Taskbar,
    /// A tap of the Windows key opens our Start panel (`shell/keylayer.rs`).
    WinKey,
    /// Alt+Tab opens our switcher (`shell/keylayer.rs`).
    Switcher,
    /// The programs' tray icons, taken by our own tray host and shown in the dock (`shell/trayhost.rs`).
    TrayHost,
    /// The media and volume keys while nobody owns the shell window (`shell/live.rs` takes them; issue 2761).
    VolumeKeys,
}

impl Part {
    /// In the order the dock has always listed them (the order of `Keys::shell`).
    pub const ALL: [Part; 6] = [Part::Desktop, Part::Taskbar, Part::WinKey, Part::Switcher, Part::TrayHost, Part::VolumeKeys];

    /// The name of the part's own value in the settings file (the tests tie it to the struct).
    pub fn field(self) -> &'static str {
        match self {
            Part::Desktop => "shell_desktop_cover",
            Part::Taskbar => "shell_hide_taskbar",
            Part::WinKey => "shell_win_key",
            Part::Switcher => "shell_own_switcher",
            Part::TrayHost => "shell_tray_host",
            Part::VolumeKeys => "shell_volume_keys",
        }
    }

    /// A short word for the status file (never shown).
    pub fn token(self) -> &'static str {
        match self {
            Part::Desktop => "desktop",
            Part::Taskbar => "taskbar",
            Part::WinKey => "winkey",
            Part::Switcher => "switcher",
            Part::TrayHost => "tray",
            Part::VolumeKeys => "volume-keys",
        }
    }

    pub fn from_token(token: &str) -> Option<Part> {
        Part::ALL.into_iter().find(|p| p.token() == token)
    }

    /// The part whose own value is called `name` in the settings file.
    pub fn from_field(name: &str) -> Option<Part> {
        Part::ALL.into_iter().find(|p| p.field() == name)
    }

    /// The part's own value: what the file says about it (true when it says nothing).
    pub fn own_value(self, s: &Settings) -> bool {
        match self {
            Part::Desktop => s.shell_desktop_cover,
            Part::Taskbar => s.shell_hide_taskbar,
            Part::WinKey => s.shell_win_key,
            Part::Switcher => s.shell_own_switcher,
            Part::TrayHost => s.shell_tray_host,
            Part::VolumeKeys => s.shell_volume_keys,
        }
    }

    pub fn set_own_value(self, s: &mut Settings, on: bool) {
        match self {
            Part::Desktop => s.shell_desktop_cover = on,
            Part::Taskbar => s.shell_hide_taskbar = on,
            Part::WinKey => s.shell_win_key = on,
            Part::Switcher => s.shell_own_switcher = on,
            Part::TrayHost => s.shell_tray_host = on,
            Part::VolumeKeys => s.shell_volume_keys = on,
        }
    }

    /// What the part is called in a sentence ("... holds off: Windows tuşu, Alt+Tab").
    pub fn label(self) -> &'static str {
        match self {
            Part::Desktop => t!("masaüstü"),
            Part::Taskbar => t!("görev çubuğunu gizleme"),
            Part::WinKey => t!("Windows tuşu"),
            Part::Switcher => t!("Alt+Tab"),
            Part::TrayHost => t!("tepsi simgeleri"),
            Part::VolumeKeys => t!("ses ve medya tuşları"),
        }
    }
}
