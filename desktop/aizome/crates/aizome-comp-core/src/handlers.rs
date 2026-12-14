//! The smaller protocols: seat, selections and clipboard, shm and dmabuf,
//! outputs, activation, idle, constraints, input methods and the rest.

use std::os::fd::OwnedFd;
use std::sync::Arc;

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::desktop::PopupKind;
use smithay::input::dnd::{DnDGrab, DndGrabHandler, DndTarget, GrabType, Source};
use smithay::input::pointer::{CursorImageStatus, Focus as PointerFocusMode, PointerHandle};
use smithay::input::tablet::TabletSeatHandler;
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_pointer::WlPointer;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, SERIAL_COUNTER, Serial};
use smithay::wayland::compositor::{get_parent, with_states};
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier};
use smithay::wayland::foreign_toplevel_list::{ForeignToplevelListHandler, ForeignToplevelListState};
use smithay::wayland::fractional_scale::{FractionalScaleHandler, with_fractional_scale};
use smithay::wayland::idle_inhibit::IdleInhibitHandler;
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};
use smithay::wayland::input_method::{InputMethodHandler, PopupSurface as ImePopupSurface};
use smithay::wayland::keyboard_shortcuts_inhibit::{
    KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState, KeyboardShortcutsInhibitor,
};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::pointer_constraints::{PointerConstraintsHandler, with_pointer_constraint};
use smithay::wayland::pointer_warp::PointerWarpHandler;
use smithay::wayland::security_context::{SecurityContext, SecurityContextHandler, SecurityContextListenerSource};
use smithay::wayland::selection::data_device::{
    DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler, set_data_device_focus,
};
use smithay::wayland::selection::primary_selection::{
    PrimarySelectionHandler, PrimarySelectionState, set_primary_focus,
};
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::wayland::shell::xdg::ToplevelSurface;
use smithay::wayland::shell::xdg::dialog::{ToplevelDialogHint, XdgDialogHandler};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};
use smithay::wayland::xdg_foreign::{XdgForeignHandler, XdgForeignState};
use tracing::{debug, info, warn};

use crate::focus::Focus;
use crate::state::{ClientState, State};

impl SeatHandler for State {
    type KeyboardFocus = Focus;
    type PointerFocus = Focus;
    type TouchFocus = Focus;

    fn seat_state(&mut self) -> &mut SeatState<State> {
        &mut self.az.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&Focus>) {
        let client = focused.and_then(|f| f.wl_surface_owned()).and_then(|s| self.az.dh.get_client(s.id()).ok());
        set_data_device_focus(&self.az.dh, seat, client.clone());
        set_primary_focus(&self.az.dh, seat, client);
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        // Called with the pointer's lock held: touch nothing that takes it.
        self.az.cursor_status = image;
        if let Some(o) = self.az.active_output() {
            self.az.queue_redraw(&o);
        }
    }

    fn led_state_changed(&mut self, _seat: &Seat<Self>, leds: smithay::input::keyboard::LedState) {
        if let crate::backend::Backend::Udev(u) = &mut self.backend {
            u.update_leds(leds);
        }
    }
}

impl TabletSeatHandler for State {
    type ToolFocus = Focus;

    fn tablet_tool_image(&mut self, _tool: &smithay::backend::input::TabletToolDescriptor, image: CursorImageStatus) {
        self.az.cursor_status = image;
    }
}

impl smithay::wayland::text_input::TextInputActivation for State {}

impl smithay::wayland::virtual_keyboard::VirtualKeyboardHandler for State {
    fn process_virtual_keyboard_event(
        &mut self,
        event: smithay::backend::input::InputEvent<smithay::wayland::virtual_keyboard::VirtualKeyboardBackend>,
    ) {
        self.process_input(event);
    }
}

/// The compositor's own clipboard offers: screenshots' raw bytes, or bridged
/// selections originating from X11 via `X11Wm`.
#[derive(Clone)]
pub enum SelectionData {
    Bytes(Arc<Vec<u8>>),
    X11,
}

