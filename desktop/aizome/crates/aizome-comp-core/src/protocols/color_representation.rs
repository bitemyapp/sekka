//! `wp-color-representation-v1` (version 1).
//!
//! Lets Wayland clients specify alpha premultiplication mode
//! (`premultiplied_electrical`, `premultiplied_optical`, `straight`),
//! matrix coefficients (`identity`, `bt709`, `bt601`, `bt2020`), colour range
//! (`full`, `limited`), and chroma siting on a `wl_surface` (double-buffered on
//! `wl_surface.commit`).

use std::sync::Mutex;

use smithay::reexports::wayland_protocols::wp::color_representation::v1::server::{
    wp_color_representation_manager_v1 as cr_manager, wp_color_representation_surface_v1 as cr_surface,
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum, Weak,
};
use smithay::wayland::compositor::with_states;

use crate::color::{AlphaMode, ChromaLocation, ColorRepresentation, SurfaceColorCached, YcbcrCoefficients, YcbcrRange};
use crate::state::State;

use cr_manager::WpColorRepresentationManagerV1 as Manager;
use cr_surface::WpColorRepresentationSurfaceV1 as CrSurface;

/// Registers the `wp_color_representation_manager_v1` global (v1).
pub fn create_global(dh: &DisplayHandle) {
    dh.create_global::<State, Manager, ()>(1, ());
}

#[derive(Default)]
struct SurfaceCrMarker(Mutex<bool>);

pub struct CrSurfaceData {
    surface: Weak<WlSurface>,
}

impl GlobalDispatch<Manager, ()> for State {
    fn bind(
        _state: &mut State,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<Manager>,
        _data: &(),
        init: &mut DataInit<'_, State>,
    ) {
        let m = init.init(resource, ());
        m.supported_alpha_mode(cr_surface::AlphaMode::PremultipliedElectrical);
        m.supported_alpha_mode(cr_surface::AlphaMode::PremultipliedOptical);
        m.supported_alpha_mode(cr_surface::AlphaMode::Straight);

        for coeffs in [
            cr_surface::Coefficients::Identity,
            cr_surface::Coefficients::Bt709,
            cr_surface::Coefficients::Bt601,
            cr_surface::Coefficients::Bt2020,
        ] {
            m.supported_coefficients_and_ranges(coeffs, cr_surface::Range::Full);
            m.supported_coefficients_and_ranges(coeffs, cr_surface::Range::Limited);
        }
        m.done();
    }
}

impl Dispatch<Manager, ()> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        manager: &Manager,
        request: cr_manager::Request,
        _data: &(),
        _dh: &DisplayHandle,
        init: &mut DataInit<'_, State>,
    ) {
        match request {
            cr_manager::Request::Destroy => {}
            cr_manager::Request::GetSurface { id, surface } => {
                let already = with_states(&surface, |s| {
                    let m = s.data_map.get_or_insert_threadsafe(SurfaceCrMarker::default);
                    let mut taken = m.0.lock().unwrap();
                    if *taken {
                        true
                    } else {
                        *taken = true;
                        false
                    }
                });
                if already {
                    manager.post_error(
                        cr_manager::Error::SurfaceExists,
                        "wp_color_representation_surface_v1 already exists for this surface",
                    );
                    init.init(id, CrSurfaceData { surface: surface.downgrade() });
                    return;
                }
                init.init(id, CrSurfaceData { surface: surface.downgrade() });
            }
            _ => {}
        }
    }
}

