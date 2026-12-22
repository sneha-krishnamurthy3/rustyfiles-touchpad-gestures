//! A command of the toolbar's own buttons (Settings → Toolbar): the value in the settings file and its plain readings. Running it is
//! rf-app's `quick_commands.rs`.

use std::ffi::OsStr;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickCommand {
    #[serde(default)]
    pub label: String,
    pub program: String,
    #[serde(default)]
    pub arguments: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tooltip: String,
    #[serde(default)]
    pub in_menu: bool,
}

impl QuickCommand {
    pub fn button_label(&self) -> Option<&str> {
        let label = self.label.trim();
        (!label.is_empty()).then_some(label)
    }

    pub fn name(&self) -> &str {
        self.button_label().unwrap_or_else(|| {
            let program = self.program.trim().trim_matches('"');
            Path::new(program).file_stem().and_then(OsStr::to_str).unwrap_or(program)
        })
    }

    pub fn tooltip_text(&self) -> &str {
        let tip = self.tooltip.trim();
        if tip.is_empty() { self.name() } else { tip }
    }

    pub fn menu_label(&self) -> &str {
        self.button_label().unwrap_or_else(|| self.tooltip_text())
    }

    pub fn icon_path(&self) -> Option<String> {
        let path = expand_path(self.icon.as_deref().unwrap_or(&self.program));
        Path::new(&path).is_absolute().then_some(path)
    }
}

pub fn expand_path(text: &str) -> String {
    rf_core::addrcmd::expand_vars(text.trim().trim_matches('"'), &|key| std::env::var(key).ok())
}