/// Streams an in-memory selection payload (e.g. a screenshot PNG) to `fd`
/// without spawning OS threads, using non-blocking writes on calloop with an
/// idle timeout so slow or stalled readers cannot exhaust threads or fds.
pub(crate) fn stream_bytes_to_fd(
    lh: &smithay::reexports::calloop::LoopHandle<'static, State>,
    bytes: Arc<Vec<u8>>,
    fd: OwnedFd,
) {
    use std::cell::Cell;
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use smithay::reexports::calloop::generic::Generic;
    use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
    use smithay::reexports::calloop::{Interest, Mode, PostAction, RegistrationToken};

    const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(10);

    let file = std::fs::File::from(fd);
    // SAFETY: `file` owns a valid open file descriptor.
    let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
    if flags >= 0 {
        unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) };
    }

    let mut offset = 0usize;
    while offset < bytes.len() {
        match (&file).write(&bytes[offset..]) {
            Ok(0) => return,
            Ok(n) => offset += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(_) => return,
        }
    }
    if offset >= bytes.len() {
        return;
    }

    let last_activity = Rc::new(Cell::new(Instant::now()));
    let timer_slot: Rc<Cell<Option<RegistrationToken>>> = Rc::new(Cell::new(None));
    let fd_slot: Rc<Cell<Option<RegistrationToken>>> = Rc::new(Cell::new(None));

    let last_activity_w = last_activity.clone();
    let timer_slot_w = timer_slot.clone();
    let fd_slot_w = fd_slot.clone();

    let Ok(fd_token) = lh.insert_source(Generic::new(file, Interest::WRITE, Mode::Level), move |_, file, state| {
        while offset < bytes.len() {
            match (&**file).write(&bytes[offset..]) {
                Ok(0) => break,
                Ok(n) => {
                    offset += n;
                    last_activity_w.set(Instant::now());
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(PostAction::Continue),
                Err(_) => break,
            }
        }
        fd_slot_w.set(None);
        if let Some(t) = timer_slot_w.take() {
            state.az.lh.remove(t);
        }
        Ok(PostAction::Remove)
    }) else {
        return;
    };
    fd_slot.set(Some(fd_token));

    let timer_slot_t = timer_slot.clone();
    if let Ok(t_token) = lh.insert_source(Timer::from_duration(STREAM_IDLE_TIMEOUT), move |_, _, state| {
        let elapsed = last_activity.get().elapsed();
        if elapsed >= STREAM_IDLE_TIMEOUT {
            timer_slot_t.set(None);
            if let Some(ft) = fd_slot.take() {
                state.az.lh.remove(ft);
            }
            TimeoutAction::Drop
        } else {
            TimeoutAction::ToDuration(STREAM_IDLE_TIMEOUT - elapsed)
        }
    }) {
        timer_slot.set(Some(t_token));
    }
}

impl SelectionHandler for State {
    type SelectionUserData = SelectionData;

    fn new_selection(&mut self, ty: SelectionTarget, source: Option<SelectionSource>, _seat: Seat<Self>) {
        let mimes = source.map(|s| s.mime_types());
        if let Some(wm) = self.az.xwayland.wm.as_mut()
            && let Err(e) = wm.new_selection(ty, mimes)
        {
            debug!(?ty, "forwarding Wayland selection to X11: {e}");
        }
    }

    fn send_selection(
        &mut self,
        ty: SelectionTarget,
        mime: String,
        fd: OwnedFd,
        _seat: Seat<Self>,
        data: &SelectionData,
    ) {
        match data {
            SelectionData::Bytes(bytes) => {
                stream_bytes_to_fd(&self.az.lh, bytes.clone(), fd);
            }
            SelectionData::X11 => {
                if let Some(wm) = self.az.xwayland.wm.as_mut()
                    && let Err(e) = wm.send_selection(ty, mime, fd)
                {
                    debug!(?ty, "sending X11 selection to Wayland: {e}");
                }
            }
        }
    }
}

impl DataDeviceHandler for State {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.az.data_device
    }
}

impl WaylandDndGrabHandler for State {
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        icon: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        type_: GrabType,
    ) {
        self.az.dnd_icon = icon;
        self.az.dnd_offset = (0, 0).into();
        let dh = self.az.dh.clone();
        match type_ {
            GrabType::Pointer => {
                let Some(pointer) = seat.get_pointer() else {
                    source.cancel();
                    return;
                };
                let Some(start_data) = pointer.grab_start_data() else {
                    source.cancel();
                    return;
                };
                pointer.set_grab(self, DnDGrab::new_pointer(&dh, start_data, source, seat), serial, PointerFocusMode::Keep);
            }
            GrabType::Touch => {
                let Some(touch) = seat.get_touch() else {
                    source.cancel();
                    return;
                };
                let Some(start_data) = touch.grab_start_data() else {
                    source.cancel();
                    return;
                };
                touch.set_grab(self, DnDGrab::new_touch(&dh, start_data, source, seat), serial);
            }
        }
    }
}

