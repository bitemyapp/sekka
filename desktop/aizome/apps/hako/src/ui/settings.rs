//! Hako's settings: `$XDG_CONFIG_HOME/aizome/hako.toml`.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::fileview::Layout;
use crate::model::entry::Sort;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// How new windows show folders.
    pub layout: Layout,
    /// Show hidden files (those whose names start with a dot).
    pub hidden: bool,
    pub sort: Sort,
    /// Each column's width in the column view.
    pub column_width: f64,
    pub icon_size: IconSizes,
    pub sidebar: f64,
    /// A new window's size.
    pub window: (f64, f64),
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            layout: Layout::Column,
            hidden: false,
            sort: Sort::default(),
            column_width: 220.0,
            icon_size: IconSizes::default(),
            sidebar: 196.0,
            window: (980.0, 600.0),
        }
    }
}

/// Each view's icon size, in points.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IconSizes {
    pub column: f64,
    pub list: f64,
    pub icons: f64,
}

impl Default for IconSizes {
    fn default() -> IconSizes {
        IconSizes { column: 16.0, list: 16.0, icons: 60.0 }
    }
}

impl IconSizes {
    /// The sizes `layout` steps through, smallest first.
    fn steps(layout: Layout) -> &'static [f64] {
        match layout {
            Layout::Icons => &[48.0, 60.0, 72.0, 96.0, 128.0],
            Layout::Column | Layout::List => &[16.0, 20.0, 24.0, 32.0, 48.0, 64.0],
        }
    }

    /// `layout`'s size. The file may say anything, so it is held to the
    /// ends of the steps.
    pub fn of(&self, layout: Layout) -> f64 {
        let size = match layout {
            Layout::Column => self.column,
            Layout::List => self.list,
            Layout::Icons => self.icons,
        };
        if size.is_nan() {
            return IconSizes::default().of(layout);
        }
        let steps = IconSizes::steps(layout);
        size.clamp(steps[0], steps[steps.len() - 1])
    }

    /// The size `by` steps from `layout`'s (negative: smaller), stopping at
    /// the ends.
    pub fn stepped(&self, layout: Layout, by: i32) -> f64 {
        let size = self.of(layout);
        let steps = IconSizes::steps(layout).iter().copied();
        let n = by.unsigned_abs() as usize;
        let reached = if by > 0 {
            steps.filter(|s| *s > size).take(n).last()
        } else {
            steps.rev().filter(|s| *s < size).take(n).last()
        };
        reached.unwrap_or(size)
    }

    pub fn set(&mut self, layout: Layout, size: f64) {
        match layout {
            Layout::Column => self.column = size,
            Layout::List => self.list = size,
            Layout::Icons => self.icons = size,
        }
    }
}

impl Settings {
    /// The settings at `path`, or the defaults.
    pub fn load(path: &Path) -> Settings {
        std::fs::read_to_string(path).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
    }

    /// Keep them at `path` (through a temporary file beside it).
    pub fn save(&self, path: &Path) {
        let Ok(text) = toml::to_string_pretty(self) else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("toml.new");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_defaults_what_is_missing() {
        let t = crate::fsops::testing::TempDir::new("settings");
        let p = t.join("hako.toml");
        assert_eq!(Settings::load(&p), Settings::default());
        let s = Settings { hidden: true, layout: Layout::List, ..Settings::default() };
        s.save(&p);
        assert_eq!(Settings::load(&p), s);
        std::fs::write(&p, "hidden = true\nunknown = 3\n").unwrap();
        let s = Settings::load(&p);
        assert!(s.hidden);
        assert_eq!(s.layout, Layout::Column);
    }
}
