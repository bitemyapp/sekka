//! Helpers for handling the xwayland shell protocol
//!
//! # Example
//!
//! ```
//! use smithay::wayland::xwayland_shell::{
//!     XWaylandShellHandler,
//!     XWaylandShellState,
//! };
//! use smithay::xwayland::xwm::{XwmId, X11Surface};
//!
//! # struct State;
//! # let mut display = wayland_server::Display::<State>::new().unwrap();
//! // Create the global:
//! XWaylandShellState::new::<State>(
//!     &display.handle(),
//! );
//! #
//! # use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
//! # use smithay::input::{Seat, SeatState, SeatHandler, pointer::CursorImageStatus};
//! # use smithay::backend::input::{InputTime, KeyState};
//! # use smithay::input::{
//! #   pointer::{PointerTarget, AxisFrame, MotionEvent, ButtonEvent, RelativeMotionEvent,
//! #             GestureSwipeBeginEvent, GestureSwipeUpdateEvent, GestureSwipeEndEvent,
//! #             GesturePinchBeginEvent, GesturePinchUpdateEvent, GesturePinchEndEvent,
//! #             GestureHoldBeginEvent, GestureHoldEndEvent},
//! #   keyboard::{KeyboardTarget, KeysymHandle, ModifiersState},
//! #   touch::{DownEvent, UpEvent, MotionEvent as TouchMotionEvent, ShapeEvent, OrientationEvent, TouchTarget, FrameMarker},
//! # };
//! # use smithay::utils::{IsAlive, Serial};
//! #
//! # #[derive(Debug, Clone, PartialEq)]
//! # struct Target;
//! # impl IsAlive for Target {
//! #   fn alive(&self) -> bool { true }
//! # }
//! # impl PointerTarget<State> for Target {
//! #   fn enter(&self, seat: &Seat<State>, data: &mut State, event: &MotionEvent) {}
//! #   fn motion(&self, seat: &Seat<State>, data: &mut State, event: &MotionEvent) {}
//! #   fn relative_motion(&self, seat: &Seat<State>, data: &mut State, event: &RelativeMotionEvent) {}
//! #   fn button(&self, seat: &Seat<State>, data: &mut State, event: &ButtonEvent) {}
//! #   fn axis(&self, seat: &Seat<State>, data: &mut State, frame: AxisFrame) {}
//! #   fn frame(&self, seat: &Seat<State>, data: &mut State) {}
//! #   fn leave(&self, seat: &Seat<State>, data: &mut State, serial: Serial, time: InputTime) {}
//! #   fn gesture_swipe_begin(&self, seat: &Seat<State>, data: &mut State, event: &GestureSwipeBeginEvent) {}
//! #   fn gesture_swipe_update(&self, seat: &Seat<State>, data: &mut State, event: &GestureSwipeUpdateEvent) {}
//! #   fn gesture_swipe_end(&self, seat: &Seat<State>, data: &mut State, event: &GestureSwipeEndEvent) {}
//! #   fn gesture_pinch_begin(&self, seat: &Seat<State>, data: &mut State, event: &GesturePinchBeginEvent) {}
//! #   fn gesture_pinch_update(&self, seat: &Seat<State>, data: &mut State, event: &GesturePinchUpdateEvent) {}
//! #   fn gesture_pinch_end(&self, seat: &Seat<State>, data: &mut State, event: &GesturePinchEndEvent) {}
//! #   fn gesture_hold_begin(&self, seat: &Seat<State>, data: &mut State, event: &GestureHoldBeginEvent) {}
//! #   fn gesture_hold_end(&self, seat: &Seat<State>, data: &mut State, event: &GestureHoldEndEvent) {}
//! # }
//! # impl KeyboardTarget<State> for Target {
//! #   fn enter(&self, seat: &Seat<State>, data: &mut State, keys: Vec<KeysymHandle<'_>>, serial: Serial) {}
//! #   fn leave(&self, seat: &Seat<State>, data: &mut State, serial: Serial) {}
//! #   fn key(
//! #       &self,
//! #       seat: &Seat<State>,
//! #       data: &mut State,
//! #       key: KeysymHandle<'_>,
//! #       state: KeyState,
//! #       serial: Serial,
//! #       time: InputTime,
//! #   ) {}
//! #   fn modifiers(&self, seat: &Seat<State>, data: &mut State, modifiers: ModifiersState, serial: Serial) {}
//! # }
//! # impl TouchTarget<State> for Target {
//! #   fn down(&self, seat: &Seat<State>, data: &mut State, event: &DownEvent) {}
//! #   fn up(&self, seat: &Seat<State>, data: &mut State, event: &UpEvent) {}
//! #   fn motion(&self, seat: &Seat<State>, data: &mut State, event: &TouchMotionEvent) {}
//! #   fn frame(&self, seat: &Seat<State>, data: &mut State, marker: FrameMarker) {}
//! #   fn cancel(&self, seat: &Seat<State>, data: &mut State, marker: FrameMarker) {}
//! #   fn shape(&self, seat: &Seat<State>, data: &mut State, event: &ShapeEvent) {}
//! #   fn orientation(&self, seat: &Seat<State>, data: &mut State, event: &OrientationEvent) {}
//! #   fn last_frame(&self, seat: &Seat<State>, data: &mut State) -> Option<FrameMarker> { unimplemented!() }
//! # }
//! # impl SeatHandler for State {
//! #     type KeyboardFocus = Target;
//! #     type PointerFocus = Target;
//! #     type TouchFocus = Target;
//! #     fn seat_state(&mut self) -> &mut SeatState<Self> { unreachable!() }
//! #     fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&Target>) {}
//! #     fn cursor_image(&mut self, seat: &Seat<Self>, image: CursorImageStatus) {}
//! # }
//!
//! impl XWaylandShellHandler for State {
//!     fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
//!         // Return a reference to the state we created earlier.
//!         todo!()
//!     }
//!
//!     fn surface_associated(&mut self, _xwm_id: XwmId, _surface: WlSurface, _window: X11Surface) {
//!         // Called when XWayland has associated an X11 window with a wl_surface.
//!         todo!()
//!     }
//! }
//!
//! #  use smithay::wayland::selection::SelectionTarget;
//! #  use smithay::xwayland::{XWayland, XWaylandEvent, X11Wm, XwmHandler, xwm::{ResizeEdge, Reorder}};
//! #  use smithay::utils::{Rectangle, Logical};
//! #  use std::os::unix::io::OwnedFd;
//! #  use std::process::Stdio;
//!
//! impl XwmHandler for State {
//!     fn xwm_state(&mut self, xwm: XwmId) -> &mut X11Wm {
//!         // ...
//! #       unreachable!()
//!     }
//!     fn new_window(&mut self, xwm: XwmId, window: X11Surface) { /* ... */ }
//!     fn new_override_redirect_window(&mut self, xwm: XwmId, window: X11Surface) { /* ... */ }
//!     fn map_window_request(&mut self, xwm: XwmId, window: X11Surface) { /* ... */ }
//!     fn mapped_override_redirect_window(&mut self, xwm: XwmId, window: X11Surface) { /* ... */ }
//!     fn unmapped_window(&mut self, xwm: XwmId, window: X11Surface) { /* ... */ }
//!     fn destroyed_window(&mut self, xwm: XwmId, window: X11Surface) { /* ... */ }
//!     fn configure_request(&mut self, xwm: XwmId, window: X11Surface, x: Option<i32>, y: Option<i32>, w: Option<u32>, h: Option<u32>, reorder: Option<Reorder>) { /* ... */ }
//!     fn configure_notify(&mut self, xwm: XwmId, window: X11Surface, geometry: Rectangle<i32, Logical>, above: Option<u32>) { /* ... */ }
//!     fn resize_request(&mut self, xwm: XwmId, window: X11Surface, button: u32, resize_edge: ResizeEdge) { /* ... */ }
//!     fn move_request(&mut self, xwm: XwmId, window: X11Surface, button: u32) { /* ... */ }
//!     fn send_selection(&mut self, xwm: XwmId, selection: SelectionTarget, mime_type: String, fd: OwnedFd) { /* ... */ }
//! }
//!
//! // implement Dispatch for your state.
//! smithay::delegate_dispatch2!(State);
//! ```