impl DndGrabHandler for State {
    fn dropped(
        &mut self,
        _target: Option<DndTarget<'_, Self>>,
        _validated: bool,
        _seat: Seat<Self>,
        _location: Point<f64, Logical>,
    ) {
        self.az.dnd_icon = None;
        self.az.queue_redraw_all();
    }

    fn cancelled(&mut self, _seat: Seat<Self>, _location: Point<f64, Logical>) {
        self.az.dnd_icon = None;
        self.az.queue_redraw_all();
    }
}

impl PrimarySelectionHandler for State {
    fn primary_selection_state(&mut self) -> &mut PrimarySelectionState {
        &mut self.az.primary_selection
    }
}

impl smithay::wayland::selection::wlr_data_control::DataControlHandler for State {
    fn data_control_state(&mut self) -> &mut smithay::wayland::selection::wlr_data_control::DataControlState {
        &mut self.az.wlr_data_control
    }
}

impl smithay::wayland::selection::ext_data_control::DataControlHandler for State {
    fn data_control_state(&mut self) -> &mut smithay::wayland::selection::ext_data_control::DataControlState {
        &mut self.az.ext_data_control
    }
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.az.shm
    }
}

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.az.dmabuf
    }

    fn dmabuf_imported(&mut self, _global: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        if self.backend.import_dmabuf(&dmabuf) {
            let _ = notifier.successful::<State>();
        } else {
            notifier.failed();
        }
    }
}

impl OutputHandler for State {}

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.az.xdg_activation
    }

    fn token_created(&mut self, token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        // Every token is kept; one may move focus only when made from an
        // input event of a client that had the keyboard or the pointer then
        // (a shell launching an app from a click). Others only mark the
        // window urgent.
        let valid = data.serial.as_ref().is_some_and(|(serial, seat)| {
            let Some(seat) = Seat::<State>::from_resource(seat) else { return false };
            let recent =
                seat.get_keyboard().is_some_and(|k| k.last_enter().is_some_and(|l| serial.is_no_older_than(&l)));
            let client = data.client_id.clone();
            let has = |s: Option<WlSurface>| s.and_then(|s| s.client()).map(|c| c.id()) == client && client.is_some();
            let kb_focus = seat.get_keyboard().and_then(|k| k.current_focus()).and_then(|f| f.wl_surface_owned());
            let ptr_focus = seat.get_pointer().and_then(|p| p.current_focus()).and_then(|f| f.wl_surface_owned());
            recent || has(kb_focus) || has(ptr_focus)
        });
        if valid {
            self.az.valid_tokens.insert(token.to_string());
        }
        true
    }

    fn request_activation(&mut self, token: XdgActivationToken, data: XdgActivationTokenData, surface: WlSurface) {
        let Some(id) = self.az.window_for_surface(&surface) else { return };
        let valid = self.az.valid_tokens.remove(&token.to_string()) && data.timestamp.elapsed().as_secs() < 30;
        if valid {
            info!(id, "activation granted");
        }
        self.toplevel_request(id, crate::logic::ToplevelRequest::Activate { valid });
        self.az.xdg_activation.remove_token(&token);
    }
}

impl XdgForeignHandler for State {
    fn xdg_foreign_state(&mut self) -> &mut XdgForeignState {
        &mut self.az.xdg_foreign
    }
}

impl IdleNotifierHandler for State {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.az.idle_notifier
    }
}

impl IdleInhibitHandler for State {
    fn inhibit(&mut self, surface: WlSurface) {
        self.add_idle_inhibitor(surface);
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        self.drop_idle_inhibitor(&surface);
    }
}

impl KeyboardShortcutsInhibitHandler for State {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.az.shortcuts_inhibit
    }

    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        // Remote desktops and VMs may take the keys; the lock and VT keys
        // stay with the compositor regardless.
        inhibitor.activate();
    }
}

