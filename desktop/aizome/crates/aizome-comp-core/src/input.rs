//! Input: pointer, keyboard, touch, gestures and the lid switch, from
//! libinput, winit or IPC (synthetic events for tests), all through the
//! same paths.
//!
//! The core turns each event into a call the logic understands and keeps
//! a few keys for itself, which work whatever the logic does: switching
//! virtual terminals, reloading Aizome (⌃❖R) and the recovery overlay
//! (⌃⌥Delete). Everything else — bindings, the command-key translation,
//! decorations, overlays, focus policy — is the logic's. Without a logic
//! the recovery path (`fallback.rs`) clicks windows to focus and passes
//! keys on.

use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Device as _, DeviceCapability, Event as _, GestureBeginEvent,
    GestureEndEvent, GesturePinchUpdateEvent as _, GestureSwipeUpdateEvent as _, InputBackend, InputEvent, KeyState,
    KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent, Switch, SwitchState,
    SwitchToggleEvent as _, TouchEvent,
};
use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::desktop::{WindowSurfaceType, layer_map_for_output};
use smithay::input::keyboard::{Keycode, Keysym, KeysymHandle, ModifiersState, keysyms};
use smithay::input::pointer::{ButtonEvent, CursorImageStatus, MotionEvent, PointerHandle, RelativeMotionEvent};
use smithay::input::touch::{DownEvent, UpEvent};
use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, SERIAL_COUNTER};
use smithay::wayland::compositor::{RectangleKind, RegionAttributes, SurfaceAttributes, with_states};
use smithay::wayland::pointer_constraints::{PointerConstraint, with_pointer_constraint};
use smithay::wayland::shell::wlr_layer::Layer;

use crate::WinId;
use crate::focus::Focus;
use crate::logic::{AxisEvent, KeyDecision, KeyEvent};
use crate::state::State;

pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;

/// Whose surface is under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Window(WinId),
    Layer,
    Lock,
}

/// A client surface under a point: the surface, its origin in global
/// points, and whose it is.
pub type SurfaceAt = (Focus, Point<f64, Logical>, Owner);

/// What the core does with a key of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoreAction {
    ChangeVt(i32),
    /// Reload what changed (⌃❖R).
    Reload,
}

/// How a key was decided.
pub(crate) enum Decision {
    Forward,
    Translate(ModifiersState),
    Swallow,
    Logic,
    Core(CoreAction),
}

