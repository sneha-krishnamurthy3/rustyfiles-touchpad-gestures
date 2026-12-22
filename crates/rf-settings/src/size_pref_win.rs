//! The dock's size as the settings file keeps it ("Dock boyutu"): a factor from 0.5 to 1.5 that the slider on the Dock page sets in
//! steps of 0.05. The range, the old names and the arithmetic are `rf_win::dock::size_live`; this is the value that is saved.
//!
//! THE FILE. The setting is still called `dock_size`. It used to be one of four names (small, medium, large, xlarge); it is now a number
//! (`dock_size = 1.25`), and a number that is exactly one of the four old sizes is still written as its name, so a file this version
//! saves at the default is the file the old version wrote, and an older build still reads the four sizes it knew. Reading: a name loads
//! as the factor it meant, a number as a number cut to the range (zero, negative and huge ones too), and anything else (a name nobody
//! knows, NaN, a list) as the default.

use std::fmt;

use rf_win::dock::size_live as live;
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Settings -> Dock: how big the whole dock is, in thousandths of the default (1000 is the dock as it always was).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DockSizePref(u16);

/// The size a new dock starts at, and what the slider's reset gives: %85, the old "small" (the full size
/// looked too big on a desktop). `live::DEFAULT` (1000) stays the unit every length is defined in and what the old name "medium" means;
/// a settings file keeps the size it holds, so a dock someone already set is not changed.
pub const START: u16 = 850;

impl Default for DockSizePref {
    fn default() -> Self {
        DockSizePref(START)
    }
}

impl DockSizePref {
    /// A size from its thousandths, cut to the range.
    pub fn from_permille(permille: u16) -> DockSizePref {
        DockSizePref(live::clamp(permille))
    }

    /// A size from a number as a person or a file wrote it (1.25 is %125), cut to the range; NaN is the default.
    pub fn from_number(v: f64) -> DockSizePref {
        if v.is_nan() {
            return DockSizePref::default();
        }
        DockSizePref(live::from_number(v))
    }

    pub fn permille(self) -> u16 {
        self.0
    }

    /// The factor that multiplies every length of the dock.
    pub fn factor(self) -> f32 {
        live::factor(self.0)
    }

    /// The slider position (0..=20) the value is shown at.
    pub fn position(self) -> u8 {
        live::position_of(self.0)
    }

    /// The value at a slider position.
    pub fn at_position(position: u8) -> DockSizePref {
        DockSizePref(live::at_position(position))
    }

    /// "%100" or "100%".
    pub fn percent_text(self, turkish: bool) -> String {
        live::percent_text(self.0, turkish)
    }
}

/// Resolves the side islands' size settings (`dock_side_same`, `dock_side_size` in percent) into thousandths clamped to the
/// allowed dock size range. When `same` is true (or `side_size == 0` in a hand-edited file), follows `dock_size`.
pub fn side_permille(same: bool, side_size: u8, dock_size: DockSizePref) -> u16 {
    if same || side_size == 0 { dock_size.permille() } else { live::clamp(u16::from(side_size) * 10) }
}

/// Reserved screen band thickness (device px): at least tall enough for the middle island's band, and also tall enough for
/// independently enlarged side islands so maximized windows never overlap them. On a vertical right-edge dock the side islands are
/// columns `MIDDLE_HEIGHT` across, thin dock or not (the clock and the date need that width: with the thin dock they were squeezed to
/// `SIDE_HEIGHT` and the date no longer fitted, cheyckit on Discord), so the band keeps their full scaled column width.
pub fn band_thickness_for(unit: f32, side_unit: f32, vertical: bool, thin: bool) -> i32 {
    let middle = rf_win::dock::thin::reserved_thickness(unit, thin);
    let side_h = if vertical { rf_win::dock::layout::MIDDLE_HEIGHT } else { rf_win::dock::layout::SIDE_HEIGHT };
    let side = rf_win::dock::layout::px(side_h, side_unit) + 2 * rf_win::dock::layout::px(rf_win::dock::layout::margin_bottom(), unit);
    middle.max(side)
}

impl Serialize for DockSizePref {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match live::legacy_name(self.0) {
            Some(name) => s.serialize_str(name),
            // (thousandths over 1000 in f64 is the shortest decimal for the value: 1230 -> 1.23)
            None => s.serialize_f64(f64::from(self.0) / 1000.0),
        }
    }
}

struct SizeVisitor;

