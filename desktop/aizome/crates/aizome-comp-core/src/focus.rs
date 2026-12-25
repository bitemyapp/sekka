//! The seat's focus target: a Wayland surface or an X11 window (`X11Surface`).
//!
//! Having `Focus::X11(X11Surface)` lets Smithay's `X11Surface` implementations
//! of `KeyboardTarget`, `PointerTarget`, `TouchTarget`, and `DndFocus` drive
//! X11 input focus (`WM_TAKE_FOCUS`, `_NET_ACTIVE_WINDOW`), focus release,
//! and bidirectional XDND automatically.

use std::borrow::Cow;
use std::sync::Arc;

use smithay::backend::input::{InputTime, KeyState, TabletToolDescriptor};
use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::desktop::{
    LayerSurface, PopupKeyboardGrab, PopupKind, PopupUngrabStrategy, WindowSurfaceType, layer_map_for_output,
};
use smithay::input::Seat;
use smithay::input::dnd::{DndFocus, OfferData, Source};
use smithay::input::keyboard::{KeyboardTarget, KeysymHandle, ModifiersState};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent,
    GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData,
    MotionEvent, PointerGrab, PointerInnerHandle, PointerTarget, RelativeMotionEvent,
};
use smithay::input::tablet::{Tablet, tool as tablet_tool};
use smithay::input::touch::{
    DownEvent, FrameMarker, MotionEvent as TouchMotionEvent, OrientationEvent, ShapeEvent, TouchTarget, UpEvent,
};
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource};
use smithay::utils::{IsAlive, Logical, Point, SERIAL_COUNTER, Serial};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::selection::data_device::WlOfferData;
use smithay::wayland::shell::wlr_layer::{KeyboardInteractivity, Layer};
use smithay::xwayland::X11Surface;
use smithay::xwayland::xwm::XwmOfferData;

use crate::state::{Aizome, State};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Focus {
    Wayland(WlSurface),
    X11(X11Surface),
}

impl Focus {
    pub fn wl_surface_owned(&self) -> Option<WlSurface> {
        match self {
            Focus::Wayland(s) => Some(s.clone()),
            Focus::X11(x) => x.wl_surface(),
        }
    }

    pub fn is_wl_surface(&self, surface: &WlSurface) -> bool {
        match self {
            Focus::Wayland(s) => s == surface,
            Focus::X11(x) => x.wl_surface().as_ref() == Some(surface),
        }
    }

    pub fn x11_surface(&self) -> Option<&X11Surface> {
        match self {
            Focus::X11(x) => Some(x),
            Focus::Wayland(_) => None,
        }
    }
}

impl From<WlSurface> for Focus {
    fn from(s: WlSurface) -> Focus {
        Focus::Wayland(s)
    }
}

impl From<&WlSurface> for Focus {
    fn from(s: &WlSurface) -> Focus {
        Focus::Wayland(s.clone())
    }
}

impl From<X11Surface> for Focus {
    fn from(x: X11Surface) -> Focus {
        Focus::X11(x)
    }
}

impl From<PopupKind> for Focus {
    fn from(p: PopupKind) -> Focus {
        Focus::Wayland(p.wl_surface().clone())
    }
}

impl IsAlive for Focus {
    fn alive(&self) -> bool {
        match self {
            Focus::Wayland(s) => s.alive(),
            Focus::X11(x) => x.alive(),
        }
    }
}

impl WaylandFocus for Focus {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        match self {
            Focus::Wayland(s) => Some(Cow::Borrowed(s)),
            Focus::X11(x) => x.wl_surface().map(Cow::Owned),
        }
    }

    fn same_client_as(&self, object_id: &ObjectId) -> bool {
        match self {
            Focus::Wayland(s) => s.id().same_client_as(object_id),
            Focus::X11(x) => x.same_client_as(object_id),
        }
    }
}

impl KeyboardTarget<State> for Focus {
    fn enter(&self, seat: &Seat<State>, data: &mut State, keys: Vec<KeysymHandle<'_>>, serial: Serial) {
        match self {
            Focus::Wayland(s) => KeyboardTarget::enter(s, seat, data, keys, serial),
            Focus::X11(x) => KeyboardTarget::enter(x, seat, data, keys, serial),
        }
    }
    fn leave(&self, seat: &Seat<State>, data: &mut State, serial: Serial) {
        match self {
            Focus::Wayland(s) => KeyboardTarget::leave(s, seat, data, serial),
            Focus::X11(x) => KeyboardTarget::leave(x, seat, data, serial),
        }
    }
    fn key(
        &self,
        seat: &Seat<State>,
        data: &mut State,
        key: KeysymHandle<'_>,
        state: KeyState,
        serial: Serial,
        time: InputTime,
    ) {
        match self {
            Focus::Wayland(s) => KeyboardTarget::key(s, seat, data, key, state, serial, time),
            Focus::X11(x) => KeyboardTarget::key(x, seat, data, key, state, serial, time),
        }
    }
    fn modifiers(&self, seat: &Seat<State>, data: &mut State, modifiers: ModifiersState, serial: Serial) {
        match self {
            Focus::Wayland(s) => KeyboardTarget::modifiers(s, seat, data, modifiers, serial),
            Focus::X11(x) => KeyboardTarget::modifiers(x, seat, data, modifiers, serial),
        }
    }
}