use tracing::{debug, warn};
use wayland_protocols::xwayland::shell::v1::server::{
    xwayland_shell_v1::{self, XwaylandShellV1},
    xwayland_surface_v1::{self, XwaylandSurfaceV1},
};
use wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
    backend::GlobalId,
    protocol::wl_surface::{self, WlSurface},
};

use crate::{
    input::SeatHandler,
    wayland::{Dispatch2, GlobalData, GlobalDispatch2, compositor},
    xwayland::{X11Surface, XWaylandClientData, XwmHandler, xwm::XwmId},
};

/// Symmetric cross-protocol pairing table for `WL_SURFACE_SERIAL` ↔ `xwayland_surface_v1.set_serial`.
///
/// Replaces the split `by_serial` + `unpaired_surfaces` maps with one source of truth
/// so arrival order (X11-first vs Wayland-first) is symmetric, `serial == 0` is rejected,
/// destruction hooks are installed at most once, and `DestroyNotify` prunes waiting entries.
#[allow(missing_docs)]
pub mod rendezvous {
    #![deny(clippy::wildcard_enum_match_arm)]

    use std::collections::{HashMap, hash_map::Entry};

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum PendingSlot<W, S> {
        WaitingForWayland(W),
        WaitingForX11(S),
    }

    /// Outcome of an X11 `WL_SURFACE_SERIAL` arrival.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum ArriveX11<S> {
        InvalidSerial,
        Pending,
        Matched(S),
    }

    /// Outcome of a Wayland `xwayland_surface_v1.set_serial` commit.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum ArriveWl<W> {
        InvalidSerial,
        /// First Wayland surface waiting on this serial: caller must register its destruction hook.
        PendingFirst,
        /// Replaced an already-waiting Wayland surface on the same serial (hook already exists or caller re-registers if distinct surface).
        ReplacedExisting,
        Matched(W),
    }

    /// Single-source-of-truth pairing table keyed by non-zero 64-bit serial.
    #[derive(Debug, Clone)]
    pub struct SerialRendezvous<W, S> {
        slots: HashMap<u64, PendingSlot<W, S>>,
    }

    impl<W, S> Default for SerialRendezvous<W, S> {
        fn default() -> Self {
            Self {
                slots: HashMap::new(),
            }
        }
    }

    impl<W, S> SerialRendezvous<W, S> {
        pub fn new() -> Self {
            Self::default()
        }

        /// Record an X11 window announcing `WL_SURFACE_SERIAL = serial`.
        pub fn arrive_x11(&mut self, serial: u64, window: W) -> ArriveX11<S> {
            if serial == 0 {
                return ArriveX11::InvalidSerial;
            }
            match self.slots.entry(serial) {
                Entry::Vacant(v) => {
                    v.insert(PendingSlot::WaitingForWayland(window));
                    ArriveX11::Pending
                }
                Entry::Occupied(mut o) => match o.get() {
                    PendingSlot::WaitingForX11(_) => {
                        let PendingSlot::WaitingForX11(surface) = o.remove() else {
                            unreachable!();
                        };
                        ArriveX11::Matched(surface)
                    }
                    PendingSlot::WaitingForWayland(_) => {
                        o.insert(PendingSlot::WaitingForWayland(window));
                        ArriveX11::Pending
                    }
                },
            }
        }

        /// Record a Wayland surface committing `set_serial(serial)`.
        pub fn arrive_wl(&mut self, serial: u64, surface: S) -> ArriveWl<W> {
            if serial == 0 {
                return ArriveWl::InvalidSerial;
            }
            match self.slots.entry(serial) {
                Entry::Vacant(v) => {
                    v.insert(PendingSlot::WaitingForX11(surface));
                    ArriveWl::PendingFirst
                }
                Entry::Occupied(mut o) => match o.get() {
                    PendingSlot::WaitingForWayland(_) => {
                        let PendingSlot::WaitingForWayland(window) = o.remove() else {
                            unreachable!();
                        };
                        ArriveWl::Matched(window)
                    }
                    PendingSlot::WaitingForX11(_) => {
                        o.insert(PendingSlot::WaitingForX11(surface));
                        ArriveWl::ReplacedExisting
                    }
                },
            }
        }

        /// Cancel a pending X11 entry (e.g. on `DestroyNotify` before pairing).
        pub fn cancel_x11(&mut self, serial: u64) {
            if let Entry::Occupied(o) = self.slots.entry(serial) {
                if matches!(o.get(), PendingSlot::WaitingForWayland(_)) {
                    o.remove();
                }
            }
        }

        /// Cancel a pending Wayland entry (on `wl_surface` destruction), only
        /// if the currently waiting surface satisfies `matches`.
        pub fn cancel_wl_if(&mut self, serial: u64, matches: impl FnOnce(&S) -> bool) {
            if let Entry::Occupied(o) = self.slots.entry(serial) {
                if matches!(o.get(), PendingSlot::WaitingForX11(s) if matches(s)) {
                    o.remove();
                }
            }
        }

        /// Drop all pending slots (called when Xwayland exits/crashes so stale
        /// serials from a dead X server can never pair with a restarted server).
        pub fn clear(&mut self) {
            self.slots.clear();
        }

        /// Look up a waiting Wayland surface for `serial`, if any.
        pub fn waiting_surface(&self, serial: u64) -> Option<&S> {
            match self.slots.get(&serial) {
                Some(PendingSlot::WaitingForX11(s)) => Some(s),
                Some(PendingSlot::WaitingForWayland(_)) | None => None,
            }
        }

        #[cfg(test)]
        pub fn len(&self) -> usize {
            self.slots.len()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn pairs_x11_then_wl_symmetrically() {
            let mut r = SerialRendezvous::<u32, &'static str>::new();
            assert_eq!(r.arrive_x11(42, 0x100), ArriveX11::Pending);
            assert_eq!(r.arrive_wl(42, "surf"), ArriveWl::Matched(0x100));
            assert_eq!(r.len(), 0);
        }

        #[test]
        fn pairs_wl_then_x11_symmetrically() {
            let mut r = SerialRendezvous::<u32, &'static str>::new();
            assert_eq!(r.arrive_wl(42, "surf"), ArriveWl::PendingFirst);
            assert_eq!(r.waiting_surface(42), Some(&"surf"));
            assert_eq!(r.arrive_x11(42, 0x100), ArriveX11::Matched("surf"));
            assert_eq!(r.len(), 0);
        }

        #[test]
        fn rejects_zero_serial_and_prunes_on_cancel() {
            let mut r = SerialRendezvous::<u32, &'static str>::new();
            assert_eq!(r.arrive_x11(0, 1), ArriveX11::InvalidSerial);
            assert_eq!(r.arrive_wl(0, "s"), ArriveWl::InvalidSerial);
            assert_eq!(r.arrive_x11(7, 9), ArriveX11::Pending);
            r.cancel_x11(7);
            assert_eq!(r.len(), 0);
        }
    }
}