impl Visitor<'_> for SizeVisitor {
    type Value = DockSizePref;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a number from 0.5 to 1.5, or small, medium, large or xlarge")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<DockSizePref, E> {
        // a name nobody knows is the default, as it was when the setting was an enum read leniently
        Ok(live::from_legacy_name(v).map_or_else(DockSizePref::default, DockSizePref))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<DockSizePref, E> {
        Ok(DockSizePref::from_number(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<DockSizePref, E> {
        Ok(DockSizePref::from_number(v as f64))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<DockSizePref, E> {
        Ok(DockSizePref::from_number(v as f64))
    }

    // (a list, a table, a boolean: not a size; the field falls back to the default like any value this version does not understand)
}

impl<'de> Deserialize<'de> for DockSizePref {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(SizeVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::DockSizePref;
    use crate::Settings;

    fn read(line: &str) -> Settings {
        Settings::parse_lenient_pub(line).unwrap()
    }

    #[test]
    fn the_dock_starts_at_85_percent_and_a_file_from_before_has_no_size() {
        assert_eq!(Settings::default().dock_size, DockSizePref::default());
        assert_eq!(read("theme = \"dark\"\n").dock_size.permille(), 850);
        assert_eq!(DockSizePref::default().factor(), 0.85, "the old Small");
    }

    #[test]
    fn the_four_old_names_load_as_the_factor_they_meant_and_round_trip_as_names() {
        for (name, factor) in [("small", 0.85f32), ("medium", 1.0), ("large", 1.2), ("xlarge", 1.4)] {
            let s = read(&format!("dock_size = \"{name}\"\n"));
            assert_eq!(s.dock_size.factor(), factor, "{name}");
            let text = toml::to_string_pretty(&s).unwrap();
            assert!(text.contains(&format!("dock_size = \"{name}\"")), "{text}");
            assert_eq!(read(&text).dock_size, s.dock_size);
        }
        // the default saved is the line the old version wrote
        let text = toml::to_string_pretty(&Settings::default()).unwrap();
        assert!(text.contains("dock_size = \"small\""), "{text}");
    }

    #[test]
    fn a_number_loads_as_a_number_and_is_saved_as_one() {
        for (text, permille) in [("1.25", 1250), ("0.5", 500), ("0.75", 750), ("1.5", 1500), ("1.23", 1230), ("1.05", 1050), ("1.0", 1000), ("1", 1000)] {
            let s = read(&format!("dock_size = {text}\n"));
            assert_eq!(s.dock_size.permille(), permille, "{text}");
        }
        for permille in (500..=1500).step_by(5) {
            let s = Settings { dock_size: DockSizePref::from_permille(permille), ..Default::default() };
            let text = toml::to_string_pretty(&s).unwrap();
            assert_eq!(read(&text).dock_size.permille(), permille, "{text}");
            let named = matches!(permille, 850 | 1000 | 1200 | 1400);
            assert_eq!(text.contains("dock_size = \""), named, "{text}");
        }
        let text = toml::to_string_pretty(&Settings { dock_size: DockSizePref::from_permille(1230), ..Default::default() }).unwrap();
        assert!(text.contains("dock_size = 1.23\n"), "{text}");
    }

    #[test]
    fn a_number_outside_the_range_is_cut_to_it() {
        for (text, permille) in [("0", 500), ("0.0", 500), ("-2", 500), ("-0.5", 500), ("0.1", 500), ("1.51", 1500), ("2", 1500), ("100", 1500), ("1e300", 1500), ("inf", 1500), ("-inf", 500)] {
            assert_eq!(read(&format!("dock_size = {text}\n")).dock_size.permille(), permille, "{text}");
        }
    }

    #[test]
    fn nan_and_anything_that_is_not_a_size_load_as_the_default_and_cost_nothing_else() {
        for text in ["nan", "+nan", "-nan", "\"gigantic\"", "\"\"", "\"1.25\"", "true", "[1.2]", "{ a = 1 }"] {
            let s = read(&format!("dock_size = {text}\nshow_hidden = true\n"));
            assert_eq!(s.dock_size.permille(), 850, "{text}");
            assert!(s.show_hidden, "{text}");
        }
    }

    #[test]
    fn the_value_at_a_slider_position_and_back() {
        for p in 0..=20u8 {
            let v = DockSizePref::at_position(p);
            assert_eq!(v.position(), p);
            assert_eq!(v.permille(), 500 + 50 * u16::from(p));
        }
        assert_eq!(DockSizePref::at_position(7), DockSizePref::default());
        assert_eq!(DockSizePref::from_permille(1230).position(), 15);
    }

    #[test]
    fn the_percent_text_follows_the_value_in_both_languages() {
        let v = DockSizePref::default();
        assert_eq!(v.percent_text(true), "%85");
        assert_eq!(v.percent_text(false), "85%");
        assert_eq!(DockSizePref::from_permille(1250).percent_text(true), "%125");
    }

    #[test]
    fn side_permille_follows_dock_size_when_same_and_clamps_otherwise() {
        let dock = DockSizePref::from_permille(850);
        assert_eq!(super::side_permille(true, 125, dock), 850);
        assert_eq!(super::side_permille(false, 0, dock), 850);
        assert_eq!(super::side_permille(false, 125, dock), 1250);
        assert_eq!(super::side_permille(false, 10, dock), 500);
        assert_eq!(super::side_permille(false, 250, dock), 1500);
        assert!(Settings::default().dock_side_same);
        assert_eq!(Settings::default().dock_side_size, 100);
        assert_eq!(read("dock_side_same = false\ndock_side_size = 125\n").dock_side_size, 125);
    }
}