impl PointerTarget<State> for Focus {
    fn enter(&self, seat: &Seat<State>, data: &mut State, event: &MotionEvent) {
        data.az.pointer_sent = Some((self.clone(), event.location));
        match self {
            Focus::Wayland(s) => PointerTarget::enter(s, seat, data, event),
            Focus::X11(x) => PointerTarget::enter(x, seat, data, event),
        }
    }
    fn motion(&self, seat: &Seat<State>, data: &mut State, event: &MotionEvent) {
        // Skip redundant motion events when neither the focused surface nor
        // the surface-local position changed (such as the press-time focus
        // refresh in `State::pointer_button`). Real focus/origin changes
        // under a stationary pointer (#177) still enter or update coordinates.
        match &mut data.az.pointer_sent {
            Some((focus, location)) if focus == self => {
                if *location == event.location {
                    return;
                }
                *location = event.location;
            }
            sent => *sent = Some((self.clone(), event.location)),
        }
        match self {
            Focus::Wayland(s) => PointerTarget::motion(s, seat, data, event),
            Focus::X11(x) => PointerTarget::motion(x, seat, data, event),
        }
    }
    fn relative_motion(&self, seat: &Seat<State>, data: &mut State, event: &RelativeMotionEvent) {
        match self {
            Focus::Wayland(s) => PointerTarget::relative_motion(s, seat, data, event),
            Focus::X11(x) => PointerTarget::relative_motion(x, seat, data, event),
        }
    }
    fn button(&self, seat: &Seat<State>, data: &mut State, event: &ButtonEvent) {
        match self {
            Focus::Wayland(s) => PointerTarget::button(s, seat, data, event),
            Focus::X11(x) => PointerTarget::button(x, seat, data, event),
        }
    }
    fn axis(&self, seat: &Seat<State>, data: &mut State, frame: AxisFrame) {
        match self {
            Focus::Wayland(s) => PointerTarget::axis(s, seat, data, frame),
            Focus::X11(x) => PointerTarget::axis(x, seat, data, frame),
        }
    }
    fn frame(&self, seat: &Seat<State>, data: &mut State) {
        match self {
            Focus::Wayland(s) => PointerTarget::frame(s, seat, data),
            Focus::X11(x) => PointerTarget::frame(x, seat, data),
        }
    }
    fn gesture_swipe_begin(&self, seat: &Seat<State>, data: &mut State, event: &GestureSwipeBeginEvent) {
        match self {
            Focus::Wayland(s) => PointerTarget::gesture_swipe_begin(s, seat, data, event),
            Focus::X11(x) => PointerTarget::gesture_swipe_begin(x, seat, data, event),
        }
    }
    fn gesture_swipe_update(&self, seat: &Seat<State>, data: &mut State, event: &GestureSwipeUpdateEvent) {
        match self {
            Focus::Wayland(s) => PointerTarget::gesture_swipe_update(s, seat, data, event),
            Focus::X11(x) => PointerTarget::gesture_swipe_update(x, seat, data, event),
        }
    }
    fn gesture_swipe_end(&self, seat: &Seat<State>, data: &mut State, event: &GestureSwipeEndEvent) {
        match self {
            Focus::Wayland(s) => PointerTarget::gesture_swipe_end(s, seat, data, event),
            Focus::X11(x) => PointerTarget::gesture_swipe_end(x, seat, data, event),
        }
    }
    fn gesture_pinch_begin(&self, seat: &Seat<State>, data: &mut State, event: &GesturePinchBeginEvent) {
        match self {
            Focus::Wayland(s) => PointerTarget::gesture_pinch_begin(s, seat, data, event),
            Focus::X11(x) => PointerTarget::gesture_pinch_begin(x, seat, data, event),
        }
    }
    fn gesture_pinch_update(&self, seat: &Seat<State>, data: &mut State, event: &GesturePinchUpdateEvent) {
        match self {
            Focus::Wayland(s) => PointerTarget::gesture_pinch_update(s, seat, data, event),
            Focus::X11(x) => PointerTarget::gesture_pinch_update(x, seat, data, event),
        }
    }
    fn gesture_pinch_end(&self, seat: &Seat<State>, data: &mut State, event: &GesturePinchEndEvent) {
        match self {
            Focus::Wayland(s) => PointerTarget::gesture_pinch_end(s, seat, data, event),
            Focus::X11(x) => PointerTarget::gesture_pinch_end(x, seat, data, event),
        }
    }
    fn gesture_hold_begin(&self, seat: &Seat<State>, data: &mut State, event: &GestureHoldBeginEvent) {
        match self {
            Focus::Wayland(s) => PointerTarget::gesture_hold_begin(s, seat, data, event),
            Focus::X11(x) => PointerTarget::gesture_hold_begin(x, seat, data, event),
        }
    }
    fn gesture_hold_end(&self, seat: &Seat<State>, data: &mut State, event: &GestureHoldEndEvent) {
        match self {
            Focus::Wayland(s) => PointerTarget::gesture_hold_end(s, seat, data, event),
            Focus::X11(x) => PointerTarget::gesture_hold_end(x, seat, data, event),
        }
    }
    fn leave(&self, seat: &Seat<State>, data: &mut State, serial: Serial, time: InputTime) {
        if data.az.pointer_sent.as_ref().is_some_and(|(focus, _)| focus == self) {
            data.az.pointer_sent = None;
        }
        match self {
            Focus::Wayland(s) => PointerTarget::leave(s, seat, data, serial, time),
            Focus::X11(x) => PointerTarget::leave(x, seat, data, serial, time),
        }
    }
}