use self::rendezvous::{ArriveWl, ArriveX11, SerialRendezvous};

/// The role for an xwayland-associated surface.
pub const XWAYLAND_SHELL_ROLE: &str = "xwayland_shell";

const VERSION: u32 = 1;

/// The global for the xwayland shell protocol.
#[derive(Debug, Clone)]
pub struct XWaylandShellState {
    global: GlobalId,
    rendezvous: SerialRendezvous<u32, WlSurface>,
}

impl XWaylandShellState {
    /// Registers a new [XwaylandShellV1] global. Only XWayland clients will be
    /// able to bind it.
    pub fn new<D>(display: &DisplayHandle) -> Self
    where
        D: GlobalDispatch<XwaylandShellV1, GlobalData>,
        D: Dispatch<XwaylandShellV1, GlobalData>,
        D: Dispatch<XwaylandSurfaceV1, XWaylandSurfaceUserData>,
        D: 'static,
    {
        let global = display.create_global::<D, XwaylandShellV1, _>(VERSION, GlobalData);
        Self {
            global,
            rendezvous: SerialRendezvous::new(),
        }
    }

    /// Retrieve a handle for the [XwaylandShellV1] global.
    pub fn global(&self) -> GlobalId {
        self.global.clone()
    }

    /// Retrieves the waiting surface for a given serial.
    pub fn surface_for_serial(&self, serial: u64) -> Option<WlSurface> {
        self.rendezvous.waiting_surface(serial).cloned()
    }

