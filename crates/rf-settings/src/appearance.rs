//! The look a theme bundle sets (`theme_bundle.rs` in rf-app reads the bundles).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{BackdropPref, MenuMaterial, Settings};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Appearance {
    pub background_image: Option<PathBuf>,
    pub background_opacity: Option<f32>,
    pub backdrop: Option<BackdropPref>,
    pub menu_material: Option<MenuMaterial>,
    pub accent_active_tab: Option<bool>,
    pub accent_address_bar: Option<bool>,
}

impl Appearance {
    // Capture only the controls this package owns, leaving other preferences alone.
    pub fn apply(self, s: &mut Settings) -> Self {
        Self {
            background_image: std::mem::replace(&mut s.background_image, self.background_image),
            background_opacity: self.background_opacity.map(|v| std::mem::replace(&mut s.background_opacity, v)),
            backdrop: self.backdrop.map(|v| std::mem::replace(&mut s.backdrop, v)),
            menu_material: self.menu_material.map(|v| std::mem::replace(&mut s.menu_material, v)),
            accent_active_tab: self.accent_active_tab.map(|v| std::mem::replace(&mut s.accent_active_tab, v)),
            accent_address_bar: self.accent_address_bar.map(|v| std::mem::replace(&mut s.accent_address_bar, v)),
        }
    }
}