impl TouchTarget<State> for Focus {
    fn down(&self, seat: &Seat<State>, data: &mut State, event: &DownEvent) {
        match self {
            Focus::Wayland(s) => TouchTarget::down(s, seat, data, event),
            Focus::X11(x) => TouchTarget::down(x, seat, data, event),
        }
    }
    fn up(&self, seat: &Seat<State>, data: &mut State, event: &UpEvent) {
        match self {
            Focus::Wayland(s) => TouchTarget::up(s, seat, data, event),
            Focus::X11(x) => TouchTarget::up(x, seat, data, event),
        }
    }
    fn motion(&self, seat: &Seat<State>, data: &mut State, event: &TouchMotionEvent) {
        match self {
            Focus::Wayland(s) => TouchTarget::motion(s, seat, data, event),
            Focus::X11(x) => TouchTarget::motion(x, seat, data, event),
        }
    }
    fn frame(&self, seat: &Seat<State>, data: &mut State, marker: FrameMarker) {
        match self {
            Focus::Wayland(s) => TouchTarget::frame(s, seat, data, marker),
            Focus::X11(x) => TouchTarget::frame(x, seat, data, marker),
        }
    }
    fn cancel(&self, seat: &Seat<State>, data: &mut State, marker: FrameMarker) {
        match self {
            Focus::Wayland(s) => TouchTarget::cancel(s, seat, data, marker),
            Focus::X11(x) => TouchTarget::cancel(x, seat, data, marker),
        }
    }
    fn shape(&self, seat: &Seat<State>, data: &mut State, event: &ShapeEvent) {
        match self {
            Focus::Wayland(s) => TouchTarget::shape(s, seat, data, event),
            Focus::X11(x) => TouchTarget::shape(x, seat, data, event),
        }
    }
    fn orientation(&self, seat: &Seat<State>, data: &mut State, event: &OrientationEvent) {
        match self {
            Focus::Wayland(s) => TouchTarget::orientation(s, seat, data, event),
            Focus::X11(x) => TouchTarget::orientation(x, seat, data, event),
        }
    }
    fn last_frame(&self, seat: &Seat<State>, data: &mut State) -> Option<FrameMarker> {
        match self {
            Focus::Wayland(s) => TouchTarget::last_frame(s, seat, data),
            Focus::X11(x) => TouchTarget::last_frame(x, seat, data),
        }
    }
}

