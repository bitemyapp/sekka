//! Global keyboard shortcuts for Tasuke voice controls, stored in Aizome's
//! shared `~/.config/aizome/settings.toml` (`[keys.bindings]`) so they appear
//! and stay editable in both Tasuke's Voice page and the system's Settings (Settei).

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};

use aizome_kit::FontSpec;
use aizome_kit::draw;
use aizome_kit::element::{Element, MsgFn, MsgMap};
use aizome_kit::hash::PaintHasher;
use aizome_kit::layout::{Align, Constraints, Size};
use aizome_kit::sidestep_ui::{Key, KeyEvent, Modifiers, NamedKey, PointerButton};
use aizome_kit::text::TextSpec;
use aizome_kit::widget::{
    Event, EventCx, FocusRing, Focusable, LayoutCx, PaintCx, SemanticRole, Semantics, Status, Widget,
};

/// Which Tasuke voice shortcut is being viewed or edited.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShortcutAction {
    PushToTalk,
    Interrupt,
}

impl ShortcutAction {
    /// Exact `[keys.bindings]` value executed by `aizome-comp`.
    pub fn command(self) -> &'static str {
        match self {
            ShortcutAction::PushToTalk => "spawn tasuke voice toggle",
            ShortcutAction::Interrupt => "spawn tasuke voice interrupt",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ShortcutAction::PushToTalk => "Tasuke push-to-talk",
            ShortcutAction::Interrupt => "Silence Tasuke",
        }
    }

    /// Suggested default chord when the user clicks "Use default".
    pub fn default_chord(self) -> &'static str {
        match self {
            ShortcutAction::PushToTalk => "Alt+Super+T",
            ShortcutAction::Interrupt => "Alt+Super+S",
        }
    }
}

/// Current Tasuke voice bindings read from Aizome's `settings.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoiceShortcuts {
    pub push_to_talk: Option<String>,
    pub interrupt: Option<String>,
}

impl VoiceShortcuts {
    pub fn for_action(&self, action: ShortcutAction) -> Option<&str> {
        match action {
            ShortcutAction::PushToTalk => self.push_to_talk.as_deref(),
            ShortcutAction::Interrupt => self.interrupt.as_deref(),
        }
    }

    pub fn set_for_action(&mut self, action: ShortcutAction, chord: Option<String>) {
        match action {
            ShortcutAction::PushToTalk => self.push_to_talk = chord,
            ShortcutAction::Interrupt => self.interrupt = chord,
        }
    }
}

/// A chord: modifiers and an XKB keysym name, matching Aizome's compositor and Settei.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
    pub key: String,
}

impl Chord {
    pub fn parse(s: &str) -> Option<Chord> {
        let parts: Vec<&str> = s.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
        let (key, mods) = parts.split_last()?;
        let mut c = Chord { ctrl: false, alt: false, shift: false, logo: false, key: canonical_key(key) };
        for m in mods {
            match m.to_lowercase().as_str() {
                "ctrl" | "control" | "⌃" => c.ctrl = true,
                "alt" | "option" | "opt" | "⌥" => c.alt = true,
                "shift" | "⇧" => c.shift = true,
                "super" | "logo" | "cmd" | "mod4" | "win" | "❖" => c.logo = true,
                _ => return None,
            }
        }
        (!c.key.is_empty()).then_some(c)
    }