impl State {
    /// Feeds an event from a backend.
    pub fn process_input<B: InputBackend>(&mut self, event: InputEvent<B>) {
        match event {
            InputEvent::Keyboard { event } => {
                self.key_from(Some(&event.device().id()));
                let pressed = event.state() == KeyState::Pressed;
                self.keyboard_key(event.key_code().raw().saturating_sub(8), pressed, event.time_msec());
            }
            InputEvent::PointerMotion { event } => {
                self.pointer_motion_relative(event.delta(), event.delta_unaccel(), event.time(), event.time_msec());
            }
            InputEvent::PointerMotionAbsolute { event } => {
                let Some(output) = self.az.outputs.first().cloned() else { return };
                let geo = self.az.output_geometry(&output);
                let pos = event.position_transformed(geo.size) + geo.loc.to_f64();
                self.pointer_motion_absolute(pos, event.time_msec());
            }
            InputEvent::PointerButton { event } => {
                let pressed = event.state() == ButtonState::Pressed;
                self.pointer_button(event.button_code(), pressed, event.time_msec());
            }
            InputEvent::PointerAxis { event } => {
                let source = event.source();
                let amount = |axis| event.amount(axis);
                let axis = AxisEvent {
                    source,
                    time: event.time_msec(),
                    h: amount(Axis::Horizontal)
                        .unwrap_or_else(|| event.amount_v120(Axis::Horizontal).unwrap_or(0.0) * 15.0 / 120.0),
                    v: amount(Axis::Vertical)
                        .unwrap_or_else(|| event.amount_v120(Axis::Vertical).unwrap_or(0.0) * 15.0 / 120.0),
                    h120: event.amount_v120(Axis::Horizontal),
                    v120: event.amount_v120(Axis::Vertical),
                    h_stop: source == AxisSource::Finger && amount(Axis::Horizontal) == Some(0.0),
                    v_stop: source == AxisSource::Finger && amount(Axis::Vertical) == Some(0.0),
                };
                self.pointer_axis(&axis);
            }
            InputEvent::GestureSwipeBegin { event } => {
                let Some(pointer) = self.az.seat.get_pointer() else { return };
                pointer.gesture_swipe_begin(
                    self,
                    &smithay::input::pointer::GestureSwipeBeginEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                        fingers: event.fingers(),
                    },
                );
            }
            InputEvent::GestureSwipeUpdate { event } => {
                let Some(pointer) = self.az.seat.get_pointer() else { return };
                pointer.gesture_swipe_update(
                    self,
                    &smithay::input::pointer::GestureSwipeUpdateEvent { time: event.time_msec(), delta: event.delta() },
                );
            }
            InputEvent::GestureSwipeEnd { event } => {
                let Some(pointer) = self.az.seat.get_pointer() else { return };
                pointer.gesture_swipe_end(
                    self,
                    &smithay::input::pointer::GestureSwipeEndEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                        cancelled: event.cancelled(),
                    },
                );
            }
            InputEvent::GesturePinchBegin { event } => {
                let Some(pointer) = self.az.seat.get_pointer() else { return };
                pointer.gesture_pinch_begin(
                    self,
                    &smithay::input::pointer::GesturePinchBeginEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                        fingers: event.fingers(),
                    },
                );
            }
            InputEvent::GesturePinchUpdate { event } => {
                let Some(pointer) = self.az.seat.get_pointer() else { return };
                pointer.gesture_pinch_update(
                    self,
                    &smithay::input::pointer::GesturePinchUpdateEvent {
                        time: event.time_msec(),
                        delta: event.delta(),
                        scale: event.scale(),
                        rotation: event.rotation(),
                    },
                );
            }
            InputEvent::GesturePinchEnd { event } => {
                let Some(pointer) = self.az.seat.get_pointer() else { return };
                pointer.gesture_pinch_end(
                    self,
                    &smithay::input::pointer::GesturePinchEndEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                        cancelled: event.cancelled(),
                    },
                );
            }
            InputEvent::GestureHoldBegin { event } => {
                let Some(pointer) = self.az.seat.get_pointer() else { return };
                pointer.gesture_hold_begin(
                    self,
                    &smithay::input::pointer::GestureHoldBeginEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                        fingers: event.fingers(),
                    },
                );
            }
            InputEvent::GestureHoldEnd { event } => {
                let Some(pointer) = self.az.seat.get_pointer() else { return };
                pointer.gesture_hold_end(
                    self,
                    &smithay::input::pointer::GestureHoldEndEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                        cancelled: event.cancelled(),
                    },
                );
            }
            InputEvent::TouchDown { event } => {
                let Some(output) = self.az.outputs.first().cloned() else { return };
                let geo = self.az.output_geometry(&output);
                let pos = event.position_transformed(geo.size) + geo.loc.to_f64();
                self.touch_down(event.slot(), pos, event.time_msec());
            }
            InputEvent::TouchUp { event } => {
                let Some(touch) = self.az.seat.get_touch() else { return };
                touch.up(
                    self,
                    &UpEvent { slot: event.slot(), serial: SERIAL_COUNTER.next_serial(), time: event.time_msec() },
                );
            }
            InputEvent::TouchMotion { event } => {
                let Some(touch) = self.az.seat.get_touch() else { return };
                let Some(output) = self.az.outputs.first().cloned() else { return };
                let geo = self.az.output_geometry(&output);
                let pos = event.position_transformed(geo.size) + geo.loc.to_f64();
                let under = self.surface_at(pos).map(|(f, o, _)| (f, o));
                touch.motion(
                    self,
                    under,
                    &smithay::input::touch::MotionEvent { slot: event.slot(), location: pos, time: event.time_msec() },
                );
            }
            InputEvent::TouchFrame { .. } => {
                if let Some(touch) = self.az.seat.get_touch() {
                    touch.frame(self);
                }
            }
            InputEvent::TouchCancel { .. } => {
                if let Some(touch) = self.az.seat.get_touch() {
                    touch.cancel(self);
                }
            }
            InputEvent::SwitchToggle { event } => {
                if event.switch() == Some(Switch::Lid) {
                    self.lid_switched(event.state() == SwitchState::On);
                }
            }
            // libinput says nothing of a lid opened while its device was
            // gone (another VT had the seat), so a lid whose device goes
            // counts as open until it says otherwise.
            InputEvent::DeviceRemoved { device } if device.has_capability(DeviceCapability::Switch) => {
                self.lid_switched(false);
            }
            InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. } => {}
            _ => {}
        }
    }

    fn touch_down(&mut self, slot: smithay::backend::input::TouchSlot, pos: Point<f64, Logical>, time: u32) {
        self.note_activity();
        let Some(touch) = self.az.seat.get_touch() else { return };
        if self.lg.healthy() {
            self.lg_call((), |vt, st| (vt.touch_down)(st, pos));
        } else {
            crate::fallback::focus_at(self, pos);
        }
        let under = self.surface_at(pos).map(|(f, o, _)| (f, o));
        touch.down(self, under, &DownEvent { slot, location: pos, serial: SERIAL_COUNTER.next_serial(), time });
    }

    // ---- pointer -------------------------------------------------------

    pub fn pointer_motion_relative(
        &mut self,
        delta: Point<f64, Logical>,
        delta_unaccel: Point<f64, Logical>,
        utime: u64,
        time: u32,
    ) {
        self.note_activity();
        let Some(pointer) = self.az.seat.get_pointer() else { return };
        let pos = pointer.current_location();
        if self.az.recovery.open {
            self.move_pointer_to(pos + delta, time);
            return;
        }
        let focus = pointer.current_focus().filter(|f| !self.az.lock.is_locked() || self.az.is_lock_surface(&f.0));
        let surface_loc = focus.as_ref().and_then(|f| self.az.surface_origin(&f.0));
        // A locked pointer stays put; relative motion still goes out.
        let mut locked = false;
        if !self.az.lock.is_locked()
            && let Some(f) = &focus
        {
            let allowed = surface_loc.is_some() && crate::recovery::may_constrain(&self.az, &f.0);
            with_pointer_constraint(&f.0, &pointer, |c| {
                if let Some(c) = c
                    && c.is_active()
                {
                    if !allowed {
                        c.deactivate();
                    } else if let PointerConstraint::Locked(_) = &*c {
                        locked = true;
                    }
                }
            });
        }
        if let Some((f, loc)) = focus.zip(surface_loc) {
            pointer.relative_motion(self, Some((f, loc)), &RelativeMotionEvent { delta, delta_unaccel, utime });
        }
        if locked {
            pointer.frame(self);
            return;
        }
        self.move_pointer_to(pos + delta, time);
    }

    /// The pointer moves to a point in the global layout (kept on the
    /// outputs, and inside any active confinement).
    pub fn pointer_motion_absolute(&mut self, pos: Point<f64, Logical>, time: u32) {
        self.note_activity();
        self.move_pointer_to(pos, time);
    }

    /// Places the pointer without recording user activity (also used when
    /// reconciling pointer focus or constraints across unlock and region
    /// commits).
    pub(crate) fn move_pointer_to(&mut self, mut pos: Point<f64, Logical>, time: u32) {
        if !self.az.recovery.open
            && let Some(pointer) = self.az.seat.get_pointer()
            && let Some(f) = pointer.current_focus()
        {
            match self.constrain_active_motion(&f.0, &pointer, pos) {
                ActiveConstraintMotion::Locked => return,
                ActiveConstraintMotion::Clamped(clamped) => pos = clamped,
                ActiveConstraintMotion::Free => {}
            }
        }
        let pos = self.clamp_to_outputs(pos);
        let old = self.az.pointer_pos;
        self.az.pointer_pos = pos;
        self.az.pointer_resting = false;
        if crate::recovery::pointer_moved(self, old, pos, time) {
            return;
        }
        if self.lg.healthy() {
            self.lg_call((), |vt, st| (vt.pointer_motion)(st, pos, time));
        } else {
            crate::fallback::pointer_motion(self, pos, time);
        }
        if self.az.lock.is_locked() {
            self.update_keyboard_focus();
        }
        // Activate a pointer constraint the client asked for, once the
        // pointer lies within its effective constraint region.
        if let Some(pointer) = self.az.seat.get_pointer()
            && let Some(f) = pointer.current_focus()
        {
            self.maybe_activate_constraint(&f.0, &pointer, pos);
        }
        for p in [old, pos] {
            if let Some(o) = self.az.output_at(p) {
                self.az.queue_redraw(&o);
            }
        }
    }

    /// Activates an inactive pointer constraint on `surface` when allowed,
    /// focused, and `pos` lies inside its effective constraint region.
    pub(crate) fn maybe_activate_constraint(
        &self,
        surface: &WlSurface,
        pointer: &PointerHandle<Self>,
        pos: Point<f64, Logical>,
    ) {
        if !crate::recovery::may_constrain(&self.az, surface) {
            return;
        }
        if !pointer.current_focus().is_some_and(|f| &f.0 == surface) {
            return;
        }
        if self.lg.pointer_grab.is_some_and(|s| pointer.has_grab(s)) {
            return;
        }
        if !with_pointer_constraint(surface, pointer, |c| c.is_some_and(|c| !c.is_active())) {
            return;
        }
        // Read surface state before `with_pointer_constraint`, which holds
        // Smithay's per-surface user-data mutex.
        let Some(origin) = self.az.surface_origin(surface) else { return };
        let Some(size) = with_renderer_surface_state(surface, |s| s.surface_size()).flatten() else { return };
        if size.w <= 0 || size.h <= 0 {
            return;
        }
        let input_region = with_states(surface, |states| {
            states.cached_state.get::<SurfaceAttributes>().current().input_region.clone()
        });
        with_pointer_constraint(surface, pointer, |c| {
            if let Some(c) = c
                && !c.is_active()
            {
                let rects =
                    self.effective_output_rects(origin, Rectangle::from_size(size), input_region.as_ref(), c.region());
                if region_contains_point(&rects, input_region.as_ref(), pos - origin) {
                    c.activate();
                }
            }
        });
    }

    fn constrain_active_motion(
        &self,
        surface: &WlSurface,
        pointer: &PointerHandle<Self>,
        pos: Point<f64, Logical>,
    ) -> ActiveConstraintMotion {
        if self.lg.pointer_grab.is_some_and(|s| pointer.has_grab(s)) {
            return ActiveConstraintMotion::Free;
        }
        if !with_pointer_constraint(surface, pointer, |c| c.is_some_and(|c| c.is_active())) {
            return ActiveConstraintMotion::Free;
        }
        let allowed = crate::recovery::may_constrain(&self.az, surface);
        let origin = self.az.surface_origin(surface);
        let size = with_renderer_surface_state(surface, |s| s.surface_size()).flatten();
        let input_region = with_states(surface, |states| {
            states.cached_state.get::<SurfaceAttributes>().current().input_region.clone()
        });
        with_pointer_constraint(surface, pointer, |c| {
            let Some(c) = c else { return ActiveConstraintMotion::Free };
            if !c.is_active() {
                return ActiveConstraintMotion::Free;
            }
            let (Some(origin), Some(size)) = (origin.filter(|_| allowed), size.filter(|s| s.w > 0 && s.h > 0)) else {
                c.deactivate();
                return ActiveConstraintMotion::Free;
            };
            match &*c {
                PointerConstraint::Locked(_) => ActiveConstraintMotion::Locked,
                PointerConstraint::Confined(confined) => {
                    let rects = self.effective_output_rects(
                        origin,
                        Rectangle::from_size(size),
                        input_region.as_ref(),
                        confined.region(),
                    );
                    if rects.is_empty() {
                        c.deactivate();
                        return ActiveConstraintMotion::Free;
                    }
                    let local = pos - origin;
                    if region_contains_point(&rects, input_region.as_ref(), local) {
                        let global = self.clamp_to_outputs(pos);
                        if region_contains_point(&rects, input_region.as_ref(), global - origin) {
                            return ActiveConstraintMotion::Clamped(global);
                        }
                    }
                    match clamp_point_to_region(&rects, local) {
                        Some(clamped) => {
                            let global = self.clamp_to_outputs(origin + clamped);
                            if region_contains_point(&rects, input_region.as_ref(), global - origin) {
                                ActiveConstraintMotion::Clamped(global)
                            } else {
                                c.deactivate();
                                ActiveConstraintMotion::Free
                            }
                        }
                        None => {
                            c.deactivate();
                            ActiveConstraintMotion::Free
                        }
                    }
                }
            }
        })
    }

    /// Reconciles the focused surface's pointer constraint after commits and
    /// window layout updates (region edits, resizes, hidden/minimised windows).
    pub(crate) fn reconcile_pointer_constraint(&mut self) {
        if self.az.recovery.open {
            return;
        }
        let Some(pointer) = self.az.seat.get_pointer() else { return };
        let Some(focus) = pointer.current_focus() else { return };
        let surface = focus.0;
        if !with_pointer_constraint(&surface, &pointer, |c| c.is_some()) {
            return;
        }
        let allowed = crate::recovery::may_constrain(&self.az, &surface);
        let origin = self.az.surface_origin(&surface);
        let size = with_renderer_surface_state(&surface, |s| s.surface_size()).flatten();
        let input_region = with_states(&surface, |states| {
            states.cached_state.get::<SurfaceAttributes>().current().input_region.clone()
        });
        let pos = self.az.pointer_pos;
        let compositor_grab = self.lg.pointer_grab.is_some_and(|s| pointer.has_grab(s));

        let warp = with_pointer_constraint(&surface, &pointer, |c| {
            let c = c?;
            let (Some(origin), Some(size)) = (origin.filter(|_| allowed), size.filter(|s| s.w > 0 && s.h > 0)) else {
                if c.is_active() {
                    c.deactivate();
                }
                return None;
            };
            let rects =
                self.effective_output_rects(origin, Rectangle::from_size(size), input_region.as_ref(), c.region());
            if rects.is_empty() {
                if c.is_active() {
                    c.deactivate();
                }
                return None;
            }
            let local = pos - origin;
            let inside = region_contains_point(&rects, input_region.as_ref(), local);
            if !c.is_active() {
                if inside && !compositor_grab {
                    c.activate();
                }
                return None;
            }
            if !compositor_grab && matches!(&*c, PointerConstraint::Confined(_)) && !inside {
                return match clamp_point_to_region(&rects, local) {
                    Some(clamped) => {
                        let global = self.clamp_to_outputs(origin + clamped);
                        if region_contains_point(&rects, input_region.as_ref(), global - origin) {
                            Some(global)
                        } else {
                            c.deactivate();
                            None
                        }
                    }
                    None => {
                        c.deactivate();
                        None
                    }
                };
            }
            None
        });

        if let Some(target) = warp {
            let time = self.az.start.elapsed().as_millis() as u32;
            self.move_pointer_to(target, time);
        }
    }

    /// Intersects `effective_region_rects` with the active output geometries in
    /// surface-local coordinates so pointer confinement only considers reachable
    /// on-screen points (preventing off-screen warp/clamp redraw storms).
    fn effective_output_rects(
        &self,
        origin: Point<f64, Logical>,
        bounds: Rectangle<i32, Logical>,
        input_region: Option<&RegionAttributes>,
        constraint_region: Option<&RegionAttributes>,
    ) -> Vec<Rectangle<i32, Logical>> {
        let base = effective_region_rects(bounds, input_region, constraint_region);
        if base.is_empty() || self.az.outputs.is_empty() {
            return Vec::new();
        }
        let origin_i = Point::<i32, Logical>::from((origin.x.round() as i32, origin.y.round() as i32));
        let mut out: Vec<Rectangle<i32, Logical>> = Vec::new();
        for o in &self.az.outputs {
            let mut g = self.az.output_geometry(o);
            g.loc -= origin_i;
            for r in &base {
                let Some(clipped) = r.intersection(g) else { continue };
                let added = clipped.subtract_rects(out.iter().filter(|e| e.overlaps(clipped)).copied());
                out.extend(added);
            }
        }
        out
    }

    /// Releases client constraints, focus and grabs when the session locks,
    /// so nothing beneath the lock screen keeps the cursor trapped or hears
    /// motion, buttons, touches or keys meant for the prompt.
    pub fn release_input_for_lock(&mut self) {
        if self.az.popup_grab.is_some() {
            self.dismiss_popup_grab();
            self.az.popup_grab = None;
        }
        self.az.dnd_icon = None;
        self.az.layer_focus = None;
        self.az.recovery.held_constraint = None;

        let time = self.az.start.elapsed().as_millis() as u32;
        if let Some(pointer) = self.az.seat.get_pointer() {
            let prev_focus = pointer.current_focus().map(|f| f.0);
            let grab_focus = pointer.grab_start_data().and_then(|d| d.focus).map(|(f, _)| f.0);
            let location = pointer.current_location();
            // Leave every surface before ending a grab, so an active drag and
            // drop cancels instead of dropping on whatever was under the pointer.
            pointer.motion(self, None, &MotionEvent { location, serial: SERIAL_COUNTER.next_serial(), time });
            if pointer.is_grabbed() {
                pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), time);
                pointer.motion(self, None, &MotionEvent { location, serial: SERIAL_COUNTER.next_serial(), time });
            }
            for surface in [prev_focus, grab_focus].into_iter().flatten() {
                with_pointer_constraint(&surface, &pointer, |c| {
                    if let Some(c) = c
                        && c.is_active()
                    {
                        c.deactivate();
                    }
                });
            }
            let held: Vec<u32> = self.az.forwarded_buttons.drain().collect();
            for button in held {
                pointer.button(
                    self,
                    &ButtonEvent { button, state: ButtonState::Released, serial: SERIAL_COUNTER.next_serial(), time },
                );
            }
            if pointer.is_grabbed() {
                pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), time);
            }
            pointer.frame(self);
        }

        if let Some(touch) = self.az.seat.get_touch() {
            touch.cancel(self);
            if touch.is_grabbed() {
                touch.unset_grab(self);
            }
        }

        if let Some(keyboard) = self.az.seat.get_keyboard()
            && keyboard.is_grabbed()
        {
            keyboard.unset_grab(self);
        }

        if !self.az.recovery.open {
            self.az.cursor_override = None;
        }
        self.az.cursor_status = CursorImageStatus::default_named();
    }

    pub fn clamp_to_outputs(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        if self.az.outputs.iter().any(|o| self.az.output_geometry(o).to_f64().contains(pos)) {
            return pos;
        }
        // Nearest point on any output.
        let mut best = pos;
        let mut best_d = f64::MAX;
        for o in &self.az.outputs {
            let g = self.az.output_geometry(o).to_f64();
            let x = pos.x.clamp(g.loc.x, g.loc.x + g.size.w - 1.0);
            let y = pos.y.clamp(g.loc.y, g.loc.y + g.size.h - 1.0);
            let d = (x - pos.x).powi(2) + (y - pos.y).powi(2);
            if d < best_d {
                best_d = d;
                best = Point::from((x, y));
            }
        }
        best
    }

    pub fn pointer_button(&mut self, button: u32, pressed: bool, time: u32) {
        self.note_activity();
        if crate::recovery::pointer_button(self, button, pressed) {
            return;
        }
        // A surface may have opened or moved under a stationary pointer
        // (the Deskbar reopens at the other edge after its grip is let go).
        // A fresh press needs that surface's enter and local coordinates,
        // not the last motion's now-stale target. Existing grabs and active
        // constraints keep their target, including on additional presses.
        if pressed
            && let Some(pointer) = self.az.seat.get_pointer()
            && !pointer.is_grabbed()
        {
            let constrained = pointer.current_focus().is_some_and(|f| {
                let mut active = false;
                with_pointer_constraint(&f.0, &pointer, |c| active = c.is_some_and(|c| c.is_active()));
                active
            });
            if !constrained {
                self.move_pointer_to(self.az.pointer_pos, time);
            }
        }
        if self.lg.healthy() {
            self.lg_call((), |vt, st| (vt.pointer_button)(st, button, pressed, time));
        } else {
            crate::fallback::pointer_button(self, button, pressed, time);
        }
    }

    pub fn pointer_axis(&mut self, axis: &AxisEvent) {
        self.note_activity();
        if crate::recovery::scroll(self, axis.v) {
            return;
        }
        if self.lg.healthy() {
            self.lg_call((), |vt, st| (vt.pointer_axis)(st, axis));
        } else {
            crate::fallback::pointer_axis(self, axis);
        }
    }

    /// Scrolls by points (synthetic input).
    pub fn pointer_scroll(&mut self, dx: f64, dy: f64, time: u32) {
        let axis = AxisEvent {
            source: AxisSource::Wheel,
            time,
            h: dx,
            v: dy,
            h120: None,
            v120: None,
            h_stop: false,
            v_stop: false,
        };
        self.pointer_axis(&axis);
    }

    /// The client surface under a point, as the core sees it (popups,
    /// layer surfaces, windows where the logic last put them; not their
    /// decorations).
    pub fn surface_at(&mut self, pos: Point<f64, Logical>) -> Option<SurfaceAt> {
        crate::fallback::surface_at(self, pos)
    }

    // ---- keyboard ------------------------------------------------------

    /// A key from a keyboard (or IPC). The logic sees it first (slow and
    /// sticky keys), then [`State::key_through`] decides it.
    pub fn keyboard_key(&mut self, code: u32, pressed: bool, time: u32) {
        self.note_activity();
        if self.lg.healthy() {
            let handled = self.lg_call(false, |vt, st| {
                (vt.key)(st, code, pressed, time);
                true
            });
            if handled {
                return;
            }
        }
        self.key_through(code, pressed, time);
    }

    /// A key on its way to the focused client: the core's own keys, then
    /// the logic's decision (bindings, overlays, the command key), then
    /// the client.
    pub fn key_through(&mut self, code: u32, pressed: bool, time: u32) {
        let Some(keyboard) = self.az.seat.get_keyboard() else { return };
        let keycode = Keycode::new(code + 8);
        let state = if pressed { KeyState::Pressed } else { KeyState::Released };
        let serial = SERIAL_COUNTER.next_serial();
        // The window with the keys, for keys an app catches over it.
        let over = keyboard.current_focus().and_then(|f| self.az.window_for_surface(&f.0));
        let (decision, mods_changed) = keyboard.input_intercept(self, keycode, state, |state, mods, handle| {
            state.decide_key(keycode, pressed, mods, &handle, over)
        });
        match decision {
            Decision::Forward => keyboard.input_forward(self, keycode, state, serial, time, mods_changed),
            Decision::Translate(fake) => {
                let real = keyboard.modifier_state();
                keyboard.set_modifier_state(fake);
                keyboard.input_forward(self, keycode, state, serial, time, true);
                keyboard.set_modifier_state(real);
            }
            Decision::Swallow => {}
            Decision::Logic => self.lg_call((), |vt, st| (vt.key_action)(st)),
            Decision::Core(a) => self.run_core_action(a),
        }
    }

    fn decide_key(
        &mut self,
        keycode: Keycode,
        pressed: bool,
        mods: &ModifiersState,
        handle: &KeysymHandle<'_>,
        over: Option<WinId>,
    ) -> Decision {
        let mut syms: Vec<Keysym> = Vec::new();
        if let Some(s) = handle.raw_latin_sym_or_raw_current_sym() {
            syms.push(s);
        }
        syms.push(handle.modified_sym());
        syms.extend(handle.raw_syms());
        // Ctrl+Alt+Del, before anything else: bindings, inhibitors, the
        // lock, overlays and grabs.
        if let Some(d) = crate::recovery::key(self, keycode, pressed, mods, &syms) {
            return d;
        }
        // A swallowed press swallows its release.
        if !pressed && self.az.suppressed_keys.remove(&keycode) {
            return Decision::Swallow;
        }
        // A key someone asked for (Settei's keyboard setup): which it was,
        // and on which keyboard, for the asker alone; the app hears nothing
        // of it.
        if pressed
            && !self.az.lock.is_locked()
            && let Some((tag, conn)) = self.az.keyboards.catch.take()
            && self.az.ipc.is_subscribed(conn)
        {
            self.az.suppressed_keys.insert(keycode);
            let keyboard = self.az.keyboards.sending();
            self.az.ipc.emit_to(conn, &aizome_ipc::Event::KeyCaught { tag, code: keycode.raw() - 8, keyboard });
            return Decision::Swallow;
        }
        // A key an app keeps over a window it opened (Chanoma's Home key
        // over its browser), for that app alone; with ⌃, ⌥ or ❖ held, the
        // system's chords go on as ever.
        if pressed
            && !self.az.lock.is_locked()
            && !(mods.ctrl || mods.alt || mods.logo)
            && let Some(win) = over
            && let Some((conn, tag)) = self.caught_over(win, keycode.raw() - 8)
        {
            self.az.suppressed_keys.insert(keycode);
            let keyboard = self.az.keyboards.sending();
            self.az.ipc.emit_to(conn, &aizome_ipc::Event::KeyCaught { tag, code: keycode.raw() - 8, keyboard });
            return Decision::Swallow;
        }
        if pressed && let Some(a) = core_binding(mods, &syms, self.az.lock.is_locked()) {
            self.az.suppressed_keys.insert(keycode);
            return Decision::Core(a);
        }
        if !self.lg.healthy() {
            if !pressed {
                self.az.translated_keys.remove(&keycode);
            }
            return Decision::Forward;
        }
        let ev = KeyEvent {
            keycode,
            pressed,
            mods: *mods,
            syms: &syms,
            modified: handle.modified_sym(),
            utf8: handle.modified_sym().key_char(),
        };
        match self.lg_call(KeyDecision::Forward, |vt, st| (vt.decide_key)(st, &ev)) {
            KeyDecision::Forward => Decision::Forward,
            KeyDecision::Translate(m) => Decision::Translate(m),
            KeyDecision::Swallow => Decision::Swallow,
            KeyDecision::Act => Decision::Logic,
        }
    }

    /// Which connection keeps key `code` over window `win`, and the tag it
    /// asked with; what connections since gone asked for is let go.
    fn caught_over(&mut self, win: WinId, code: u32) -> Option<(u64, String)> {
        let az = &mut self.az;
        az.keyboards.catch_over.retain(|conn, _| az.ipc.is_subscribed(*conn));
        az.keyboards
            .catch_over
            .iter()
            .find(|(_, c)| c.windows.contains(&win) && c.keys.contains(&code))
            .map(|(conn, c)| (*conn, c.tag.clone()))
    }

    /// Runs one of the core's own keys.
    pub fn run_core_action(&mut self, a: CoreAction) {
        match a {
            CoreAction::ChangeVt(vt) => self.backend.change_vt(vt),
            // Not now: logic code may be on the stack. At the end of the
            // iteration.
            CoreAction::Reload => self.lg.pending_reload = Some(Default::default()),
        }
    }

    /// Hands a button to the seat (and so to the client under the pointer,
    /// or the grab in force), keeping count of the buttons it holds.
    pub fn forward_button(&mut self, button: u32, pressed: bool, serial: smithay::utils::Serial, time: u32) {
        let Some(pointer) = self.az.seat.get_pointer() else { return };
        if pressed {
            self.az.forwarded_buttons.insert(button);
        } else {
            self.az.forwarded_buttons.remove(&button);
        }
        let state = if pressed {
            smithay::backend::input::ButtonState::Pressed
        } else {
            smithay::backend::input::ButtonState::Released
        };
        pointer.button(self, &smithay::input::pointer::ButtonEvent { button, state, serial, time });
        pointer.frame(self);
    }

    /// Asks a window to close.
    pub fn close_window(&mut self, id: WinId) {
        if let Some(m) = self.az.windows.get(&id) {
            m.toplevel().send_close();
        }
    }

    /// Ends the session.
    pub fn quit(&mut self) {
        crate::session::notify_stopping();
        self.az.signal.stop();
    }
}