impl tablet_tool::TabletToolTarget<State> for Focus {
    fn proximity_in(
        &self,
        seat: &Seat<State>,
        data: &mut State,
        tool_descriptor: &TabletToolDescriptor,
        tablet: &Tablet,
        serial: Serial,
    ) {
        match self {
            Focus::Wayland(s) => tablet_tool::TabletToolTarget::proximity_in(s, seat, data, tool_descriptor, tablet, serial),
            Focus::X11(x) => tablet_tool::TabletToolTarget::proximity_in(x, seat, data, tool_descriptor, tablet, serial),
        }
    }
    fn proximity_out(&self, seat: &Seat<State>, data: &mut State, tool_descriptor: &TabletToolDescriptor) {
        match self {
            Focus::Wayland(s) => tablet_tool::TabletToolTarget::proximity_out(s, seat, data, tool_descriptor),
            Focus::X11(x) => tablet_tool::TabletToolTarget::proximity_out(x, seat, data, tool_descriptor),
        }
    }
    fn down(
        &self,
        seat: &Seat<State>,
        data: &mut State,
        tool_descriptor: &TabletToolDescriptor,
        event: &tablet_tool::DownEvent,
    ) {
        match self {
            Focus::Wayland(s) => tablet_tool::TabletToolTarget::down(s, seat, data, tool_descriptor, event),
            Focus::X11(x) => tablet_tool::TabletToolTarget::down(x, seat, data, tool_descriptor, event),
        }
    }
    fn up(
        &self,
        seat: &Seat<State>,
        data: &mut State,
        tool_descriptor: &TabletToolDescriptor,
        event: &tablet_tool::UpEvent,
    ) {
        match self {
            Focus::Wayland(s) => tablet_tool::TabletToolTarget::up(s, seat, data, tool_descriptor, event),
            Focus::X11(x) => tablet_tool::TabletToolTarget::up(x, seat, data, tool_descriptor, event),
        }
    }
    fn motion(
        &self,
        seat: &Seat<State>,
        data: &mut State,
        tool_descriptor: &TabletToolDescriptor,
        event: &tablet_tool::MotionEvent,
    ) {
        match self {
            Focus::Wayland(s) => tablet_tool::TabletToolTarget::motion(s, seat, data, tool_descriptor, event),
            Focus::X11(x) => tablet_tool::TabletToolTarget::motion(x, seat, data, tool_descriptor, event),
        }
    }
    fn axis(
        &self,
        seat: &Seat<State>,
        data: &mut State,
        tool_descriptor: &TabletToolDescriptor,
        frame: tablet_tool::AxisFrame,
    ) {
        match self {
            Focus::Wayland(s) => tablet_tool::TabletToolTarget::axis(s, seat, data, tool_descriptor, frame),
            Focus::X11(x) => tablet_tool::TabletToolTarget::axis(x, seat, data, tool_descriptor, frame),
        }
    }
    fn button(
        &self,
        seat: &Seat<State>,
        data: &mut State,
        tool_descriptor: &TabletToolDescriptor,
        event: &tablet_tool::ButtonEvent,
    ) {
        match self {
            Focus::Wayland(s) => tablet_tool::TabletToolTarget::button(s, seat, data, tool_descriptor, event),
            Focus::X11(x) => tablet_tool::TabletToolTarget::button(x, seat, data, tool_descriptor, event),
        }
    }
    fn frame(
        &self,
        seat: &Seat<State>,
        data: &mut State,
        tool_descriptor: &TabletToolDescriptor,
        time: InputTime,
    ) {
        match self {
            Focus::Wayland(s) => tablet_tool::TabletToolTarget::frame(s, seat, data, tool_descriptor, time),
            Focus::X11(x) => tablet_tool::TabletToolTarget::frame(x, seat, data, tool_descriptor, time),
        }
    }
}

/// Active DnD offer data for either a Wayland or an X11 target.
pub enum AizomeOfferData<S: Source> {
    Wayland(WlOfferData<S>),
    X11(XwmOfferData<S>),
}

impl<S: Source> OfferData for AizomeOfferData<S> {
    fn disable(&self) {
        match self {
            AizomeOfferData::Wayland(o) => o.disable(),
            AizomeOfferData::X11(o) => o.disable(),
        }
    }
    fn drop(&self) {
        match self {
            AizomeOfferData::Wayland(o) => o.drop(),
            AizomeOfferData::X11(o) => o.drop(),
        }
    }
    fn validated(&self) -> bool {
        match self {
            AizomeOfferData::Wayland(o) => o.validated(),
            AizomeOfferData::X11(o) => o.validated(),
        }
    }
}

impl DndFocus<State> for Focus {
    type OfferData<S: Source> = AizomeOfferData<S>;

    fn enter<S: Source>(
        &self,
        data: &mut State,
        dh: &DisplayHandle,
        source: Arc<S>,
        seat: &Seat<State>,
        location: Point<f64, Logical>,
        serial: &Serial,
    ) -> Option<Self::OfferData<S>> {
        match self {
            Focus::Wayland(s) => {
                DndFocus::enter(s, data, dh, source, seat, location, serial).map(AizomeOfferData::Wayland)
            }
            Focus::X11(x) => DndFocus::enter(x, data, dh, source, seat, location, serial).map(AizomeOfferData::X11),
        }
    }

    fn motion<S: Source>(
        &self,
        data: &mut State,
        offer: Option<&mut Self::OfferData<S>>,
        seat: &Seat<State>,
        location: Point<f64, Logical>,
        time: InputTime,
    ) {
        match (self, offer) {
            (Focus::Wayland(s), Some(AizomeOfferData::Wayland(o))) => {
                DndFocus::motion(s, data, Some(o), seat, location, time);
            }
            (Focus::Wayland(s), None) => DndFocus::motion::<S>(s, data, None, seat, location, time),
            (Focus::X11(x), Some(AizomeOfferData::X11(o))) => {
                DndFocus::motion(x, data, Some(o), seat, location, time);
            }
            (Focus::X11(x), None) => DndFocus::motion::<S>(x, data, None, seat, location, time),
            _ => {}
        }
    }

