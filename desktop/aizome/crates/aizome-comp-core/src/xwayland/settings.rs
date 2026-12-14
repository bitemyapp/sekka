//! XWayland scale, `RESOURCE_MANAGER`, `XSETTINGS`, root cursor, and RandR
//! primary output synchronization.

use smithay::utils::{Point, Size};
use smithay::xwayland::X11Surface;
use smithay::xwayland::xwm::settings::Value as XSettingValue;
use tracing::debug;

use super::{primary_scale_for, x11_wire_rect};
use crate::state::State;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct SyncedX11Settings {
    pub scale: f64,
    pub cursor_theme: String,
    pub cursor_size: u32,
    pub dark: bool,
}

pub(super) fn desired_scale(state: &State) -> f64 {
    let primary = state.az.primary_output();
    primary_scale_for(&state.az.outputs, primary.as_ref())
}

/// Syncs XWayland client scale, `RESOURCE_MANAGER` (`Xft.dpi`, `Xcursor.*`),
/// `XSETTINGS` (scale, cursor theme/size, GTK theme/font, Xft), and RandR
/// primary output whenever outputs, settings, or `X11Wm` change.
pub fn sync_outputs(state: &mut State) {
    if state.az.xwayland.wm.is_none() {
        return;
    }
    let primary = state.az.primary_output();
    let scale = desired_scale(state);
    let primary_name = primary.as_ref().map(|o| o.name());
    let desired = SyncedX11Settings {
        scale,
        cursor_theme: state.az.settings.appearance.cursor_theme.clone(),
        cursor_size: state.az.settings.appearance.cursor_size,
        dark: !matches!(state.az.settings.theme_now(), aizome_theme::ThemeName::Day),
    };

    let Some(wm) = state.az.xwayland.wm.as_mut() else { return };

    if state.az.xwayland.last_settings.as_ref() != Some(&desired) {
        let prev = state.az.xwayland.last_settings.replace(desired.clone());
        let had_prev_scale = prev.is_some();
        let scale_updated = prev.as_ref().is_none_or(|p| (p.scale - scale).abs() > 1e-6);
        let cursor_updated = prev.as_ref().is_none_or(|p| {
            (p.scale - scale).abs() > 1e-6
                || p.cursor_theme != desired.cursor_theme
                || p.cursor_size != desired.cursor_size
        });

        let dpi = (96.0 * scale).round() as u32;
        let dpi_str = dpi.to_string();
        let xcursor_size = (desired.cursor_size as f64 * scale).round().max(1.0) as u32;
        let xcursor_size_str = xcursor_size.to_string();
        let xft_dpi_scaled = (96.0 * scale * 1024.0).round() as i32;
        let gdk_scale = scale.floor().max(1.0) as i32;
        let gdk_unscaled = (96.0 * (scale / gdk_scale as f64) * 1024.0).round() as i32;
        let double_click_distance = (5.0 * scale).round().max(5.0) as i32;
        let dnd_drag_threshold = (8.0 * scale).round().max(8.0) as i32;
        let gtk_theme = if desired.dark { "Adwaita-dark" } else { "Adwaita" };

        if let Err(e) = wm.set_xresources(&[
            ("Xft.dpi", &dpi_str),
            ("Xcursor.theme", &desired.cursor_theme),
            ("Xcursor.size", &xcursor_size_str),
        ]) {
            debug!("setting RESOURCE_MANAGER (dpi={dpi}, cursor={}): {e}", desired.cursor_theme);
        }
        if let Err(e) = wm.set_xsettings(
            [
                ("Xft/DPI".to_string(), XSettingValue::Integer(xft_dpi_scaled)),
                ("Xft/Antialias".to_string(), XSettingValue::Integer(1)),
                ("Xft/Hinting".to_string(), XSettingValue::Integer(1)),
                ("Xft/HintStyle".to_string(), XSettingValue::String("hintslight".to_string())),
                ("Xft/RGBA".to_string(), XSettingValue::String("rgb".to_string())),
                ("Gdk/WindowScalingFactor".to_string(), XSettingValue::Integer(gdk_scale)),
                ("Gdk/UnscaledDPI".to_string(), XSettingValue::Integer(gdk_unscaled)),
                ("Gtk/CursorThemeName".to_string(), XSettingValue::String(desired.cursor_theme.clone())),
                ("Gtk/CursorThemeSize".to_string(), XSettingValue::Integer(xcursor_size as i32)),
                ("Net/ThemeName".to_string(), XSettingValue::String(gtk_theme.to_string())),
                ("Net/IconThemeName".to_string(), XSettingValue::String("Adwaita".to_string())),
                ("Net/DoubleClickTime".to_string(), XSettingValue::Integer(400)),
                ("Net/DoubleClickDistance".to_string(), XSettingValue::Integer(double_click_distance)),
                ("Net/DndDragThreshold".to_string(), XSettingValue::Integer(dnd_drag_threshold)),
                ("Gtk/FontName".to_string(), XSettingValue::String("Archivo 11".to_string())),
            ]
            .into_iter(),
        ) {
            debug!("setting XSETTINGS: {e}");
        }

        if scale_updated {
            let mut scale_changed = false;
            if let Some(client) = state.az.xwayland.client.as_ref()
                && let Some(data) = client.get_data::<smithay::xwayland::XWaylandClientData>()
            {
                let prev_client_scale = data.compositor_state.client_scale();
                if (prev_client_scale - scale).abs() > 1e-6 {
                    data.compositor_state.set_client_scale(scale);
                    scale_changed = true;
                }
            }
            if scale_changed || had_prev_scale {
                // Re-emit wl_output / xdg_output events at the new client_scale so
                // Xwayland updates its RandR screen, then reconfigure existing X11
                // windows so their client-pixel dimensions track the new scale.
                let outputs = state.az.outputs.clone();
                for o in &outputs {
                    o.change_current_state(None, None, None, None);
                }
                let x11_wins: Vec<(X11Surface, crate::Rect)> = state
                    .az
                    .windows
                    .values()
                    .filter_map(|m| m.x11().map(|x| (x.clone(), m.view.rect)))
                    .collect();
                for (x11, rect) in x11_wins {
                    let target = if rect.w > 0 && rect.h > 0 { x11_wire_rect(&x11, rect) } else { x11.last_configure() };
                    let _ = x11.configure(target);
                }
            }
        }
        if cursor_updated {
            sync_cursor(state);
        }
    }

    if state.az.xwayland.last_primary != primary_name
        && let Some(wm) = state.az.xwayland.wm.as_mut()
    {
        match wm.set_randr_primary_output(primary.as_ref()) {
            Ok(()) => state.az.xwayland.last_primary = primary_name,
            Err(e) => debug!("setting XWayland RandR primary output: {e}"),
        }
    }
}

/// Pushes Aizome's cursor theme's default arrow into X11's root window cursor.
pub fn sync_cursor(state: &mut State) {
    let scale = state
        .az
        .primary_output()
        .or_else(|| state.az.outputs.first().cloned())
        .map(|o| o.current_scale().fractional_scale().ceil().max(1.0) as u32)
        .unwrap_or(1);
    let Some((pixels, w, h, xhot, yhot)) = state.az.cursor_theme.raw_argb("default", scale) else { return };
    if let Some(wm) = state.az.xwayland.wm.as_mut()
        && let Err(e) = wm.set_cursor(&pixels, Size::from((w, h)), Point::from((xhot, yhot)))
    {
        debug!("setting X11 root cursor: {e}");
    }
}