/// The keys the core keeps besides ⌃⌥Delete (the recovery overlay's): VT
/// switching (even when locked) and ⌃❖R to reload.
fn core_binding(mods: &ModifiersState, syms: &[Keysym], locked: bool) -> Option<CoreAction> {
    for s in syms {
        let r = s.raw();
        if (keysyms::KEY_XF86Switch_VT_1..=keysyms::KEY_XF86Switch_VT_12).contains(&r) {
            return Some(CoreAction::ChangeVt((r - keysyms::KEY_XF86Switch_VT_1 + 1) as i32));
        }
    }
    if locked {
        return None;
    }
    let is = |k: u32| syms.iter().any(|s| s.raw() == k);
    if mods.ctrl && mods.logo && !mods.alt && !mods.shift && (is(keysyms::KEY_r) || is(keysyms::KEY_R)) {
        return Some(CoreAction::Reload);
    }
    None
}

impl crate::state::Aizome {
    /// The window a surface (or one of its subsurfaces or popups) belongs to.
    pub fn window_for_root(
        &self,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) -> Option<WinId> {
        let mut root = surface.clone();
        while let Some(p) = smithay::wayland::compositor::get_parent(&root) {
            root = p;
        }
        if let Some(id) = self.window_for_surface(&root) {
            return Some(id);
        }
        // A popup's root.
        let popup = self.popups.find_popup(&root)?;
        let r = smithay::desktop::find_popup_root_surface(&popup).ok()?;
        self.window_for_surface(&r)
    }
}