    fn leave<S: Source>(&self, data: &mut State, offer: Option<&mut Self::OfferData<S>>, seat: &Seat<State>) {
        match (self, offer) {
            (Focus::Wayland(s), Some(AizomeOfferData::Wayland(o))) => DndFocus::leave(s, data, Some(o), seat),
            (Focus::Wayland(s), None) => DndFocus::leave::<S>(s, data, None, seat),
            (Focus::X11(x), Some(AizomeOfferData::X11(o))) => DndFocus::leave(x, data, Some(o), seat),
            (Focus::X11(x), None) => DndFocus::leave::<S>(x, data, None, seat),
            _ => {}
        }
    }

    fn drop<S: Source>(&self, data: &mut State, offer: Option<&mut Self::OfferData<S>>, seat: &Seat<State>) {
        match (self, offer) {
            (Focus::Wayland(s), Some(AizomeOfferData::Wayland(o))) => DndFocus::drop(s, data, Some(o), seat),
            (Focus::Wayland(s), None) => DndFocus::drop::<S>(s, data, None, seat),
            (Focus::X11(x), Some(AizomeOfferData::X11(o))) => DndFocus::drop(x, data, Some(o), seat),
            (Focus::X11(x), None) => DndFocus::drop::<S>(x, data, None, seat),
            _ => {}
        }
    }

    fn is_x11_surface(&self, xwm: smithay::xwayland::xwm::XwmId) -> bool {
        matches!(self, Focus::X11(x) if x.xwm_id() == Some(xwm))
    }
}

/// The popup grab in force (an xdg_popup.grab): its root surface (the
/// toplevel or layer surface the popups hang from), and whether Aizome has
/// dismissed its popups already (it waits for the client to destroy them).
pub struct PopupGrabbed {
    pub grab: smithay::desktop::PopupGrab<State>,
    pub root: WlSurface,
    pub dismissed: bool,
}

impl PopupGrabbed {
    /// The grab holds the keyboard: its popups are open and not dismissed.
    pub fn live(&self) -> bool {
        !self.dismissed && self.menu().is_some()
    }

    /// The topmost popup still open. None once the chain is closed, by
    /// Aizome or by smithay (which closes it for a press outside, or a
    /// nested grab refused, without Aizome hearing).
    pub fn menu(&self) -> Option<Focus> {
        if self.grab.has_ended() {
            return None;
        }
        self.grab.current_grab().filter(|f| !f.is_wl_surface(&self.root))
    }

    pub fn owns_serial(&self, has: impl Fn(Serial) -> bool) -> bool {
        has(self.grab.serial()) || self.grab.previous_serial().is_some_and(&has)
    }
}

impl State {
    /// Gives keyboard focus to what should have it: the lock surface, an
    /// exclusive layer surface, a layer surface clicked on, or the focused
    /// window, and to the topmost popup of a menu open on it.
    pub fn update_keyboard_focus(&mut self) {
        // The logic's latest word on which window has focus.
        self.lg_call((), |vt, st| (vt.publish)(st));
        let target = self.az.keyboard_target();
        let Some(keyboard) = self.az.seat.get_keyboard() else { return };
        // A popup grab gives way to whatever else must have the keyboard
        // (the lock, an exclusive layer surface, the switcher): its popups
        // close.
        if self.az.popup_grab.as_ref().is_some_and(|g| g.live() && !target.as_ref().is_some_and(|f| f.is_wl_surface(&g.root)))
        {
            self.dismiss_popup_grab();
        }
        if self.keep_keys_in_menu() {
            return;
        }
        // Release any active XWayland keyboard grab if compositor policy moves
        // keyboard focus elsewhere (lock screen, recovery, Desk switch, or
        // another window). Always verify our grab serial via `has_grab` so a
        // stale or lazily self-cleared XWayland grab never kills IBus's or a
        // menu's grab; keep a live override-redirect X11 popup grab intact
        // while an X11 toplevel remains the focus target.
        if let Some((serial, ref grabbed, ref grab_obj)) = self.az.xwayland.kb_grab {
            if !keyboard.has_grab(serial) {
                self.az.xwayland.kb_grab = None;
            } else if !grab_obj.is_alive() {
                crate::xwayland::release_keyboard_grab_if_ours(self);
            } else {
                let keep = target.as_ref().is_some_and(|f| {
                    f.is_wl_surface(grabbed)
                        || (matches!(f, Focus::X11(_))
                            && self
                                .az
                                .x11_override_redirect
                                .iter()
                                .any(|w| w.wl_surface().as_ref() == Some(grabbed)))
                });
                if !keep {
                    crate::xwayland::release_keyboard_grab_if_ours(self);
                } else {
                    return;
                }
            }
        }
        if keyboard.current_focus() != target {
            tracing::debug!(
                target: "aizome::focus",
                from = ?keyboard.current_focus().and_then(|f| f.wl_surface_owned().map(|s| s.id())),
                to = ?target.as_ref().and_then(|f| f.wl_surface_owned().map(|s| s.id())),
                grabbed = keyboard.is_grabbed(),
                "keyboard focus"
            );
            keyboard.set_focus(self, target, SERIAL_COUNTER.next_serial());
        }
    }