    /// Canonical config spelling written to `settings.toml` (`"Alt+Super+T"`, `"Pause"`).
    pub fn to_config(&self) -> String {
        let mut s = String::new();
        for (on, name) in [(self.ctrl, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+"), (self.logo, "Super+")] {
            if on {
                s.push_str(name);
            }
        }
        let key = if self.key.chars().count() == 1 { self.key.to_uppercase() } else { self.key.clone() };
        s.push_str(&key);
        s
    }

    /// Keycap glyphs in Aizome's order (`⌃`, `⌥`, `⇧`, `❖`, then the key).
    pub fn glyphs(&self) -> Vec<String> {
        let mut v = Vec::new();
        for (on, g) in [
            (self.ctrl, aizome_theme::glyphs::CONTROL),
            (self.alt, aizome_theme::glyphs::ALT),
            (self.shift, aizome_theme::glyphs::SHIFT),
            (self.logo, aizome_theme::glyphs::SUPER),
        ] {
            if on {
                v.push(g.to_owned());
            }
        }
        v.push(key_label(&self.key));
        v
    }

    /// Whether a system shortcut modifier (`Ctrl`, `Alt`, or `Super`) is held.
    /// `Shift` alone is intentionally excluded so typing capital letters is
    /// never hijacked globally.
    pub fn has_modifier(&self) -> bool {
        self.ctrl || self.alt || self.logo
    }

    /// Keys safe to bind globally without `Ctrl`, `Alt`, or `Super`
    /// (`F13`–`F24`, `Print`, `Pause`, `Scroll Lock`, and `XF86*` media keys).
    pub fn stands_alone(&self) -> bool {
        self.key.starts_with("XF86")
            || matches!(self.key.as_str(), "Print" | "Pause" | "Scroll_Lock")
            || (self.key.starts_with('F')
                && self.key[1..].parse::<u8>().is_ok_and(|n| (13..=24).contains(&n)))
    }
}

fn canonical_key(k: &str) -> String {
    let lower = k.to_lowercase();
    match lower.as_str() {
        "up" | "↑" => "Up".into(),
        "down" | "↓" => "Down".into(),
        "left" | "←" => "Left".into(),
        "right" | "→" => "Right".into(),
        "return" | "enter" | "↩" => "Return".into(),
        "space" => "Space".into(),
        "tab" | "⇥" => "Tab".into(),
        "grave" | "`" => "Grave".into(),
        "bracketleft" | "[" => "bracketleft".into(),
        "bracketright" | "]" => "bracketright".into(),
        "escape" | "esc" => "Escape".into(),
        "print" => "Print".into(),
        "pause" => "Pause".into(),
        "scroll_lock" | "scrolllock" => "Scroll_Lock".into(),
        "insert" => "Insert".into(),
        "menu" => "Menu".into(),
        "backspace" => "BackSpace".into(),
        "delete" => "Delete".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "page_up" | "prior" => "Page_Up".into(),
        "page_down" | "next" => "Page_Down".into(),
        _ if k.chars().count() == 1 => lower,
        _ if lower.starts_with('f') && lower[1..].parse::<u8>().is_ok() => lower.to_uppercase(),
        _ => k.to_owned(),
    }
}

pub fn key_label(k: &str) -> String {
    match k {
        "Up" => "↑".into(),
        "Down" => "↓".into(),
        "Left" => "←".into(),
        "Right" => "→".into(),
        "Return" => "↩".into(),
        "Tab" => "⇥".into(),
        "Space" => "Space".into(),
        "Grave" => "`".into(),
        "bracketleft" => "[".into(),
        "bracketright" => "]".into(),
        "Escape" => "⎋".into(),
        "BackSpace" => "⌫".into(),
        "Print" => "Print".into(),
        "Pause" => "Pause".into(),
        "Scroll_Lock" => "Scroll Lock".into(),
        "Insert" => "Insert".into(),
        "Menu" => "Menu".into(),
        "XF86AudioRaiseVolume" => "Volume Up".into(),
        "XF86AudioLowerVolume" => "Volume Down".into(),
        "XF86AudioMute" => "Mute".into(),
        "XF86AudioMicMute" => "Mic Mute".into(),
        "XF86MonBrightnessUp" => "Brightness Up".into(),
        "XF86MonBrightnessDown" => "Brightness Down".into(),
        "XF86AudioPlay" => "Play".into(),
        "XF86AudioPause" => "Pause".into(),
        "XF86AudioNext" => "Next".into(),
        "XF86AudioPrev" => "Previous".into(),
        "XF86AudioStop" => "Stop".into(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        k => k.to_owned(),
    }
}

/// Convert a key press into a bindable `Chord` (modifier-only presses return `None`).
pub fn from_key(ev: &KeyEvent) -> Option<Chord> {
    let m = ev.modifiers;
    let key = match &ev.key {
        Key::Named(n) => match n {
            NamedKey::ArrowUp => "Up".to_owned(),
            NamedKey::ArrowDown => "Down".to_owned(),
            NamedKey::ArrowLeft => "Left".to_owned(),
            NamedKey::ArrowRight => "Right".to_owned(),
            NamedKey::Enter => "Return".to_owned(),
            NamedKey::Tab => "Tab".to_owned(),
            NamedKey::Escape => "Escape".to_owned(),
            NamedKey::Backspace => "BackSpace".to_owned(),
            NamedKey::Delete => "Delete".to_owned(),
            NamedKey::Home => "Home".to_owned(),
            NamedKey::End => "End".to_owned(),
            NamedKey::PageUp => "Page_Up".to_owned(),
            NamedKey::PageDown => "Page_Down".to_owned(),
            NamedKey::PrintScreen => "Print".to_owned(),
            NamedKey::Insert => "Insert".to_owned(),
            NamedKey::Pause => "Pause".to_owned(),
            NamedKey::ScrollLock => "Scroll_Lock".to_owned(),
            NamedKey::Menu => "Menu".to_owned(),
            NamedKey::F(n) => format!("F{n}"),
            _ => return None,
        },
        Key::Character(s) => {
            let digit = match ev.code {
                2..=10 => Some(char::from(b'1' + (ev.code - 2) as u8)),
                11 => Some('0'),
                _ => None,
            };
            match (digit, s.as_str()) {
                (Some(d), _) => d.to_string(),
                (None, " ") => "Space".to_owned(),
                (None, "`") | (None, "~") => "Grave".to_owned(),
                (None, s) => match s {
                    "-" | "_" => "minus".into(),
                    "=" | "+" => "equal".into(),
                    "[" | "{" => "bracketleft".into(),
                    "]" | "}" => "bracketright".into(),
                    ";" | ":" => "semicolon".into(),
                    "'" | "\"" => "apostrophe".into(),
                    "," | "<" => "comma".into(),
                    "." | ">" => "period".into(),
                    "/" | "?" => "slash".into(),
                    "\\" | "|" => "backslash".into(),
                    s => s.to_lowercase(),
                },
            }
        }
        Key::Unidentified => return None,
    };
    Some(Chord {
        ctrl: m.contains(Modifiers::CONTROL),
        alt: m.contains(Modifiers::ALT),
        shift: m.contains(Modifiers::SHIFT),
        logo: m.contains(Modifiers::SUPER),
        key,
    })
}

/// Built-in compositor defaults (kept in step with `aizome-comp` / `settei`) for conflict hints.
fn compositor_defaults() -> BTreeMap<Chord, &'static str> {
    let mut map = BTreeMap::new();
    for (chord, label) in [
        ("Super+Space", "Command palette"),
        ("Super+Alt+Space", "Toolchest"),
        ("Super+Tab", "Switch apps"),
        ("Super+Shift+Tab", "Switch apps backwards"),
        ("Super+Grave", "Next window of the app"),
        ("Super+H", "Hide the app"),
        ("Super+Alt+H", "Hide the others"),
        ("Super+M", "Minimise"),
        ("Ctrl+Super+Left", "Previous Desk"),
        ("Ctrl+Super+Right", "Next Desk"),
        ("Ctrl+Shift+Super+Left", "Take window to previous Desk"),
        ("Ctrl+Shift+Super+Right", "Take window to next Desk"),
        ("Ctrl+Super+Up", "Desks overview"),
        ("Alt+Super+Up", "Fill the screen"),
        ("Alt+Super+Down", "Minimise"),
        ("Alt+Super+Left", "Split left"),
        ("Alt+Super+Right", "Split right"),
        ("Ctrl+Super+S", "Stack with the window behind"),
        ("Ctrl+Shift+Super+S", "Take the tab out of its group"),
        ("Ctrl+Super+Space", "The window's menu"),
        ("Super+Shift+bracketleft", "Previous tab"),
        ("Super+Shift+bracketright", "Next tab"),
        ("Ctrl+Shift+Super+bracketleft", "Move tab left"),
        ("Ctrl+Shift+Super+bracketright", "Move tab right"),
        ("Ctrl+Super+F", "Full screen"),
        ("Super+Return", "Open a terminal"),
        ("Ctrl+Super+Q", "Lock the screen"),
        ("Super+Shift+3", "Screenshot screen"),
        ("Super+Shift+4", "Screenshot area"),
        ("Super+Shift+5", "Screenshot tools"),
        ("Print", "Screenshot area"),
        ("Alt+Print", "Screen recording"),
    ] {
        if let Some(c) = Chord::parse(chord) {
            map.insert(c, label);
        }
    }
    map
}

fn describe_action(action: &str) -> String {
    match action.strip_prefix("spawn ") {
        Some("aizome-koe record toggle") => "Start or stop dictation (Koe)".into(),
        Some("aizome-koe record cancel") => "Cancel dictation (Koe)".into(),
        Some("tasuke voice toggle") => "Tasuke push-to-talk".into(),
        Some("tasuke voice interrupt") => "Silence Tasuke".into(),
        Some(cmd) => cmd.to_owned(),
        None => action.to_owned(),
    }
}

/// Read Tasuke's current voice shortcuts from Aizome's `settings.toml`.
pub fn load() -> VoiceShortcuts {
    load_from(&aizome_config::Settings::path())
}

pub fn load_from(path: &Path) -> VoiceShortcuts {
    let Ok(settings) = aizome_config::Settings::load_from(path) else {
        return VoiceShortcuts::default();
    };
    from_bindings(&settings.keys.bindings)
}

pub fn from_bindings(bindings: &BTreeMap<String, String>) -> VoiceShortcuts {
    let find = |cmd: &str| {
        bindings
            .iter()
            .find(|(_, a)| a.trim() == cmd)
            .map(|(c, _)| Chord::parse(c).map_or_else(|| c.clone(), |ch| ch.to_config()))
    };
    VoiceShortcuts {
        push_to_talk: find(ShortcutAction::PushToTalk.command()),
        interrupt: find(ShortcutAction::Interrupt.command()),
    }
}

/// If `chord` is currently assigned to another action in `settings.toml` (or a compositor default),
/// returns a human-readable name for what it would replace.
pub fn conflict_at(path: &Path, action: ShortcutAction, chord: &Chord) -> Option<String> {
    let settings = aizome_config::Settings::load_from(path).unwrap_or_default();
    if let Some((_, existing)) = settings.keys.bindings.iter().find(|(k, _)| Chord::parse(k).as_ref() == Some(chord)) {
        let existing = existing.trim();
        if existing == "none" || existing == action.command() {
            return None;
        }
        return Some(describe_action(existing));
    }
    compositor_defaults().get(chord).map(|label| (*label).to_owned())
}

/// Check conflict against the live user `settings.toml`.
pub fn conflict(action: ShortcutAction, chord: &Chord) -> Option<String> {
    conflict_at(&aizome_config::Settings::path(), action, chord)
}

/// Save or clear a Tasuke shortcut in `settings.toml` and notify `aizome-comp` immediately.
pub fn save(action: ShortcutAction, chord: Option<&Chord>) -> Result<VoiceShortcuts, String> {
    save_to(&aizome_config::Settings::path(), action, chord, true)
}

pub fn save_to(
    path: &Path,
    action: ShortcutAction,
    chord: Option<&Chord>,
    tell_compositor: bool,
) -> Result<VoiceShortcuts, String> {
    let mut settings = aizome_config::Settings::load_from(path)
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let cmd = action.command();
    // Remove any earlier binding for this same Tasuke action.
    settings.keys.bindings.retain(|_, v| v.trim() != cmd);
    if let Some(ch) = chord {
        // Remove any equivalent spelling of the target chord before inserting canonical form.
        settings.keys.bindings.retain(|k, _| Chord::parse(k).as_ref() != Some(ch));
        settings.keys.bindings.insert(ch.to_config(), cmd.to_owned());
    }
    settings
        .save_to(path)
        .map_err(|e| format!("Could not save {}: {e}", path.display()))?;
    if tell_compositor && aizome_ipc::socket_path().is_some() {
        let _ = aizome_ipc::Client::connect().and_then(|mut c| c.request(&aizome_ipc::Request::ReloadConfig));
    }
    Ok(from_bindings(&settings.keys.bindings))
}

/// Open Aizome Settings directly on the Keyboard → Shortcuts (Your Commands) pane.
pub fn open_keyboard_settings() -> Result<String, String> {
    Command::new("aizome-settei")
        .args(["--pane", "keyboard.commands"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not open Settings (aizome-settei): {e}"))?;
    Ok("Opened Settings ▸ Keyboard ▸ Shortcuts.".into())
}

/// Keycap labels for a config chord string (e.g. `"Alt+Super+T"` -> `["⌥", "❖", "T"]`).
pub fn keycaps(chord: &str) -> Vec<String> {
    Chord::parse(chord).map_or_else(|| vec![chord.to_owned()], |c| c.glyphs())
}

/// Inline shortcut capture field: shows modifiers held live and emits the typed `Chord`.
/// `Escape` alone cancels; `Backspace` or `Delete` alone clears the binding.
pub fn recorder<Msg>(on_chord: impl Fn(Chord) -> Msg + 'static, cancel: Msg, clear: Msg) -> Element<Msg>
where
    Msg: Clone + Send + 'static,
{
    Element::new(
        Recorder {
            on_chord: MsgMap::new(on_chord),
            cancel: MsgFn::new(cancel),
            clear: MsgFn::new(clear),
            held: Modifiers::NONE,
        },
        Vec::new(),
    )
}

struct Recorder {
    on_chord: MsgMap<Chord>,
    cancel: MsgFn,
    clear: MsgFn,
    held: Modifiers,
}

#[derive(Default)]
struct Held(Modifiers);

impl Widget for Recorder {
    fn name(&self) -> &'static str {
        "shortcut-recorder"
    }

    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        self.held = cx.state::<Held>().0;
        bc.constrain(Size::new(190.0, 26.0))
    }

    fn paint(&self, cx: &mut PaintCx) {
        let t = cx.theme();
        let r = cx.bounds();
        draw::sunken(cx.canvas, t, r, t.sunk(), if cx.is_focused() { t.focus() } else { t.line2() });
        if cx.is_focused() {
            draw::left(cx.canvas, r, t.focus(), 2.0);
        }
        let m = self.held;
        let mut s = String::new();
        for (bit, g) in [
            (Modifiers::CONTROL, aizome_theme::glyphs::CONTROL),
            (Modifiers::ALT, aizome_theme::glyphs::ALT),
            (Modifiers::SHIFT, aizome_theme::glyphs::SHIFT),
            (Modifiers::SUPER, aizome_theme::glyphs::SUPER),
        ] {
            if m.contains(bit) {
                s.push_str(g);
            }
        }
        let (label, color) =
            if s.is_empty() { ("Press a shortcut…".to_owned(), t.text3()) } else { (format!("{s} …"), t.text()) };
        let spec = TextSpec::new(FontSpec::ui(12.0), color);
        cx.draw_text_in(&label, &spec, r.inset((-8.0, 0.0)), Align::Start);
    }

    fn hash(&self, h: &mut PaintHasher) {
        h.add(&format!("{:?}", self.held));
    }

    fn hit(&self) -> bool {
        true
    }

    fn focusable(&self) -> Focusable {
        Focusable::Click
    }

    fn focus_ring(&self) -> FocusRing {
        FocusRing::Never
    }

    fn event(&mut self, cx: &mut EventCx, event: &Event) -> Status {
        match event {
            Event::PointerDown { button: PointerButton::Left, .. } => {
                cx.request_focus();
                Status::Handled
            }
            Event::Key(k) => {
                let held = k.modifiers;
                if cx.state::<Held>().0 != held {
                    cx.state::<Held>().0 = held;
                    cx.invalidate();
                    cx.relayout();
                }
                if !k.pressed || k.repeat {
                    return Status::Handled;
                }
                let bare = !held.contains(Modifiers::CONTROL)
                    && !held.contains(Modifiers::ALT)
                    && !held.contains(Modifiers::SUPER)
                    && !held.contains(Modifiers::SHIFT);
                match &k.key {
                    Key::Named(NamedKey::Escape) if bare => {
                        let m = self.cancel.clone();
                        cx.emit(&m);
                    }
                    Key::Named(NamedKey::Backspace) | Key::Named(NamedKey::Delete) if bare => {
                        let m = self.clear.clone();
                        cx.emit(&m);
                    }
                    _ => {
                        if let Some(chord) = from_key(k) {
                            let map = self.on_chord.clone();
                            cx.emit(&MsgFn::from_fn(move || map.make(chord.clone())));
                        }
                    }
                }
                Status::Handled
            }
            Event::Focus(false) => {
                cx.state::<Held>().0 = Modifiers::NONE;
                Status::Ignored
            }
            _ => Status::Ignored,
        }
    }

    fn semantics(&self) -> Option<Semantics> {
        Some(Semantics { role: SemanticRole::TextInput, label: Some("Record voice shortcut".into()), ..Default::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_canonicalize_and_allow_standalone_keys() {
        let a = Chord::parse("Super+Alt+T").unwrap();
        let b = Chord::parse("alt+super+t").unwrap();
        assert_eq!(a, b);
        assert_eq!(a.to_config(), "Alt+Super+T");
        assert_eq!(a.glyphs(), ["⌥", "❖", "T"]);

        for key in ["Pause", "Scroll_Lock", "F13", "F24", "Print", "XF86AudioMute"] {
            let c = Chord::parse(key).unwrap();
            assert!(c.stands_alone(), "{key}");
        }
        for key in ["t", "F1", "F12", "Insert", "Menu"] {
            let c = Chord::parse(key).unwrap();
            assert!(!c.stands_alone(), "{key} must require a modifier");
        }
        assert!(!Chord::parse("Shift+T").unwrap().has_modifier(), "Shift alone must not count as shortcut modifier");
        assert!(Chord::parse("Alt+Shift+T").unwrap().has_modifier());
    }

    #[test]
    fn save_round_trips_settings_toml_and_detects_conflicts() {
        let dir = std::env::temp_dir().join(format!("tasuke-shortcuts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.toml");
        std::fs::write(
            &path,
            "[appearance]\ntheme = \"night\"\n\n[keys.bindings]\n\"Super+Alt+D\" = \"spawn aizome-koe record toggle\"\n",
        )
        .unwrap();

        // Conflict with Koe and with built-in palette default.
        assert_eq!(
            conflict_at(&path, ShortcutAction::PushToTalk, &Chord::parse("Alt+Super+D").unwrap()).as_deref(),
            Some("Start or stop dictation (Koe)")
        );
        assert_eq!(
            conflict_at(&path, ShortcutAction::PushToTalk, &Chord::parse("Super+Space").unwrap()).as_deref(),
            Some("Command palette")
        );
        assert_eq!(conflict_at(&path, ShortcutAction::PushToTalk, &Chord::parse("Alt+Super+T").unwrap()), None);

        // Save push-to-talk and interrupt.
        let s1 = save_to(&path, ShortcutAction::PushToTalk, Some(&Chord::parse("Super+Alt+T").unwrap()), false).unwrap();
        assert_eq!(s1.push_to_talk.as_deref(), Some("Alt+Super+T"));
        assert_eq!(s1.interrupt, None);

        let s2 = save_to(&path, ShortcutAction::Interrupt, Some(&Chord::parse("Pause").unwrap()), false).unwrap();
        assert_eq!(s2.push_to_talk.as_deref(), Some("Alt+Super+T"));
        assert_eq!(s2.interrupt.as_deref(), Some("Pause"));

        // Rebind push-to-talk to F13: old Alt+Super+T is removed, Koe binding is untouched.
        let s3 = save_to(&path, ShortcutAction::PushToTalk, Some(&Chord::parse("F13").unwrap()), false).unwrap();
        assert_eq!(s3.push_to_talk.as_deref(), Some("F13"));
        let settings = aizome_config::Settings::load_from(&path).unwrap();
        assert_eq!(
            settings.keys.bindings.get("Super+Alt+D").map(String::as_str),
            Some("spawn aizome-koe record toggle")
        );
        assert!(!settings.keys.bindings.contains_key("Alt+Super+T"));
        assert_eq!(settings.keys.bindings.get("F13").map(String::as_str), Some("spawn tasuke voice toggle"));

        // Clear push-to-talk.
        let s4 = save_to(&path, ShortcutAction::PushToTalk, None, false).unwrap();
        assert_eq!(s4.push_to_talk, None);
        assert_eq!(load_from(&path), s4);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