    /// Clears all pending serial pairings (must be called when Xwayland crashes
    /// or restarts so stale X11 serials cannot pair with the new server).
    pub fn clear(&mut self) {
        self.rendezvous.clear();
    }

    pub(crate) fn arrive_x11(&mut self, serial: u64, window: u32) -> ArriveX11<WlSurface> {
        self.rendezvous.arrive_x11(serial, window)
    }

    pub(crate) fn cancel_x11(&mut self, serial: u64) {
        self.rendezvous.cancel_x11(serial);
    }
}

/// Userdata for an xwayland shell surface.
#[derive(Debug, Clone)]
pub struct XWaylandSurfaceUserData {
    pub(crate) wl_surface: wl_surface::WlSurface,
}

/// Handler for the xwayland shell protocol.
pub trait XWaylandShellHandler {
    /// Retrieves the global state.
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState;

    /// An X11 window has been associated with a wayland surface. This doesn't
    /// take effect until the wl_surface is committed.
    fn surface_associated(&mut self, xwm: XwmId, wl_surface: wl_surface::WlSurface, surface: X11Surface) {
        let _ = (xwm, wl_surface, surface);
    }
}

/// Represents a pending X11 serial, used to associate X11 windows with wayland
/// surfaces.
#[derive(Debug, Default, Clone, Copy)]
pub struct XWaylandShellCachedState {
    /// The serial of the matching X11 window.
    pub serial: Option<u64>,
    /// One-shot pending serial consumed on the single commit after `set_serial`,
    /// preventing `serial_commit_hook` from re-firing on every subsequent frame.
    pending_association: Option<u64>,
}