/// The layer surface (or a subsurface of one) under a point; their popups
/// are in the popup layer.
pub fn layer_under(
    output: &Output,
    layers: &[Layer],
    pos: Point<f64, Logical>,
    out_loc: Point<f64, Logical>,
) -> Option<SurfaceAt> {
    let map = layer_map_for_output(output);
    for layer in layers {
        for l in map.layers_on(*layer).rev() {
            let Some(geo) = map.layer_geometry(l) else { continue };
            let local = pos - out_loc - geo.loc.to_f64();
            if let Some((s, loc)) = l.surface_under(local, WindowSurfaceType::TOPLEVEL | WindowSurfaceType::SUBSURFACE)
            {
                return Some((Focus(s), loc.to_f64() + geo.loc.to_f64() + out_loc, Owner::Layer));
            }
        }
    }
    None
}

/// The lock surface under a point, while locked.
pub fn lock_under(az: &crate::state::Aizome, output: &Output, pos: Point<f64, Logical>) -> Option<SurfaceAt> {
    let out_loc = az.output_geometry(output).loc.to_f64();
    let lock = az.out.get(output).and_then(|o| o.lock_surface.clone())?;
    let (s, loc) = smithay::desktop::utils::under_from_surface_tree(
        lock.wl_surface(),
        pos - out_loc,
        (0, 0),
        WindowSurfaceType::ALL,
    )?;
    Some((Focus(s), loc.to_f64() + out_loc, Owner::Lock))
}