    /// While a menu is open its topmost popup has the keys, whichever grab
    /// the keyboard has: the menu's, or an input method's (ibus holds the
    /// keyboard while a field has it; the field's context menu opens over
    /// that, and a field in the menu has it grab the keyboard again). The
    /// menu's grab takes the keyboard only while no other grab has it, so
    /// it never displaces the input method's. Whether a menu is open.
    fn keep_keys_in_menu(&mut self) -> bool {
        let Some(g) = self.az.popup_grab.as_ref().filter(|g| !g.dismissed) else { return false };
        let Some(menu) = g.menu() else { return false };
        let grab = g.grab.clone();
        let Some(keyboard) = self.az.seat.get_keyboard() else { return true };
        if !keyboard.is_grabbed() {
            tracing::debug!(target: "aizome::focus", "popup grab takes the keyboard");
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), grab.serial());
        }
        if keyboard.current_focus().as_ref() != Some(&menu) {
            tracing::debug!(
                target: "aizome::focus",
                from = ?keyboard.current_focus().and_then(|f| f.wl_surface_owned().map(|s| s.id())),
                to = ?menu.wl_surface_owned().map(|s| s.id()),
                grabbed = keyboard.is_grabbed(),
                "keyboard focus to the topmost popup"
            );
            keyboard.set_focus(self, Some(menu), SERIAL_COUNTER.next_serial());
        }
        true
    }

    /// Closes the popups of the grab in force (popup_done to each) and
    /// lets go of the keyboard; the pointer grab ends once the client has
    /// destroyed them (`check_popup_grab`).
    pub fn dismiss_popup_grab(&mut self) {
        let root = self
            .az
            .popup_grab
            .as_ref()
            .and_then(|g| g.grab.current_grab())
            .and_then(|f| f.wl_surface().and_then(|s| self.az.popups.find_popup(&s)))
            .and_then(|p| smithay::desktop::find_popup_root_surface(&p).ok());
        let before_popups: Vec<_> = root
            .as_ref()
            .map(|r| {
                smithay::desktop::PopupManager::popups_for_surface(r).map(|(p, _)| p.wl_surface().clone()).collect()
            })
            .unwrap_or_default();
        let Some(g) = self.az.popup_grab.as_mut() else { return };
        if g.dismissed {
            return;
        }
        g.dismissed = true;
        let _ = g.grab.ungrab(PopupUngrabStrategy::All);
        if let Some(ref r) = root {
            let remaining: Vec<_> =
                smithay::desktop::PopupManager::popups_for_surface(r).map(|(p, _)| p.wl_surface().clone()).collect();
            for s in before_popups {
                if !remaining.contains(&s) {
                    self.az.leave_surface_tree(&s);
                }
            }
        }
        tracing::debug!(target: "aizome::focus", "popup grab dismissed");
        let Some(keyboard) = self.az.seat.get_keyboard() else { return };
        if keyboard.is_grabbed() && self.az.popup_grab.as_ref().is_some_and(|g| g.owns_serial(|s| keyboard.has_grab(s)))
        {
            keyboard.unset_grab(self);
        }
    }

    /// Once a popup grab has ended (its popups destroyed), its keyboard and
    /// pointer grabs go and the keyboard returns to what should have it
    /// (not necessarily the grab's root: a menu of the menu bar opened by a
    /// shortcut gives the keys back to the window that had them). While it
    /// lasts, the keys follow its topmost popup, past an input method
    /// taking and letting go of the keyboard (`keep_keys_in_menu`).
    pub fn check_popup_grab(&mut self) {
        if self.keep_keys_in_menu() {
            return;
        }
        let Some(g) = self.az.popup_grab.as_ref() else { return };
        let ended = g.grab.has_ended();
        // Closed by smithay rather than Aizome: the keyboard is let go of
        // as when Aizome closes it, and goes where it should.
        if !g.dismissed && !ended {
            self.dismiss_popup_grab();
            self.update_keyboard_focus();
            return;
        }
        if !ended {
            return;
        }
        let Some(g) = self.az.popup_grab.take() else { return };
        tracing::debug!(target: "aizome::focus", "popup grab ended");
        // A layer surface clicked to open its menu (the bar, for a menu or
        // a systray panel) doesn't keep the keys once the menu has gone:
        // they go back to the focused window.
        if self.az.layer_focus.as_ref() == Some(&g.root) {
            self.az.layer_focus = None;
        }
        if let Some(keyboard) = self.az.seat.get_keyboard()
            && keyboard.is_grabbed()
            && g.owns_serial(|s| keyboard.has_grab(s))
        {
            keyboard.unset_grab(self);
        }
        if let Some(pointer) = self.az.seat.get_pointer()
            && pointer.is_grabbed()
            && g.owns_serial(|s| pointer.has_grab(s))
        {
            let time = InputTime::from_millis(self.az.start.elapsed().as_millis() as u32);
            pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), time);
        }
        self.update_keyboard_focus();
    }

    /// A press outside the client whose menus are open (a grabbing popup)
    /// closes them; the press then does what a press there does (focusing
    /// a window, say), rather than only closing them. `under` is the client
    /// surface under the pointer, if any.
    pub fn press_outside_menus(&mut self, under: Option<&WlSurface>, serial: Serial, time: u32) {
        let Some(root) = self.az.popup_grab.as_ref().filter(|g| g.live()).map(|g| g.root.clone()) else { return };
        let same_client = under.is_some_and(|s| s.id().same_client_as(&root.id()));
        if same_client {
            return;
        }
        self.dismiss_popup_grab();
        let Some(pointer) = self.az.seat.get_pointer() else { return };
        if pointer.is_grabbed() && self.az.popup_grab.as_ref().is_some_and(|g| g.owns_serial(|s| pointer.has_grab(s))) {
            pointer.unset_grab(self, serial, InputTime::from_millis(time));
        }
    }

    /// Sets a pointer grab made by the logic, guarded: a panic in it is
    /// caught inside the grab (it can't unwind through smithay's locks),
    /// and the core can end it at a reload.
    pub fn set_logic_pointer_grab<G: PointerGrab<State> + 'static>(
        &mut self,
        grab: G,
        serial: Serial,
        focus: smithay::input::pointer::Focus,
    ) {
        let Some(pointer) = self.az.seat.get_pointer() else { return };
        pointer.set_grab(self, Guarded { inner: grab, failed: false }, serial, focus);
        if pointer.has_grab(serial) {
            self.lg.pointer_grab = Some(serial);
        }
    }

    /// Cancels the active logic pointer grab if it wraps a grab of type `G`
    /// satisfying `pred`.
    pub fn cancel_logic_pointer_grab_if<G: PointerGrab<State> + 'static>(
        &mut self,
        pred: impl FnOnce(&G) -> bool,
    ) -> bool {
        let Some(pointer) = self.az.seat.get_pointer() else { return false };
        let matches = pointer
            .with_grab(|_, g| g.downcast_ref::<Guarded<G>>().is_some_and(|w| pred(&w.inner)))
            .unwrap_or(false);
        if matches {
            let serial = SERIAL_COUNTER.next_serial();
            let time = smithay::backend::input::InputTime::from_millis(self.az.start.elapsed().as_millis() as u32);
            pointer.unset_grab(self, serial, time);
            self.lg.pointer_grab = None;
        }
        matches
    }

    /// Whether the seat's pointer is currently held by a compositor logic grab
    /// (move, resize, tab slide, box click, marking menu) rather than a
    /// client's implicit click grab.
    pub fn has_logic_pointer_grab(&self) -> bool {
        self.lg
            .pointer_grab
            .is_some_and(|s| self.az.seat.get_pointer().is_some_and(|p| p.has_grab(s)))
    }
}