impl PointerConstraintsHandler for State {
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        // Asked for anew: a reset no longer holds it off.
        crate::recovery::constraint_requested(&mut self.az, surface);
        if crate::recovery::may_constrain(&self.az, surface)
            && pointer.current_focus().is_some_and(|f| f.is_wl_surface(surface))
            && self.pointer_in_constraint(surface, pointer)
        {
            with_pointer_constraint(surface, pointer, |c| {
                if let Some(c) = c {
                    c.activate();
                }
            });
        }
    }

    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        pointer: &PointerHandle<Self>,
        location: Point<f64, Logical>,
    ) {
        let active = with_pointer_constraint(surface, pointer, |c| c.is_some_and(|c| c.is_active()));
        if !active {
            return;
        }
        if let Some(origin) = self.az.surface_origin(surface) {
            pointer.set_location(origin + location);
            self.az.pointer_pos = origin + location;
        }
    }
}

impl PointerWarpHandler for State {
    fn warp_pointer(&mut self, surface: WlSurface, _pointer: WlPointer, pos: Point<f64, Logical>, _serial: Serial) {
        if self.az.lock.is_locked() || self.az.recovery.is_open() {
            return;
        }
        let Some(pointer) = self.az.seat.get_pointer() else { return };
        // Per wp_pointer_warp_v1, honor warps while the surface has pointer
        // focus including under an implicit button-press ClickGrab (used by
        // DAWs/plugins for infinite knob drags), while still rejecting warps
        // during compositor move/resize/tab, popup, or DnD grabs.
        if pointer.is_grabbed()
            && !pointer
                .with_grab(|_, g| g.is::<smithay::input::pointer::ClickGrab<State>>())
                .unwrap_or(false)
        {
            return;
        }
        // Honor pointer warp only when the requesting surface (or its root) has
        // pointer focus, preventing background apps from hijacking the cursor.
        let mut root = surface.clone();
        while let Some(p) = get_parent(&root) {
            root = p;
        }
        let focused = pointer
            .current_focus()
            .and_then(|f| f.wl_surface_owned())
            .is_some_and(|fs| fs == surface || fs == root);
        if !focused {
            return;
        }
        // Reject out-of-bounds warp coordinates per wp_pointer_warp_v1.
        let bbox = smithay::desktop::utils::bbox_from_surface_tree(&surface, (0, 0));
        if pos.x < bbox.loc.x as f64
            || pos.y < bbox.loc.y as f64
            || pos.x > (bbox.loc.x + bbox.size.w) as f64
            || pos.y > (bbox.loc.y + bbox.size.h) as f64
        {
            return;
        }
        if let Some(origin) = self.az.surface_origin(&surface) {
            let old_pos = self.az.pointer_pos;
            let target = self.clamp_to_outputs(origin + pos);
            self.az.pointer_pos = target;
            let time = smithay::backend::input::InputTime::from_millis(self.az.start.elapsed().as_millis() as u32);
            let under = pointer.current_focus().map(|f| (f, origin));
            pointer.motion(
                self,
                under,
                &smithay::input::pointer::MotionEvent { location: target, serial: SERIAL_COUNTER.next_serial(), time },
            );
            pointer.frame(self);
            if let Some(o) = self.az.output_at(old_pos) {
                self.az.queue_redraw(&o);
            }
            if let Some(o) = self.az.output_at(target) {
                self.az.queue_redraw(&o);
            }
        }
    }
}

impl FractionalScaleHandler for State {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        let mut root = surface.clone();
        while let Some(p) = get_parent(&root) {
            root = p;
        }
        let output = self
            .az
            .window_for_surface(&root)
            .and_then(|id| self.az.window_rect(id))
            .and_then(|r| self.az.output_for_rect(r))
            .or_else(|| self.az.active_output());
        if let Some(o) = output {
            with_states(&surface, |states| {
                with_fractional_scale(states, |fs| fs.set_preferred_scale(o.current_scale().fractional_scale()));
            });
        }
    }
}