impl Dispatch<CrSurface, CrSurfaceData> for State {
    fn request(
        _state: &mut State,
        _client: &Client,
        resource: &CrSurface,
        request: cr_surface::Request,
        data: &CrSurfaceData,
        _dh: &DisplayHandle,
        _init: &mut DataInit<'_, State>,
    ) {
        match request {
            cr_surface::Request::Destroy => {
                clear_surface_cr(&data.surface);
            }
            cr_surface::Request::SetAlphaMode { alpha_mode } => {
                let Ok(surface) = data.surface.upgrade() else {
                    resource.post_error(cr_surface::Error::Inert, "wl_surface has been destroyed");
                    return;
                };
                let mode = match alpha_mode {
                    WEnum::Value(cr_surface::AlphaMode::PremultipliedElectrical) => AlphaMode::PremultipliedElectrical,
                    WEnum::Value(cr_surface::AlphaMode::PremultipliedOptical) => AlphaMode::PremultipliedOptical,
                    WEnum::Value(cr_surface::AlphaMode::Straight) => AlphaMode::Straight,
                    _ => {
                        resource.post_error(cr_surface::Error::AlphaMode, "unsupported alpha mode");
                        return;
                    }
                };
                with_states(&surface, |states| {
                    states.cached_state.get::<SurfaceColorCached>().pending().representation.alpha_mode = mode;
                });
            }
            cr_surface::Request::SetCoefficientsAndRange { coefficients, range } => {
                let Ok(surface) = data.surface.upgrade() else {
                    resource.post_error(cr_surface::Error::Inert, "wl_surface has been destroyed");
                    return;
                };
                let c = match coefficients {
                    WEnum::Value(cr_surface::Coefficients::Identity) => YcbcrCoefficients::Identity,
                    WEnum::Value(cr_surface::Coefficients::Bt709) => YcbcrCoefficients::Bt709,
                    WEnum::Value(cr_surface::Coefficients::Bt601) => YcbcrCoefficients::Bt601,
                    WEnum::Value(cr_surface::Coefficients::Bt2020) => YcbcrCoefficients::Bt2020,
                    _ => {
                        resource.post_error(cr_surface::Error::Coefficients, "unsupported matrix coefficients");
                        return;
                    }
                };
                let r = match range {
                    WEnum::Value(cr_surface::Range::Full) => YcbcrRange::Full,
                    WEnum::Value(cr_surface::Range::Limited) => YcbcrRange::Limited,
                    _ => {
                        resource.post_error(cr_surface::Error::Coefficients, "unsupported colour range");
                        return;
                    }
                };
                with_states(&surface, |states| {
                    let mut cached = states.cached_state.get::<SurfaceColorCached>();
                    let pending = &mut cached.pending().representation;
                    pending.coefficients = c;
                    pending.range = r;
                });
            }
            cr_surface::Request::SetChromaLocation { chroma_location } => {
                let Ok(surface) = data.surface.upgrade() else {
                    resource.post_error(cr_surface::Error::Inert, "wl_surface has been destroyed");
                    return;
                };
                let loc = match chroma_location {
                    WEnum::Value(cr_surface::ChromaLocation::Type0) => ChromaLocation::Type0,
                    WEnum::Value(cr_surface::ChromaLocation::Type1) => ChromaLocation::Type1,
                    WEnum::Value(cr_surface::ChromaLocation::Type2) => ChromaLocation::Type2,
                    WEnum::Value(cr_surface::ChromaLocation::Type3) => ChromaLocation::Type3,
                    WEnum::Value(cr_surface::ChromaLocation::Type4) => ChromaLocation::Type4,
                    WEnum::Value(cr_surface::ChromaLocation::Type5) => ChromaLocation::Type5,
                    _ => {
                        resource.post_error(cr_surface::Error::ChromaLocation, "unsupported chroma location");
                        return;
                    }
                };
                with_states(&surface, |states| {
                    states.cached_state.get::<SurfaceColorCached>().pending().representation.chroma_location = loc;
                });
            }
            _ => {}
        }
    }

    fn destroyed(
        _state: &mut State,
        _client: smithay::reexports::wayland_server::backend::ClientId,
        _resource: &CrSurface,
        data: &CrSurfaceData,
    ) {
        clear_surface_cr(&data.surface);
    }
}

fn clear_surface_cr(surface: &Weak<WlSurface>) {
    if let Ok(wl) = surface.upgrade() {
        with_states(&wl, |states| {
            if let Some(m) = states.data_map.get::<SurfaceCrMarker>() {
                *m.0.lock().unwrap() = false;
            }
            states.cached_state.get::<SurfaceColorCached>().pending().representation = ColorRepresentation::default();
        });
    }
}