impl compositor::Cacheable for XWaylandShellCachedState {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        Self {
            serial: self.serial,
            pending_association: None,
        }
    }

    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        if self.serial.is_some() {
            into.serial = self.serial;
        }
        into.pending_association = None;
    }
}

impl<D> GlobalDispatch2<XwaylandShellV1, D> for GlobalData
where
    D: Dispatch<XwaylandShellV1, GlobalData>,
    D: 'static,
{
    fn bind(
        &self,
        _state: &mut D,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<XwaylandShellV1>,
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(resource, GlobalData);
    }

    fn can_view(&self, client: &Client) -> bool {
        client.get_data::<XWaylandClientData>().is_some()
    }
}

impl<D> Dispatch2<XwaylandShellV1, D> for GlobalData
where
    D: Dispatch<XwaylandSurfaceV1, XWaylandSurfaceUserData>,
    D: XWaylandShellHandler + XwmHandler + SeatHandler,
    D: 'static,
{
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        resource: &XwaylandShellV1,
        request: <XwaylandShellV1 as Resource>::Request,
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            xwayland_shell_v1::Request::GetXwaylandSurface { id, surface } => {
                if compositor::give_role(&surface, XWAYLAND_SHELL_ROLE).is_err() {
                    resource.post_error(xwayland_shell_v1::Error::Role, "Surface already has a role.");
                    return;
                }

                compositor::add_pre_commit_hook::<D, _>(&surface, serial_commit_hook);

                data_init.init(id, XWaylandSurfaceUserData { wl_surface: surface });
                // We call the handler callback once the serial is set.
            }
            xwayland_shell_v1::Request::Destroy => {
                // The child objects created via this interface are unaffected.
            }
            _ => unreachable!(),
        }
    }
}