impl SecurityContextHandler for State {
    fn context_created(&mut self, source: SecurityContextListenerSource, context: SecurityContext) {
        let res = self.az.lh.insert_source(source, move |stream, _, state| {
            let data = ClientState { security_context: Some(context.clone()), ..Default::default() };
            if let Err(e) = state.az.dh.insert_client(stream, Arc::new(data)) {
                warn!("sandboxed client: {e}");
            }
        });
        if let Err(e) = res {
            warn!("security context listener: {e}");
        }
    }
}

impl InputMethodHandler for State {
    fn new_popup(&mut self, surface: ImePopupSurface) {
        if let Err(e) = self.az.popups.track_popup(PopupKind::from(surface)) {
            warn!("input method popup: {e}");
        }
    }

    fn dismiss_popup(&mut self, surface: ImePopupSurface) {
        if let Some(parent) = surface.get_parent().map(|p| p.surface.clone()) {
            let _ = smithay::desktop::PopupManager::dismiss_popup(&parent, &PopupKind::from(surface));
        }
    }

    fn popup_repositioned(&mut self, _surface: ImePopupSurface) {}

    /// The window geometry of the surface with the text field: a window's,
    /// or a menu's for a field in a menu (GTK's emoji search).
    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        if let Some(m) = self.az.window_for_surface(parent).and_then(|id| self.az.windows.get(&id)) {
            return m.window.geometry();
        }
        self.az.popups.find_popup(parent).map(|p| p.geometry()).unwrap_or_default()
    }
}

impl XdgDialogHandler for State {
    fn dialog_hint_changed(&mut self, toplevel: ToplevelSurface, _hint: ToplevelDialogHint) {
        if let Some(id) = self.az.window_for_surface(toplevel.wl_surface()) {
            let parent = toplevel.parent().and_then(|p| self.az.window_for_surface(&p));
            self.toplevel_request(id, crate::logic::ToplevelRequest::ParentChanged(parent));
        }
    }
}

impl ForeignToplevelListHandler for State {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.az.foreign_toplevel_list
    }
}

/// xdg-system-bell: the shell rings it (flashes the screen edge or plays
/// the alert sound), told as a `bell` binding with the output.
impl smithay::wayland::xdg_system_bell::XdgSystemBellHandler for State {
    fn ring(&mut self, surface: Option<WlSurface>) {
        let output = surface
            .as_ref()
            .and_then(|s| self.az.window_for_surface(s))
            .and_then(|id| self.az.window_rect(id))
            .and_then(|r| self.az.output_for_rect(r))
            .or_else(|| self.az.active_output())
            .map(|o| o.name());
        self.az.ipc.emit(&aizome_ipc::Event::Binding { action: "bell".into(), pointer: None, output });
    }
}

impl crate::state::Aizome {
    /// Where a surface's origin is in the global layout (windows, X11
    /// override-redirect windows, and layer surfaces, including subsurface
    /// offsets).
    pub fn surface_origin(&self, surface: &WlSurface) -> Option<Point<f64, Logical>> {
        let mut offset = Point::<i32, Logical>::from((0, 0));
        let mut root = surface.clone();
        while let Some(p) = get_parent(&root) {
            offset += with_states(&root, |s| {
                s.cached_state.get::<smithay::wayland::compositor::SubsurfaceCachedState>().current().location
            });
            root = p;
        }
        if let Some(id) = self.window_for_surface(&root) {
            let m = self.windows.get(&id)?;
            let (rect, geo) = (m.view.rect, m.window.geometry());
            return Some(Point::from(((rect.x - geo.loc.x + offset.x) as f64, (rect.y - geo.loc.y + offset.y) as f64)));
        }
        if let Some(or) = self.x11_override_redirect.iter().find(|w| w.wl_surface().as_ref() == Some(&root)) {
            return Some((or.surface.last_configure().loc + offset).to_f64());
        }
        for o in &self.outputs {
            let map = smithay::desktop::layer_map_for_output(o);
            if let Some(l) = map.layer_for_surface(&root, smithay::desktop::WindowSurfaceType::TOPLEVEL) {
                let g = map.layer_geometry(l)?;
                return Some((g.loc + o.current_location() + offset).to_f64());
            }
        }
        None
    }
}

// Single blanket Dispatch/GlobalDispatch wiring for all Smithay protocols
// (including xwayland-shell, xwayland-keyboard-grab, pointer-warp, and
// input-method-v2).
smithay::delegate_dispatch2!(State);