/// evdev codes of the modifier keys: Shift, Ctrl, Alt and Super, left and
/// right.
pub const MODIFIER_KEYS: [u32; 8] = [42, 54, 29, 97, 56, 100, 125, 126];

enum ActiveConstraintMotion {
    Free,
    Locked,
    Clamped(Point<f64, Logical>),
}

/// Evaluates `bounds ∩ input_region ∩ constraint_region` into non-empty,
/// pairwise-disjoint surface-local rectangles. A `None` region means the
/// whole `bounds`.
pub(crate) fn effective_region_rects(
    bounds: Rectangle<i32, Logical>,
    input_region: Option<&RegionAttributes>,
    constraint_region: Option<&RegionAttributes>,
) -> Vec<Rectangle<i32, Logical>> {
    if bounds.size.w <= 0 || bounds.size.h <= 0 {
        return Vec::new();
    }
    let input = region_to_rects(bounds, input_region);
    let Some(creg) = constraint_region else {
        return input;
    };
    let constraint = region_to_rects(bounds, Some(creg));
    let mut out = Vec::new();
    for a in &input {
        for b in &constraint {
            if let Some(i) = a.intersection(*b) {
                out.push(i);
            }
        }
    }
    out
}

fn region_to_rects(bounds: Rectangle<i32, Logical>, region: Option<&RegionAttributes>) -> Vec<Rectangle<i32, Logical>> {
    let Some(region) = region else {
        return vec![bounds];
    };
    let mut rects: Vec<Rectangle<i32, Logical>> = Vec::new();
    for &(kind, rect) in &region.rects {
        if rect.size.w <= 0 || rect.size.h <= 0 {
            continue;
        }
        let Some(clipped) = rect.intersection(bounds) else { continue };
        match kind {
            RectangleKind::Add => {
                let added = clipped.subtract_rects(rects.iter().filter(|r| r.overlaps(clipped)).copied());
                rects.extend(added);
            }
            RectangleKind::Subtract => {
                rects = Rectangle::subtract_rects_many_in_place(rects, [clipped]);
            }
        }
    }
    rects
}