impl Aizome {
    /// What takes the keyboard from everything else: the lock surface while
    /// locked, else the topmost mapped layer surface on the overlay or top
    /// layer with exclusive keyboard interactivity.
    pub fn exclusive_keyboard_target(&self) -> Option<Option<WlSurface>> {
        // Ctrl+Alt+Del's overlay has the keys while it shows.
        if self.recovery.is_open() {
            return Some(None);
        }
        if self.lock.is_locked() {
            let out = self.active_output();
            let lock = out
                .as_ref()
                .and_then(|o| self.out.get(o))
                .and_then(|o| o.lock_surface.clone())
                .filter(|l| l.alive())
                .or_else(|| {
                    self.outputs.iter().find_map(|o| self.out.get(o)?.lock_surface.clone().filter(|l| l.alive()))
                });
            return Some(lock.map(|l| l.wl_surface().clone()));
        }
        // The active output's first, then the others.
        let active = self.active_output();
        let outputs = active.iter().chain(self.outputs.iter().filter(|o| Some(*o) != active.as_ref()));
        for o in outputs {
            let map = layer_map_for_output(o);
            for layer in [Layer::Overlay, Layer::Top] {
                for l in map.layers_on(layer).rev() {
                    if l.cached_state().keyboard_interactivity == KeyboardInteractivity::Exclusive && layer_mapped(l) {
                        return Some(Some(l.wl_surface().clone()));
                    }
                }
            }
        }
        None
    }

    /// The focus target that should have the keyboard: the lock surface, an
    /// exclusive layer surface, the root of a popup grab (the grab hands
    /// the keys on to its topmost popup), a layer surface clicked on, or
    /// the focused window (Wayland or X11).
    pub fn keyboard_target(&self) -> Option<Focus> {
        if let Some(t) = self.exclusive_keyboard_target() {
            return t.map(Focus::Wayland);
        }
        let overlay_keys = self.view.grabs_keyboard;
        if let Some(g) = &self.popup_grab
            && g.live()
            && !overlay_keys
        {
            return Some(Focus::Wayland(g.root.clone()));
        }
        if let Some(l) = &self.layer_focus {
            let still = self.outputs.iter().any(|o| {
                layer_map_for_output(o)
                    .layer_for_surface(l, WindowSurfaceType::TOPLEVEL)
                    .is_some_and(|ls| ls.cached_state().keyboard_interactivity != KeyboardInteractivity::None)
            });
            if still {
                return Some(Focus::Wayland(l.clone()));
            }
        }
        if overlay_keys {
            return None;
        }
        let id = self.view.focused?;
        let m = self.windows.get(&id)?;
        if !m.view.shown {
            return None;
        }
        m.focus()
    }
}

