//! Chanoma's HDMI-CEC bridge over [`aizome_sofa::cec`].

pub use aizome_sofa::cec::*;

use crate::app::Input;

/// Translate a shared HDMI-CEC [`RemoteKey`] into a Chanoma [`Input`].
pub fn to_input(key: RemoteKey) -> Input {
    match key {
        RemoteKey::Dir(d) => Input::Dir(d),
        RemoteKey::Ok => Input::Ok,
        RemoteKey::Back => Input::Back,
        RemoteKey::Home => Input::Home,
        RemoteKey::Space => Input::Space,
        RemoteKey::Digit(d) => Input::Digit(d),
        RemoteKey::Prev => Input::Prev,
        RemoteKey::Next => Input::Next,
        RemoteKey::Erase => Input::Erase,
    }
}