/// Whether `local` lies inside the effective constraint rectangles (and,
/// when the surface has an explicit `input_region`, matches Smithay's
/// `to_i32_round()` hit-testing boundary so a confined cursor never leaves
/// the surface).
pub(crate) fn region_contains_point(
    rects: &[Rectangle<i32, Logical>],
    input_region: Option<&RegionAttributes>,
    local: Point<f64, Logical>,
) -> bool {
    if !local.x.is_finite() || !local.y.is_finite() {
        return false;
    }
    rects.iter().any(|r| r.to_f64().contains(local)) && input_region.is_none_or(|ir| ir.contains(local.to_i32_round()))
}

/// Clamps a surface-local point to the nearest point inside `rects`. Each
/// non-empty integer rectangle `[x, x + w) × [y, y + h)` clamps out-of-bounds
/// coordinates to `[x, x + w - 1] × [y, y + h - 1]` (as `clamp_to_outputs`
/// does), keeping the result strictly inside both `Rectangle<f64>::contains`
/// and `to_i32_round()` region checks.
pub(crate) fn clamp_point_to_region(
    rects: &[Rectangle<i32, Logical>],
    local: Point<f64, Logical>,
) -> Option<Point<f64, Logical>> {
    if !local.x.is_finite() || !local.y.is_finite() {
        return rects.iter().find(|r| r.size.w > 0 && r.size.h > 0).map(|r| r.loc.to_f64());
    }
    let mut best = None;
    let mut best_d = f64::INFINITY;
    for r in rects {
        if r.size.w <= 0 || r.size.h <= 0 {
            continue;
        }
        let max_x = (i64::from(r.loc.x) + i64::from(r.size.w) - 1) as f64;
        let max_y = (i64::from(r.loc.y) + i64::from(r.size.h) - 1) as f64;
        let x = local.x.clamp(r.loc.x as f64, max_x);
        let y = local.y.clamp(r.loc.y as f64, max_y);
        let d = (x - local.x).hypot(y - local.y);
        if best.is_none() || d < best_d {
            best_d = d;
            best = Some(Point::from((x, y)));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    fn region(ops: &[(RectangleKind, Rectangle<i32, Logical>)]) -> RegionAttributes {
        RegionAttributes { rects: ops.to_vec() }
    }

    #[test]
    fn default_constraint_region_uses_surface_bounds_and_clamps_inside_edges() {
        let bounds = rect(0, 0, 400, 300);
        let rects = effective_region_rects(bounds, None, None);
        assert_eq!(rects, vec![bounds]);

        assert!(region_contains_point(&rects, None, Point::from((0.0, 0.0))));
        assert!(region_contains_point(&rects, None, Point::from((399.75, 299.5))));
        assert!(!region_contains_point(&rects, None, Point::from((400.0, 100.0))));
        assert!(!region_contains_point(&rects, None, Point::from((-0.1, 100.0))));

        let br = clamp_point_to_region(&rects, Point::from((900.0, 700.0))).unwrap();
        assert_eq!(br, Point::from((399.0, 299.0)));
        assert!(region_contains_point(&rects, None, br));

        let tl = clamp_point_to_region(&rects, Point::from((-40.0, -15.0))).unwrap();
        assert_eq!(tl, Point::from((0.0, 0.0)));
        assert!(region_contains_point(&rects, None, tl));

        assert!(effective_region_rects(rect(0, 0, 0, 300), None, None).is_empty());
        assert_eq!(clamp_point_to_region(&[], Point::from((10.0, 10.0))), None);
    }

    #[test]
    fn effective_region_intersects_bounds_input_region_and_constraint_region() {
        let bounds = rect(0, 0, 400, 300);
        let input = region(&[(RectangleKind::Add, rect(20, 30, 200, 200))]);
        let constraint = region(&[(RectangleKind::Add, rect(100, 50, 400, 100))]);
        let rects = effective_region_rects(bounds, Some(&input), Some(&constraint));
        assert_eq!(rects, vec![rect(100, 50, 120, 100)]);

        // Inside constraint_region (x = 250), outside input_region (x < 220).
        assert!(!region_contains_point(&rects, Some(&input), Point::from((250.0, 100.0))));
        // Near the input_region boundary where Smithay's `to_i32_round()` leaves `[20, 220)`.
        assert!(!region_contains_point(&rects, Some(&input), Point::from((219.6, 100.0))));
        let clamped = clamp_point_to_region(&rects, Point::from((250.0, 100.0))).unwrap();
        assert_eq!(clamped, Point::from((219.0, 100.0)));
        assert!(region_contains_point(&rects, Some(&input), clamped));
    }

    #[test]
    fn multi_rect_unions_and_subtracted_holes_contain_and_clamp_to_nearest_wall() {
        let bounds = rect(0, 0, 100, 100);
        // L-shape: `[0, 50) × [0, 100) ∪ [50, 100) × [50, 100)`.
        let l_shape = region(&[(RectangleKind::Add, rect(0, 0, 50, 100)), (RectangleKind::Add, rect(50, 50, 50, 50))]);
        let l_rects = effective_region_rects(bounds, None, Some(&l_shape));
        // Sub-pixel motion across the shared seam stays inside without a gap.
        assert!(region_contains_point(&l_rects, None, Point::from((49.6, 75.0))));
        assert!(region_contains_point(&l_rects, None, Point::from((50.2, 75.0))));
        // Moving into the upper-right cutout slides along the nearer vertical wall.
        assert!(!region_contains_point(&l_rects, None, Point::from((60.0, 20.0))));
        assert_eq!(clamp_point_to_region(&l_rects, Point::from((60.0, 20.0))), Some(Point::from((49.0, 20.0))));

        // Outer square `[0, 100) × [0, 100)` with a `[30, 70) × [30, 70)` hole.
        let ring =
            region(&[(RectangleKind::Add, rect(0, 0, 100, 100)), (RectangleKind::Subtract, rect(30, 30, 40, 40))]);
        let ring_rects = effective_region_rects(bounds, None, Some(&ring));
        assert!(!region_contains_point(&ring_rects, None, Point::from((35.0, 50.0))));
        let stopped = clamp_point_to_region(&ring_rects, Point::from((35.0, 50.0))).unwrap();
        assert_eq!(stopped, Point::from((29.0, 50.0)));
        assert!(region_contains_point(&ring_rects, None, stopped));
    }

    #[test]
    fn clamp_point_to_region_handles_huge_finite_coordinates() {
        let bounds = rect(0, 0, 400, 300);
        let rects = effective_region_rects(bounds, None, None);
        let clamped = clamp_point_to_region(&rects, Point::from((1e200, 1e200)));
        assert_eq!(clamped, Some(Point::from((399.0, 299.0))));
    }

    #[test]
    fn effective_region_ignores_negative_size_rects() {
        let bounds = rect(0, 0, 400, 300);
        // Construct negative-size rects by mutating fields (bypassing
        // Size::new's debug_assert!), matching what a client can send in
        // release builds.
        let mut neg_add = rect(100, 100, 0, 50);
        neg_add.size.w = -50;
        let mut neg_sub = rect(20, 20, 30, 0);
        neg_sub.size.h = -10;
        let malicious = region(&[
            (RectangleKind::Add, neg_add),
            (RectangleKind::Add, rect(10, 10, 80, 60)),
            (RectangleKind::Subtract, neg_sub),
        ]);
        let rects = effective_region_rects(bounds, None, Some(&malicious));
        assert_eq!(rects, vec![rect(10, 10, 80, 60)]);
    }
}