/// A layer surface is mapped once it has a buffer (a null one unmaps it).
pub fn layer_mapped(l: &LayerSurface) -> bool {
    with_renderer_surface_state(l.wl_surface(), |s| s.buffer().is_some()).unwrap_or(false)
}

/// A pointer grab of the logic's, run under `catch_unwind`: smithay holds
/// the pointer's lock while a grab runs, so a panic must not unwind
/// through it (the lock would be poisoned and the pointer dead). A grab
/// that panics marks the logic for rollback and lets go.
pub struct Guarded<G> {
    inner: G,
    failed: bool,
}

macro_rules! guard {
    ($self:ident, $data:ident, $handle:ident, $call:expr, $unset:expr) => {{
        if $self.failed {
            return;
        }
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| $call));
        if let Err(p) = r {
            $self.failed = true;
            let message = p
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a panic in a pointer grab".into());
            $data.mark_logic_panicked(message);
            #[allow(clippy::redundant_closure_call)]
            ($unset)($self, $data, $handle);
        }
    }};
}

fn unset_now<G: PointerGrab<State> + 'static>(
    g: &mut Guarded<G>,
    data: &mut State,
    handle: &mut PointerInnerHandle<'_, State>,
) {
    let time = InputTime::from_millis(data.az.start.elapsed().as_millis() as u32);
    handle.unset_grab(g, data, SERIAL_COUNTER.next_serial(), time, true);
}

fn keep<G>(_: &mut Guarded<G>, _: &mut State, _: &mut PointerInnerHandle<'_, State>) {}

impl<G: PointerGrab<State> + 'static> PointerGrab<State> for Guarded<G> {
    fn motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        focus: Option<(Focus, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        guard!(self, data, handle, self.inner.motion(data, handle, focus, event), unset_now)
    }
    fn relative_motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        focus: Option<(Focus, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        guard!(self, data, handle, self.inner.relative_motion(data, handle, focus, event), unset_now)
    }
    fn button(&mut self, data: &mut State, handle: &mut PointerInnerHandle<'_, State>, event: &ButtonEvent) {
        guard!(self, data, handle, self.inner.button(data, handle, event), unset_now)
    }
    fn axis(&mut self, data: &mut State, handle: &mut PointerInnerHandle<'_, State>, details: AxisFrame) {
        guard!(self, data, handle, self.inner.axis(data, handle, details), unset_now)
    }
    fn frame(&mut self, data: &mut State, handle: &mut PointerInnerHandle<'_, State>) {
        guard!(self, data, handle, self.inner.frame(data, handle), keep)
    }
    fn gesture_swipe_begin(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureSwipeBeginEvent,
    ) {
        guard!(self, data, handle, self.inner.gesture_swipe_begin(data, handle, event), keep)
    }
    fn gesture_swipe_update(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureSwipeUpdateEvent,
    ) {
        guard!(self, data, handle, self.inner.gesture_swipe_update(data, handle, event), keep)
    }
    fn gesture_swipe_end(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureSwipeEndEvent,
    ) {
        guard!(self, data, handle, self.inner.gesture_swipe_end(data, handle, event), keep)
    }
    fn gesture_pinch_begin(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GesturePinchBeginEvent,
    ) {
        guard!(self, data, handle, self.inner.gesture_pinch_begin(data, handle, event), keep)
    }
    fn gesture_pinch_update(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GesturePinchUpdateEvent,
    ) {
        guard!(self, data, handle, self.inner.gesture_pinch_update(data, handle, event), keep)
    }
    fn gesture_pinch_end(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GesturePinchEndEvent,
    ) {
        guard!(self, data, handle, self.inner.gesture_pinch_end(data, handle, event), keep)
    }
    fn gesture_hold_begin(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureHoldBeginEvent,
    ) {
        guard!(self, data, handle, self.inner.gesture_hold_begin(data, handle, event), keep)
    }
    fn gesture_hold_end(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &GestureHoldEndEvent,
    ) {
        guard!(self, data, handle, self.inner.gesture_hold_end(data, handle, event), keep)
    }
    fn start_data(&self) -> &GrabStartData<State> {
        self.inner.start_data()
    }
    fn unset(&mut self, data: &mut State) {
        data.lg.pointer_grab = None;
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.inner.unset(data)));
        if r.is_err() {
            data.mark_logic_panicked("a panic ending a pointer grab".into());
        }
    }
}