impl<D> Dispatch2<XwaylandSurfaceV1, D> for XWaylandSurfaceUserData
where
    D: XWaylandShellHandler,
    D: 'static,
    D: XwmHandler,
{
    fn request(
        &self,
        _state: &mut D,
        _client: &Client,
        _resource: &XwaylandSurfaceV1,
        request: <XwaylandSurfaceV1 as Resource>::Request,
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            // In order to match a WlSurface to an X11 window, we need to match a Serial sent both to the X11 window and the WlSurface.
            // This can happen in any order so we need to store the Serial until we have both.
            xwayland_surface_v1::Request::SetSerial { serial_lo, serial_hi } => {
                let serial = u64::from(serial_lo) | (u64::from(serial_hi) << 32);
                if serial == 0 {
                    warn!("Ignoring xwayland_surface_v1.set_serial with zero serial");
                    return;
                }

                // Set the serial on the pending state of surface (one-shot association).
                compositor::with_states(&self.wl_surface, |states| {
                    let mut guard = states.cached_state.get::<XWaylandShellCachedState>();
                    let pending = guard.pending();
                    pending.serial = Some(serial);
                    pending.pending_association = Some(serial);
                });
            }
            xwayland_surface_v1::Request::Destroy => {
                // Any already existing associations are unaffected.
            }
            _ => unreachable!(),
        }
    }
}

fn serial_commit_hook<D: XWaylandShellHandler + XwmHandler + SeatHandler + 'static>(
    state: &mut D,
    _dh: &DisplayHandle,
    surface: &WlSurface,
) {
    // Consume the one-shot association serial so subsequent frame commits do not
    // re-run pairing or leak destruction hooks.
    let Some(serial) = compositor::with_states(surface, |states| {
        states
            .cached_state
            .get::<XWaylandShellCachedState>()
            .pending()
            .pending_association
            .take()
    }) else {
        return;
    };

    let Some(client) = surface.client() else {
        return;
    };
    let Some(xwm_id) = client
        .get_data::<XWaylandClientData>()
        .and_then(|data| data.user_data().get::<XwmId>())
        .copied()
    else {
        return;
    };

    match XWaylandShellHandler::xwayland_shell_state(state)
        .rendezvous
        .arrive_wl(serial, surface.clone())
    {
        ArriveWl::InvalidSerial => {}
        ArriveWl::Matched(window) => {
            let xsurface = {
                let xwm = XwmHandler::xwm_state(state, xwm_id);
                xwm.windows
                    .iter()
                    .find(|x| x.window_id() == window || x.mapped_window_id() == Some(window))
                    .cloned()
            };
            if let Some(xsurface) = xsurface {
                debug!(
                    window = xsurface.window_id(),
                    wl_surface = ?surface.id().protocol_id(),
                    "associated X11 window to wl_surface in commit hook",
                );
                xsurface.set_wl_surface(state, Some(surface.clone()));
                XWaylandShellHandler::surface_associated(state, xwm_id, surface.clone(), xsurface);
            } else {
                warn!(
                    window,
                    wl_surface = ?surface.id().protocol_id(),
                    "Unknown X11 window associated to wl_surface in commit hook"
                );
            }
        }
        ArriveWl::PendingFirst | ArriveWl::ReplacedExisting => {
            let expected = surface.clone();
            compositor::add_destruction_hook::<D, _>(surface, move |state, _| {
                XWaylandShellHandler::xwayland_shell_state(state)
                    .rendezvous
                    .cancel_wl_if(serial, |s| s == &expected);
            });
        }
    }
}
