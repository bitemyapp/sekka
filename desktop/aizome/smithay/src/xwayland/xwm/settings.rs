//! Types related to XSETTINGS handling
//!
//! See <https://specifications.freedesktop.org/xsettings-spec/0.5/>

use std::{borrow::Borrow, collections::HashMap, hash::Hash, sync::Arc};

use tracing::debug;
use x11rb::{
    connection::Connection,
    errors::{ConnectionError, ReplyOrIdError},
    protocol::{
        xfixes::{ConnectionExt as _, SelectionEventMask},
        xproto::{AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, PropMode, Window, WindowClass},
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

use crate::xwayland::xwm::OwnedX11Window;

#[derive(Debug)]
pub(super) struct XSettings {
    pub(super) window: OwnedX11Window,
    root: Window,
    atoms: super::Atoms,
    values: HashMap<String, Setting>,
    current_serial: u32,
}

#[derive(Debug)]
struct Setting {
    val: Value,
    last_changed_serial: u32,
}

#[derive(Debug)]
/// XSETTINGS value
pub enum Value {
    /// String value
    String(String),
    /// Integer value
    Integer(i32),
    /// Color value
    Color([u16; 4]),
}

impl From<String> for Value {
    fn from(value: String) -> Self {
        Value::String(value)
    }
}
impl From<i32> for Value {
    fn from(value: i32) -> Self {
        Value::Integer(value)
    }
}
impl From<[u16; 4]> for Value {
    fn from(value: [u16; 4]) -> Self {
        Value::Color(value)
    }
}

const fn pad(len: usize) -> usize {
    (4 - (len % 4)) % 4
}

/// XSETTINGS Name validation error
#[derive(Debug, thiserror::Error)]
pub enum NameError {
    /// Name contained an invalid character. Only a-z, A-Z, 0-9, /, _ are allowed.
    #[error("Name contained an invalid character. Only a-z, A-Z, 0-9, /, _ are allowed.")]
    DisallowedCharacter,
    /// Name started or ended on a slash.
    #[error("Name started or ended on a slash.")]
    SlashAtStartOrEnd,
    /// Name contained two consecutive slashes.
    #[error("Name contained two consecutive slashes.")]
    DoubleSlash,
    /// Name contained a number at the start or immediately following a slash.
    #[error("Name contained a number at the start or immediately following a slash.")]
    LeadingNumber,
    /// Name was empty.
    #[error("Name was empty.")]
    EmptyName,
}

impl XSettings {
    pub(super) fn new(
        conn: &Arc<RustConnection>,
        depth: u8,
        root: Window,
        atoms: &super::Atoms,
    ) -> Result<XSettings, ReplyOrIdError> {
        let win = conn.generate_id()?;
        conn.create_window(
            depth,
            win,
            root,
            // x, y, width, height, border width
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &Default::default(),
        )?;
        conn.set_selection_owner(win, atoms._XSETTINGS_S0, x11rb::CURRENT_TIME)?;
        conn.xfixes_select_selection_input(
            win,
            atoms._XSETTINGS_S0,
            SelectionEventMask::SET_SELECTION_OWNER
                | SelectionEventMask::SELECTION_WINDOW_DESTROY
                | SelectionEventMask::SELECTION_CLIENT_CLOSE,
        )?;
        debug!(window = win, "Created XSettings window");

        let mut this = XSettings {
            window: OwnedX11Window::new(win, conn),
            root,
            atoms: *atoms,
            values: HashMap::default(),
            current_serial: 0,
        };
        this.update(conn)?;
        this.announce_manager(conn)?;
        Ok(this)
    }

    pub fn validate_name(name: &str) -> Result<(), NameError> {
        if name
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '/' || c == '_'))
            .is_some()
        {
            return Err(NameError::DisallowedCharacter);
        }
        if name.is_empty() {
            return Err(NameError::EmptyName);
        }
        if name.starts_with('/') || name.ends_with('/') {
            return Err(NameError::SlashAtStartOrEnd);
        }
        if name.split('/').any(str::is_empty) {
            return Err(NameError::DoubleSlash);
        }
        if name
            .split('/')
            .any(|s| str::starts_with(s, |c: char| c.is_ascii_digit()))
        {
            return Err(NameError::LeadingNumber);
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub fn set(&mut self, name: impl Into<String>, value: impl Into<Value>) -> Result<(), NameError> {
        let name = name.into();
        Self::validate_name(&name)?;
        self.values.insert(
            name,
            Setting {
                val: value.into(),
                last_changed_serial: self.current_serial,
            },
        );
        Ok(())
    }

    /// Atomically validate all entries before mutating any stored XSETTINGS values.
    pub fn set_batch<N, V>(&mut self, entries: impl IntoIterator<Item = (N, V)>) -> Result<(), NameError>
    where
        N: Into<String>,
        V: Into<Value>,
    {
        let mut validated = Vec::new();
        for (name, value) in entries {
            let name = name.into();
            Self::validate_name(&name)?;
            validated.push((name, value.into()));
        }
        for (name, val) in validated {
            self.values.insert(
                name,
                Setting {
                    val,
                    last_changed_serial: self.current_serial,
                },
            );
        }
        Ok(())
    }

    fn announce_manager(&self, conn: &RustConnection) -> Result<(), ConnectionError> {
        let msg = ClientMessageEvent::new(
            32,
            self.root,
            self.atoms.MANAGER,
            [x11rb::CURRENT_TIME, self.atoms._XSETTINGS_S0, *self.window, 0, 0],
        );
        conn.send_event(false, self.root, EventMask::STRUCTURE_NOTIFY, msg)?;
        Ok(())
    }

    pub(super) fn reclaim_owner(&mut self, conn: &RustConnection) -> Result<(), ConnectionError> {
        conn.set_selection_owner(*self.window, self.atoms._XSETTINGS_S0, x11rb::CURRENT_TIME)?;
        self.update(conn)?;
        self.announce_manager(conn)?;
        conn.flush()?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn get<Q>(&self, name: &Q) -> Option<&Value>
    where
        Q: Hash + Eq + ?Sized,
        String: Borrow<Q>,
    {
        self.values.get(name).map(|setting| &setting.val)
    }

    pub fn remove<Q>(&mut self, name: &Q) -> Option<Value>
    where
        Q: Hash + Eq + ?Sized,
        String: Borrow<Q>,
    {
        self.values.remove(name).map(|setting| setting.val)
    }

    pub fn clear(&mut self) {
        self.values.clear();
    }

    fn serialize(&mut self) -> Vec<u8> {
        let mut data = Vec::new();

        if cfg!(target_endian = "little") {
            data.push(0);
        } else {
            data.push(1);
        }
        data.extend_from_slice(&[0u8; 3]);
        data.extend_from_slice(&self.current_serial.to_ne_bytes());
        data.extend_from_slice(&(self.values.len() as i32).to_ne_bytes());

        for (name, setting) in self.values.iter() {
            debug_assert!(name.is_ascii());
            let name = name.as_bytes();

            data.extend(&setting.val._type().to_ne_bytes());
            data.push(0u8);
            data.extend(&(name.len() as u16).to_ne_bytes());
            data.extend(name);
            data.extend(std::iter::repeat_n(0u8, pad(name.len())));
            data.extend(&setting.last_changed_serial.to_ne_bytes());

            setting.val.serialize(&mut data);
        }

        self.current_serial = self.current_serial.wrapping_add(1);

        data
    }

    pub(super) fn update(&mut self, conn: &RustConnection) -> Result<(), ConnectionError> {
        conn.change_property8(
            PropMode::REPLACE,
            *self.window,
            self.atoms._XSETTINGS_SETTINGS,
            self.atoms._XSETTINGS_SETTINGS,
            &self.serialize(),
        )
        .map(|_| ())
    }
}

impl Value {
    fn _type(&self) -> i8 {
        match self {
            Value::Integer(_) => 0,
            Value::String(_) => 1,
            Value::Color(_) => 2,
        }
    }

    fn serialize(&self, data: &mut Vec<u8>) {
        match self {
            Value::Integer(val) => {
                data.extend(&val.to_ne_bytes());
            }
            Value::String(val) => {
                let val = val.as_bytes();
                data.extend(&(val.len() as u32).to_ne_bytes());
                data.extend(val);
                data.extend(std::iter::repeat_n(0u8, pad(val.len())));
            }
            Value::Color(val) => {
                for component in val {
                    data.extend(&component.to_ne_bytes());
                }
            }
        }
    }
}

/// Merge or replace key-value pairs inside an X11 `RESOURCE_MANAGER` string
/// without clobbering any other user X resources.
pub fn merge_xresources(existing: &str, updates: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(existing.len() + updates.len() * 32);
    let mut replaced = vec![false; updates.len()];
    for line in existing.lines() {
        let trimmed = line.trim_start();
        let mut matched = None;
        for (idx, (key, _)) in updates.iter().enumerate() {
            if let Some(rest) = trimmed.strip_prefix(key) {
                if rest.trim_start().starts_with(':') {
                    matched = Some(idx);
                    break;
                }
            }
        }
        if let Some(idx) = matched {
            if !replaced[idx] {
                let (key, val) = updates[idx];
                out.push_str(&format!("{key}:\t{val}\n"));
                replaced[idx] = true;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    for (idx, (key, val)) in updates.iter().enumerate() {
        if !replaced[idx] {
            out.push_str(&format!("{key}:\t{val}\n"));
        }
    }
    out
}

/// Merge or replace `Xft.dpi` inside an X11 `RESOURCE_MANAGER` string without
/// clobbering any other user X resources.
pub fn merge_xft_dpi(existing: &str, dpi: u32) -> String {
    let dpi_str = dpi.to_string();
    merge_xresources(existing, &[("Xft.dpi", &dpi_str)])
}

/// Update one or more resources on the X11 root window's `RESOURCE_MANAGER`
/// property without clobbering any other user X resources.
pub(super) fn set_root_xresources(
    conn: &RustConnection,
    root: Window,
    updates: &[(&str, &str)],
) -> Result<(), ReplyOrIdError> {
    let existing = conn
        .get_property(
            false,
            root,
            AtomEnum::RESOURCE_MANAGER,
            AtomEnum::STRING,
            0,
            64 * 1024,
        )?
        .reply_unchecked()?
        .map(|reply| String::from_utf8_lossy(&reply.value).into_owned())
        .unwrap_or_default();
    let updated = merge_xresources(&existing, updates);
    conn.change_property8(
        PropMode::REPLACE,
        root,
        AtomEnum::RESOURCE_MANAGER,
        AtomEnum::STRING,
        updated.as_bytes(),
    )?;
    conn.flush()?;
    Ok(())
}

/// Update `Xft.dpi` on the X11 root window's `RESOURCE_MANAGER` property.
pub(super) fn set_root_xft_dpi(
    conn: &RustConnection,
    root: Window,
    dpi: u32,
) -> Result<(), ReplyOrIdError> {
    let dpi_str = dpi.to_string();
    set_root_xresources(conn, root, &[("Xft.dpi", &dpi_str)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_xft_dpi_preserves_other_resources() {
        let merged = merge_xft_dpi("Xcursor.size:\t24\nXft.dpi:\t96\n*background:\t#000\n", 192);
        assert_eq!(merged, "Xcursor.size:\t24\nXft.dpi:\t192\n*background:\t#000\n");
    }

    #[test]
    fn merge_xft_dpi_appends_when_missing() {
        let merged = merge_xft_dpi("Xcursor.theme:\tAdwaita\n", 144);
        assert_eq!(merged, "Xcursor.theme:\tAdwaita\nXft.dpi:\t144\n");
    }

    #[test]
    fn merge_xresources_updates_multiple_keys_without_clobbering() {
        let merged = merge_xresources(
            "*background:\t#111\nXft.dpi:\t96\nXcursor.size:\t24\n",
            &[("Xft.dpi", "144"), ("Xcursor.theme", "Adwaita"), ("Xcursor.size", "36")],
        );
        assert_eq!(
            merged,
            "*background:\t#111\nXft.dpi:\t144\nXcursor.size:\t36\nXcursor.theme:\tAdwaita\n"
        );
    }
}
