//! The compositor's state: smithay's protocol states, the window manager's
//! model and the windows behind it, outputs, input, settings and IPC.
//!
//! `State` pairs the backend with everything else (`Aizome`), so rendering
//! can borrow the renderer and the scene at once.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::ErrorKind;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use aizome_config::Settings;
use aizome_theme::Palette;
use smithay::desktop::utils::output_update;
use smithay::desktop::{LayerSurface, PopupManager, Window, layer_map_for_output};
use smithay::input::keyboard::{Keycode, XkbConfig};
use smithay::input::pointer::CursorImageStatus;
use smithay::input::{Seat, SeatState};
use smithay::output::Output;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, LoopHandle, LoopSignal, Mode, PostAction, RegistrationToken};
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Display, DisplayHandle, Resource};
use smithay::utils::{Clock, IsAlive, Logical, Monotonic, Physical, Point, Rectangle, Serial, Size};
use smithay::wayland::alpha_modifier::AlphaModifierState;
use smithay::wayland::commit_timing::CommitTimingManagerState;
use smithay::wayland::compositor::{
    CompositorClientState, CompositorState, TraversalAction, with_surface_tree_downward,
};
use smithay::wayland::content_type::ContentTypeState;
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::dmabuf::{DmabufGlobal, DmabufState};
use smithay::wayland::fifo::FifoManagerState;
use smithay::wayland::foreign_toplevel_list::ForeignToplevelListState;
use smithay::wayland::fractional_scale::FractionalScaleManagerState;
use smithay::wayland::idle_inhibit::IdleInhibitManagerState;
use smithay::wayland::idle_notify::IdleNotifierState;
use smithay::wayland::input_method::InputMethodManagerState;
use smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState;
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::pointer_constraints::PointerConstraintsState;
use smithay::wayland::pointer_gestures::PointerGesturesState;
use smithay::wayland::pointer_warp::PointerWarpManager;
use smithay::wayland::presentation::PresentationState;
use smithay::wayland::relative_pointer::RelativePointerManagerState;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::security_context::{SecurityContext, SecurityContextState};
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::selection::ext_data_control::DataControlState as ExtDataControlState;
use smithay::wayland::selection::primary_selection::PrimarySelectionState;
use smithay::wayland::selection::wlr_data_control::DataControlState as WlrDataControlState;
use smithay::wayland::session_lock::{LockSurface, SessionLockManagerState, SessionLocker};
use smithay::wayland::shell::wlr_layer::WlrLayerShellState;
use smithay::wayland::shell::xdg::decoration::XdgDecorationState;
use smithay::wayland::shell::xdg::dialog::XdgDialogState;
use smithay::wayland::shell::xdg::{ToplevelSurface, XdgShellState};
use smithay::wayland::shm::ShmState;
use smithay::wayland::single_pixel_buffer::SinglePixelBufferState;
use smithay::wayland::socket::ListeningSocketSource;
use smithay::wayland::tablet_manager::TabletManagerState;
use smithay::wayland::text_input::TextInputManagerState;
use smithay::wayland::viewporter::ViewporterState;
use smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState;
use smithay::wayland::xdg_activation::XdgActivationState;
use smithay::wayland::xdg_foreign::XdgForeignState;
use smithay::wayland::xwayland_keyboard_grab::XWaylandKeyboardGrabState;
use smithay::wayland::xwayland_shell::XWaylandShellState;
use smithay::xwayland::X11Surface;
use tracing::{info, warn};

use crate::backend::Backend;
use crate::cursor::CursorTheme;
use crate::ipc::IpcServer;
use crate::logic::LogicHost;
use crate::protocols::foreign_toplevel::ForeignToplevelManagerState;
use crate::protocols::output_management::OutputManagementState;
use crate::protocols::screencopy::ScreencopyManagerState;
use crate::stats::FrameStats;
use crate::view::{View, WinView};
use crate::{Rect, WinId};

/// Initial retry interval when a client's socket returns `WouldBlock` on flush.
/// `wayland-backend`'s pure-Rust server registers client sockets for reading
/// only (never `EPOLLOUT`), so a short timer bounds how long queued events wait
/// once a stalled client starts reading again.
const FLUSH_RETRY_INITIAL: Duration = Duration::from_millis(16);
/// Number of consecutive fast retries before backing off. Eight 16 ms ticks
/// (~128 ms) drain a full 1 MiB backlog promptly when a brief stall recovers
/// within that window; longer stalls back off up to `FLUSH_RETRY_MAX` (since
/// `Handle::flush` does not report bytes written).
const FLUSH_RETRY_FAST_TICKS: u32 = 8;
/// Upper bound on the retry interval so a permanently frozen client does not
/// wake an otherwise idle compositor at 62.5 Hz.
const FLUSH_RETRY_MAX: Duration = Duration::from_secs(1);

fn flush_retry_delay(ticks: u32) -> Duration {
    if ticks < FLUSH_RETRY_FAST_TICKS {
        return FLUSH_RETRY_INITIAL;
    }
    let shift = (ticks - FLUSH_RETRY_FAST_TICKS + 1).min(10);
    FLUSH_RETRY_INITIAL.saturating_mul(1u32 << shift).min(FLUSH_RETRY_MAX)
}

/// Per-client data.
#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    /// Connected through a security context (a sandbox): no privileged
    /// protocols.
    pub security_context: Option<SecurityContext>,
    /// The last flush hit `WouldBlock`: events remain queued in
    /// `wayland-backend`'s outgoing buffer waiting for the client to read.
    /// Updated on transitions by `State::flush_clients`; a single-iteration
    /// burst that overflows 1 MiB before `flush_clients` runs will not set it,
    /// while a client closing cleanly while still backed up will warn.
    pub(crate) backed_up: AtomicBool,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, client_id: ClientId, reason: DisconnectReason) {
        match reason {
            // A client cut off for a protocol error sees only a broken pipe:
            // say here what it was.
            DisconnectReason::ProtocolError(e) => {
                warn!(
                    client = ?client_id,
                    "client disconnected for a protocol error: {}@{} error {}: {}",
                    e.object_interface,
                    e.object_id,
                    e.code,
                    e.message
                );
            }
            // Use swap(false): wayland-backend's pure-Rust server can invoke
            // `kill` twice when overflowing on a destructor event.
            DisconnectReason::ConnectionClosed if self.backed_up.swap(false, Ordering::Relaxed) => {
                warn!(
                    client = ?client_id,
                    "client disconnected while outgoing Wayland buffer was backed up"
                );
            }
            DisconnectReason::ConnectionClosed => {}
        }
    }
}

/// Whether a client may use privileged protocols (screencopy, foreign
/// toplevel management, output management, data control, virtual
/// keyboards…): not from inside a sandbox.
pub fn client_is_privileged(client: &smithay::reexports::wayland_server::Client) -> bool {
    client.get_data::<ClientState>().is_none_or(|d| d.security_context.is_none())
}

/// A toplevel that hasn't drawn yet.
pub struct Unmapped {
    pub window: Window,
    /// The client asked for client-side decorations (or never spoke
    /// xdg-decoration and so draws its own).
    pub wants_csd: bool,
}

/// A window on the desktop: the smithay window, and where the logic last
/// said it is.
pub struct Mapped {
    pub id: WinId,
    pub window: Window,
    /// Published by the logic ([`crate::view`]).
    pub view: WinView,
}

impl Mapped {
    pub fn toplevel(&self) -> Option<&ToplevelSurface> {
        self.window.toplevel()
    }

    pub fn x11(&self) -> Option<&X11Surface> {
        self.window.x11_surface()
    }

    pub fn surface(&self) -> Option<WlSurface> {
        if let Some(t) = self.window.toplevel() {
            Some(t.wl_surface().clone())
        } else {
            self.window.x11_surface().and_then(|x| x.wl_surface())
        }
    }

    pub fn focus(&self) -> Option<crate::focus::Focus> {
        if let Some(t) = self.window.toplevel() {
            Some(crate::focus::Focus::Wayland(t.wl_surface().clone()))
        } else {
            self.window.x11_surface().map(|x| crate::focus::Focus::X11(x.clone()))
        }
    }

    pub fn alive(&self) -> bool {
        if let Some(t) = self.window.toplevel() {
            t.alive()
        } else if let Some(x) = self.window.x11_surface() {
            x.alive()
        } else {
            false
        }
    }

    pub fn app_id_and_title(&self) -> (String, String) {
        if let Some(t) = self.window.toplevel() {
            crate::shell::toplevel_ids(t)
        } else if let Some(x) = self.window.x11_surface() {
            (crate::xwayland::x11_app_id(x), x.title())
        } else {
            (String::new(), String::new())
        }
    }

    pub fn is_ssd(&self) -> bool {
        use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
        if let Some(t) = self.window.toplevel() {
            t.with_committed_state(|s| s.and_then(|s| s.decoration_mode) == Some(DecorationMode::ServerSide))
        } else if let Some(x) = self.window.x11_surface() {
            crate::xwayland::x11_is_ssd(x)
        } else {
            true
        }
    }

    pub fn send_close(&self) {
        if let Some(t) = self.window.toplevel() {
            t.send_close();
        } else if let Some(x) = self.window.x11_surface() {
            let _ = x.close();
        }
    }

    pub fn size_limits(&self) -> ((i32, i32), (i32, i32)) {
        if let Some(t) = self.window.toplevel() {
            let (min, max) = smithay::wayland::compositor::with_states(t.wl_surface(), |s| {
                let c = *s.cached_state.get::<smithay::wayland::shell::xdg::SurfaceCachedState>().current();
                (c.min_size, c.max_size)
            });
            let max = (if max.w > 0 { max.w } else { i32::MAX }, if max.h > 0 { max.h } else { i32::MAX });
            // Keep a client's legal max_size below the compositor's 64×32 floor intact.
            let min = (min.w.max(64).min(max.0).max(1), min.h.max(32).min(max.1).max(1));
            (min, max)
        } else if let Some(x) = self.window.x11_surface() {
            let max = x
                .max_size()
                .map(|s| (if s.w > 0 { s.w } else { i32::MAX }, if s.h > 0 { s.h } else { i32::MAX }))
                .unwrap_or((i32::MAX, i32::MAX));
            let raw_min = x.min_size().map(|s| (s.w, s.h)).unwrap_or((0, 0));
            let min = (raw_min.0.max(64).min(max.0).max(1), raw_min.1.max(32).min(max.1).max(1));
            (min, max)
        } else {
            ((64, 32), (i32::MAX, i32::MAX))
        }
    }

    pub fn set_resizing(&self, resizing: bool) {
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
        if let Some(t) = self.window.toplevel() {
            t.with_pending_state(|s| {
                if resizing {
                    s.states.set(xdg_toplevel::State::Resizing);
                } else {
                    s.states.unset(xdg_toplevel::State::Resizing);
                }
            });
        }
    }

    /// Whether this window accepts keyboard focus (`false` for X11 ICCCM
    /// `WmInputModel::None` windows such as `xeyes`, `xclock`, or non-focusable
    /// toolbars).
    pub fn accepts_focus(&self) -> bool {
        self.window
            .x11_surface()
            .is_none_or(|x| x.input_model() != smithay::xwayland::xwm::WmInputModel::None)
    }

    /// Whether this window is currently marked modal (X11 `_NET_WM_STATE_MODAL`).
    pub fn is_modal(&self) -> bool {
        self.window.x11_surface().is_some_and(|x| x.is_modal())
    }

    /// The window's transient parent in Aizome, if any.
    pub fn parent(&self, az: &Aizome) -> Option<WinId> {
        if let Some(t) = self.window.toplevel() {
            t.parent().and_then(|p| az.window_for_surface(&p))
        } else if let Some(x) = self.window.x11_surface() {
            x.is_transient_for().and_then(|pw| az.xwayland.win_id_for_x11(pw))
        } else {
            None
        }
    }

    /// The window's role tag (`xdg-toplevel-tag` on Wayland, EWMH window type
    /// mapping on X11).
    pub fn tag(&self) -> Option<String> {
        if let Some(t) = self.window.toplevel() {
            crate::protocols::toplevel_tag::tag(t)
        } else if let Some(x) = self.window.x11_surface() {
            crate::xwayland::x11_tag(x)
        } else {
            None
        }
    }

    /// Whether per-output Wayland fractional/buffer scales should be pushed to
    /// this window's surface (`false` for X11 windows, which are scaled globally
    /// via XWayland's `client_scale` + `XSETTINGS`).
    pub fn wants_wayland_scale(&self) -> bool {
        self.window.x11_surface().is_none()
    }

    /// Wraps a hit-tested `wl_surface` belonging to this window into the right
    /// `Focus` variant (`Focus::X11` for X11 windows, `Focus::Wayland` for Wayland).
    pub fn focus_for_surface(&self, surface: WlSurface) -> crate::focus::Focus {
        if let Some(x) = self.window.x11_surface() {
            crate::focus::Focus::X11(x.clone())
        } else {
            crate::focus::Focus::Wayland(surface)
        }
    }

    /// Whether interactive resize anchors use synthetic serial `0` instead of
    /// an xdg_surface configure serial (true for X11 windows).
    pub fn uses_synthetic_resize_serial(&self) -> bool {
        self.window.x11_surface().is_some()
    }

    /// Whether this window is ready to be adopted during a logic reload
    /// (Wayland toplevels require a committed buffer; mapped X11 windows may
    /// have no fresh buffer while minimized or on another Desk).
    pub fn ready_to_adopt(&self) -> bool {
        let Some(surface) = self.surface() else { return false };
        if self.window.x11_surface().is_some() {
            return true;
        }
        smithay::backend::renderer::utils::with_renderer_surface_state(&surface, |s| s.buffer().is_some())
            .unwrap_or(false)
    }

    /// Snaps a requested content `(w, h)` to an X11 window's `WM_NORMAL_HINTS`
    /// `size_inc` / `base_size` grid (clamped to `size_limits()`). No-op for
    /// Wayland toplevels or X11 windows without `size_inc`.
    pub fn snap_size(&self, w: i32, h: i32) -> (i32, i32) {
        let Some(x) = self.window.x11_surface() else { return (w, h) };
        let Some(inc) = x.size_inc() else { return (w, h) };
        let base = x.base_size().map(|s| (s.w.max(0), s.h.max(0))).unwrap_or((0, 0));
        let ((min_w, min_h), (max_w, max_h)) = self.size_limits();
        let snap_dim = |val: i32, b: i32, step: i32, lo: i32, hi: i32| -> i32 {
            let clamped = val.clamp(lo, hi.max(lo));
            if step <= 1 {
                return clamped;
            }
            let delta = (clamped - b).max(0);
            let snapped = b + (delta / step) * step;
            if snapped < lo {
                let steps_up = (lo - b + step - 1).max(0) / step;
                (b + steps_up * step).min(hi.max(lo))
            } else {
                snapped.clamp(lo, hi.max(lo))
            }
        };
        (snap_dim(w, base.0, inc.w, min_w, max_w), snap_dim(h, base.1, inc.h, min_h, max_h))
    }

    /// Whether a committed X11 content size `committed` satisfies a requested
    /// size `wanted` (accounting for `WM_NORMAL_HINTS` `size_inc` rounding and
    /// `min_size`/`max_size` clamping so placed/split `xterm`/Emacs windows
    /// settle cleanly without waiting forever for an unachievable pixel size).
    pub fn x11_size_matches_request(&self, committed: (i32, i32), wanted: (i32, i32)) -> bool {
        if committed == wanted {
            return true;
        }
        let Some(x) = self.window.x11_surface() else { return false };
        let snapped = self.snap_size(wanted.0, wanted.1);
        if committed == snapped {
            return true;
        }
        let ((min_w, min_h), (max_w, max_h)) = self.size_limits();
        let clamped = (wanted.0.clamp(min_w, max_w.max(min_w)), wanted.1.clamp(min_h, max_h.max(min_h)));
        if committed == clamped {
            return true;
        }
        if let Some(inc) = x.size_inc() {
            let ok_w = if inc.w > 1 {
                committed.0 <= clamped.0 && clamped.0 - committed.0 < inc.w
            } else {
                committed.0 == clamped.0
            };
            let ok_h = if inc.h > 1 {
                committed.1 <= clamped.1 && clamped.1 - committed.1 < inc.h
            } else {
                committed.1 == clamped.1
            };
            if ok_w && ok_h {
                return true;
            }
        }
        false
    }
}

/// What the compositor keeps per output.
pub struct OutputState {
    pub redraw_queued: bool,
    pub stats: FrameStats,
    pub lock_surface: Option<LockSurface>,
    pub powered: bool,
    /// Frames rendered, for presentation sequence numbers.
    pub frame_seq: u64,
    /// Frames that drew something (screencopy waits on these).
    pub damaged_frames: u64,
    pub last_frame: Option<Instant>,
    /// When the display last showed a frame (its vblank, on the monotonic
    /// clock), where it says: the next frames' times count from it.
    pub presented: Option<Duration>,
    pub refresh: Duration,
    /// The display takes gamma ramps (Night Light).
    pub gamma: bool,
    /// A wlr-gamma-control client holds its ramps.
    pub gamma_client: bool,
    /// Last Deskbar geometry reported to the layout policy. Surface buffers
    /// have already changed by the time commit_layer runs, so reading the
    /// layer map there cannot recover the previous bounding box.
    pub deskbar_geometry: Option<Rect>,
}

impl OutputState {
    pub fn new(refresh_mhz: i32) -> OutputState {
        let refresh = if refresh_mhz > 0 {
            Duration::from_nanos(1_000_000_000_000 / refresh_mhz as u64)
        } else {
            Duration::from_nanos(16_666_667)
        };
        OutputState {
            redraw_queued: true,
            stats: FrameStats::default(),
            lock_surface: None,
            powered: true,
            frame_seq: 0,
            damaged_frames: 0,
            last_frame: None,
            presented: None,
            refresh,
            gamma: false,
            gamma_client: false,
            deskbar_geometry: None,
        }
    }
}

/// The session lock.
#[derive(Default)]
pub enum LockState {
    #[default]
    Unlocked,
    /// A client asked to lock; confirmed once every output shows its lock
    /// surface (or black).
    Locking(SessionLocker, Instant),
    Locked,
}

impl LockState {
    pub fn is_locked(&self) -> bool {
        !matches!(self, LockState::Unlocked)
    }
}

pub struct State {
    pub backend: Backend,
    pub az: Aizome,
    /// The compositor's logic: the loaded library and its state.
    pub lg: LogicHost,
}

/// Scope for [`Aizome::visit_surfaces`].
#[derive(Clone, Copy)]
pub enum SurfaceScope<'a> {
    AllOutputs,
    ForOutput(&'a Output),
}

/// Every client surface category tracked by the compositor. Match exhaustively
/// (no wildcards) so adding a new surface kind triggers a compile error at
/// every post-frame, pacing, and output teardown consumer.
pub enum SurfaceEntry<'a> {
    Window(&'a Mapped),
    Layer(&'a LayerSurface),
    X11OverrideRedirect(&'a X11Surface),
    Lock(&'a Output, &'a LockSurface),
    Cursor(&'a WlSurface),
    DndIcon(&'a WlSurface),
    Unmapped(&'a Unmapped),
}

// Protocol states live here to keep their globals alive; not all are read.
#[allow(dead_code)]
pub struct Aizome {
    pub dh: DisplayHandle,
    pub lh: LoopHandle<'static, State>,
    pub signal: LoopSignal,
    pub clock: Clock<Monotonic>,
    pub socket_name: OsString,
    pub start: Instant,
    pub options: crate::cli::Options,

    pub compositor: CompositorState,
    pub xdg_shell: XdgShellState,
    pub xdg_decoration: XdgDecorationState,
    pub xdg_dialog: XdgDialogState,
    pub layer_shell: WlrLayerShellState,
    pub shm: ShmState,
    pub dmabuf: DmabufState,
    pub dmabuf_global: Option<DmabufGlobal>,
    pub seat_state: SeatState<State>,
    pub data_device: DataDeviceState,
    pub primary_selection: PrimarySelectionState,
    pub wlr_data_control: WlrDataControlState,
    pub ext_data_control: ExtDataControlState,
    pub output_manager: OutputManagerState,
    pub viewporter: ViewporterState,
    pub presentation: PresentationState,
    pub fractional_scale: FractionalScaleManagerState,
    pub xdg_activation: XdgActivationState,
    pub xdg_foreign: XdgForeignState,
    pub session_lock: SessionLockManagerState,
    pub idle_notifier: IdleNotifierState<State>,
    pub idle_inhibit: IdleInhibitManagerState,
    pub shortcuts_inhibit: KeyboardShortcutsInhibitState,
    pub pointer_constraints: PointerConstraintsState,
    pub relative_pointer: RelativePointerManagerState,
    pub pointer_gestures: PointerGesturesState,
    pub pointer_warp: PointerWarpManager,
    pub xwayland_shell: XWaylandShellState,
    pub xwayland_keyboard_grab: XWaylandKeyboardGrabState,
    pub xwayland: crate::xwayland::XWaylandManager,
    /// Override-redirect X11 windows (menus, tooltips, popups), bottom-to-top.
    pub x11_override_redirect: Vec<crate::xwayland::OverrideRedirect>,
    pub cursor_shape: CursorShapeManagerState,
    pub single_pixel: SinglePixelBufferState,
    pub text_input: TextInputManagerState,
    pub input_method: InputMethodManagerState,
    pub virtual_keyboard: VirtualKeyboardManagerState,
    pub security_context: SecurityContextState,
    pub content_type: ContentTypeState,
    pub tablet: TabletManagerState,
    pub system_bell: smithay::wayland::xdg_system_bell::XdgSystemBellState,
    pub alpha_modifier: AlphaModifierState,
    pub fifo: FifoManagerState,
    pub commit_timing: CommitTimingManagerState,
    /// What lets commits waiting on fifo barriers and times through.
    pub pacing: crate::pacing::Pacing,
    pub foreign_toplevel_list: ForeignToplevelListState,
    pub foreign_toplevel_mgmt: ForeignToplevelManagerState,
    pub screencopy: ScreencopyManagerState,
    pub output_management: OutputManagementState,

    pub seat: Seat<State>,
    pub popups: PopupManager,
    pub outputs: Vec<Output>,
    /// Outputs turned off: out of the layout, kept to turn on again.
    pub disabled_outputs: Vec<Output>,
    /// Outputs showing another's picture: (mirror, source). Out of the
    /// layout; the backend still drives them.
    pub mirrors: Vec<(Output, Output)>,
    /// The main display, as chosen for this session over IPC.
    pub primary_override: Option<String>,
    pub night: crate::night::Night,
    pub out: HashMap<Output, OutputState>,

    /// Every mapped toplevel, by its id.
    pub windows: HashMap<WinId, Mapped>,
    pub by_surface: HashMap<WlSurface, WinId>,
    pub unmapped: Vec<Unmapped>,
    next_win: WinId,
    /// What the logic last said about the desktop as a whole.
    pub view: View,
    /// Layer surfaces' last frames, kept while the logic moves them away.
    pub ghosts: Vec<crate::ghosts::Ghost>,
    pub next_ghost: u64,
    /// Window positions or visibility changed: all windows' surface outputs
    /// need updating.
    pub window_outputs_dirty: bool,
    /// Specific windows whose popup/subsurface tree changed and need their
    /// outputs refreshed without scanning every other window.
    pub dirty_output_windows: HashSet<WinId>,
    /// Live surfaces last seen in each popup's subsurface tree, so a child
    /// whose `wl_subsurface` is destroyed while its `wl_surface` stays alive
    /// still gets `wl_surface.leave`.
    pub popup_surfaces: HashMap<ObjectId, Vec<WlSurface>>,
    /// Outputs came, went or changed: the logic hears it before the next
    /// frame.
    pub outputs_dirty: bool,

    pub settings: Settings,
    /// The setting at session startup, independent of renderer overrides or
    /// fallback. Only later edits should request another login.
    pub startup_renderer: aizome_config::RendererChoice,
    pub palette: Palette,
    /// Ctrl+Alt+Del's overlay, drawn and run by the core so it works
    /// whatever the logic does.
    pub recovery: crate::recovery::Recovery,
    /// Text and app icons, for the core's overlays and the logic's
    /// decorations alike (kept across reloads).
    pub labels: crate::text::Labels,
    pub icons: crate::icons::Icons,
    pub ipc: IpcServer,

    pub cursor_status: CursorImageStatus,
    pub cursor_theme: CursorTheme,
    /// A cursor shown instead of the client's (resize arrows over frame
    /// edges, the arrow over tabs), set by the logic.
    pub cursor_override: Option<smithay::input::pointer::CursorIcon>,
    /// Where the pointer is (kept beside smithay's, which sits behind a lock
    /// held during pointer callbacks).
    pub pointer_pos: Point<f64, Logical>,
    /// The pointer hasn't moved since the compositor started: what's drawn
    /// under it hears it as it appears (`point_at_new_surface`).
    pub pointer_resting: bool,
    /// The surface the pointer last told about and where on it, so a
    /// motion that changes neither stays unsent (see `Focus::motion`).
    pub pointer_sent: Option<(crate::focus::Focus, Point<f64, Logical>)>,
    /// Shown in the stack-drop feedback and the grab cursors.
    pub dnd_icon: Option<WlSurface>,
    /// Where the drag icon is, relative to the pointer.
    pub dnd_offset: Point<i32, Logical>,
    /// A layer surface that took keyboard focus on demand (by a click).
    pub layer_focus: Option<WlSurface>,
    /// The popup grab in force, if any.
    pub popup_grab: Option<crate::focus::PopupGrabbed>,
    /// Open popups in the order they opened (the popup layer's stacking).
    pub popup_order: Vec<smithay::desktop::PopupKind>,
    pub lock: LockState,
    /// Keys whose presses a binding swallowed, so their releases are
    /// swallowed too.
    pub suppressed_keys: HashSet<Keycode>,
    /// Command-key translation in force for these pressed keys.
    pub translated_keys: HashSet<Keycode>,
    /// The keyboards that type, and whose keymap is in force.
    pub keyboards: crate::keyboards::Keyboards,
    /// Surfaces that keep the screen awake (idle-inhibit): apps' holds.
    pub idle_inhibitors: crate::idle::IdleInhibitors,
    /// Activation tokens that may move focus.
    pub valid_tokens: HashSet<String>,
    pub idle: crate::idle::IdleState,
    /// What has the displays off: idleness, IPC, the laptop's lid.
    pub power: crate::power::Power,
    pub children: crate::session::Children,
    /// Buttons whose presses the seat was given and whose releases it
    /// hasn't been yet. The seat ends its grabs (a client's implicit grab,
    /// a drag and drop) only when it holds no button, so every press it
    /// sees must be followed by its release, whatever overlay comes up in
    /// between ([`State::forward_button`]).
    pub forwarded_buttons: HashSet<u32>,
    /// Timer armed while any Wayland client's flush hit `WouldBlock`.
    flush_retry: Option<RegistrationToken>,
    /// Consecutive `flush_retry` timer ticks while clients remained backed up.
    flush_retry_ticks: u32,
    /// Clients whose last flush returned `WouldBlock`, so `get_client_data` is
    /// only queried on transitions instead of every loop iteration.
    backed_up_clients: HashSet<ClientId>,
    /// Scratch set swapped with `backed_up_clients` on each flush pass to prune
    /// disconnected clients in linear time without reallocating.
    backed_up_next: HashSet<ClientId>,
    /// Scratch buffer of connected client ids reused by `flush_clients`.
    flush_clients_buf: Vec<ClientId>,
    /// Serial of the latest pointer button press (used by X11 `_NET_WM_MOVERESIZE`).
    pub last_button_serial: Option<Serial>,
}

impl State {
    /// Sets up the Wayland display and every global; the backend adds
    /// outputs afterwards.
    pub fn new(
        display: Display<State>,
        lh: LoopHandle<'static, State>,
        signal: LoopSignal,
        backend: Backend,
        options: crate::cli::Options,
        settings: Settings,
    ) -> State {
        let dh = display.handle();
        let clock = Clock::new();
        // A kiosk (the TV) shows no pointer until a mouse moves it.
        let first_cursor = if options.kiosk { CursorImageStatus::Hidden } else { CursorImageStatus::default_named() };

        let socket = match &options.socket {
            Some(name) => ListeningSocketSource::with_name(name).expect("bind the Wayland socket"),
            None => ListeningSocketSource::new_auto().expect("bind a Wayland socket"),
        };
        let socket_name = socket.socket_name().to_os_string();
        lh.insert_source(socket, |stream, _, state| {
            if let Err(e) = state.az.dh.insert_client(stream, Arc::new(ClientState::default())) {
                warn!("couldn't add a Wayland client: {e}");
            }
        })
        .expect("listen for Wayland clients");
        lh.insert_source(Generic::new(display, Interest::READ, Mode::Level), |_, display, state| {
            // Safety: the display isn't dropped while its source is alive.
            unsafe {
                display.get_mut().dispatch_clients(state).unwrap();
            }
            Ok(PostAction::Continue)
        })
        .expect("dispatch Wayland clients");
        info!("listening on {}", socket_name.to_string_lossy());

        let compositor = CompositorState::new_v6::<State>(&dh);
        let xdg_shell = XdgShellState::new_with_capabilities::<State>(
            &dh,
            [
                smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::WmCapabilities::Fullscreen,
                smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::WmCapabilities::Maximize,
                smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::WmCapabilities::Minimize,
                smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::WmCapabilities::WindowMenu,
            ],
        );
        let xdg_decoration = XdgDecorationState::new::<State>(&dh);
        let xdg_dialog = XdgDialogState::new::<State>(&dh);
        let layer_shell = WlrLayerShellState::new_with_filter::<State, _>(&dh, client_is_privileged);
        let shm = ShmState::new::<State>(&dh, vec![]);
        let mut seat_state = SeatState::new();
        let data_device = DataDeviceState::new::<State>(&dh);
        let primary_selection = PrimarySelectionState::new::<State>(&dh);
        let wlr_data_control =
            WlrDataControlState::new::<State, _>(&dh, Some(&primary_selection), client_is_privileged);
        let ext_data_control =
            ExtDataControlState::new::<State, _>(&dh, Some(&primary_selection), client_is_privileged);
        let output_manager = OutputManagerState::new_with_xdg_output::<State>(&dh);
        let viewporter = ViewporterState::new::<State>(&dh);
        let presentation = PresentationState::new::<State>(&dh, clock.id() as u32);
        let fractional_scale = FractionalScaleManagerState::new::<State>(&dh);
        let xdg_activation = XdgActivationState::new::<State>(&dh);
        let xdg_foreign = XdgForeignState::new::<State>(&dh);
        let session_lock = SessionLockManagerState::new::<State, _>(&dh, client_is_privileged);
        let idle_notifier = IdleNotifierState::new(&dh, lh.clone());
        let idle_inhibit = IdleInhibitManagerState::new::<State>(&dh);
        let shortcuts_inhibit = KeyboardShortcutsInhibitState::new::<State>(&dh);
        let pointer_constraints = PointerConstraintsState::new::<State>(&dh);
        let relative_pointer = RelativePointerManagerState::new::<State>(&dh);
        let pointer_gestures = PointerGesturesState::new::<State>(&dh);
        let pointer_warp = PointerWarpManager::new::<State>(&dh);
        let xwayland_shell = XWaylandShellState::new::<State>(&dh);
        let xwayland_keyboard_grab = XWaylandKeyboardGrabState::new::<State>(&dh);
        let cursor_shape = CursorShapeManagerState::new::<State>(&dh);
        let single_pixel = SinglePixelBufferState::new::<State>(&dh);
        let text_input = TextInputManagerState::new::<State>(&dh);
        let input_method = InputMethodManagerState::new::<State, _>(&dh, client_is_privileged);
        let virtual_keyboard = VirtualKeyboardManagerState::new::<State, _>(&dh, client_is_privileged);
        let security_context = SecurityContextState::new::<State, _>(&dh, client_is_privileged);
        let content_type = ContentTypeState::new::<State>(&dh);
        let tablet = TabletManagerState::new::<State>(&dh);
        crate::protocols::toplevel_icon::create_global(&dh);
        crate::protocols::toplevel_tag::create_global(&dh);
        let system_bell = smithay::wayland::xdg_system_bell::XdgSystemBellState::new::<State>(&dh);
        let alpha_modifier = AlphaModifierState::new::<State>(&dh);
        let fifo = FifoManagerState::new::<State>(&dh);
        let commit_timing = CommitTimingManagerState::new::<State>(&dh);
        let foreign_toplevel_list = ForeignToplevelListState::new_with_filter::<State>(&dh, client_is_privileged);
        let foreign_toplevel_mgmt = ForeignToplevelManagerState::new(&dh, client_is_privileged);
        let screencopy = ScreencopyManagerState::new(&dh, client_is_privileged);
        crate::protocols::gamma_control::create_global(&dh, client_is_privileged);
        let output_management = OutputManagementState::new(&dh, client_is_privileged);

        let mut seat = seat_state.new_wl_seat(&dh, backend.seat_name());
        seat.add_pointer();
        let k = &settings.input.keyboard;
        // Other keyboards' keymap, until one with keys of its own types.
        let spec = crate::keyboards::KeymapSpec {
            layout: k.layouts.join(","),
            variant: k.variant.clone(),
            model: k.model.clone(),
            options: k.options.clone(),
        };
        if let Err(e) = seat.add_keyboard(spec.xkb(), k.repeat_delay as i32, k.repeat_rate as i32) {
            warn!("keyboard layout {} failed ({e:?}); using the default", spec.layout);
            seat.add_keyboard(XkbConfig::default(), k.repeat_delay as i32, k.repeat_rate as i32)
                .expect("a keyboard with the default layout");
        }
        let keyboards = crate::keyboards::Keyboards::new(spec);
        // Settings' "Num Lock on at start".
        if k.numlock
            && let Some(kb) = seat.get_keyboard()
        {
            let mut mods = kb.modifier_state();
            mods.num_lock = true;
            kb.set_modifier_state(mods);
        }
        seat.add_touch();

        let palette = crate::config::palette_for(&settings);
        let cursor_theme = CursorTheme::load(&settings.appearance.cursor_theme, settings.appearance.cursor_size);
        let ipc = IpcServer::new();

        let az = Aizome {
            dh: dh.clone(),
            lh: lh.clone(),
            signal,
            clock,
            socket_name,
            start: Instant::now(),
            options,
            compositor,
            xdg_shell,
            xdg_decoration,
            xdg_dialog,
            layer_shell,
            shm,
            dmabuf: DmabufState::new(),
            dmabuf_global: None,
            seat_state,
            data_device,
            primary_selection,
            wlr_data_control,
            ext_data_control,
            output_manager,
            viewporter,
            presentation,
            fractional_scale,
            xdg_activation,
            xdg_foreign,
            session_lock,
            idle_notifier,
            idle_inhibit,
            shortcuts_inhibit,
            pointer_constraints,
            relative_pointer,
            pointer_gestures,
            pointer_warp,
            xwayland_shell,
            xwayland_keyboard_grab,
            xwayland: Default::default(),
            x11_override_redirect: Vec::new(),
            cursor_shape,
            single_pixel,
            text_input,
            input_method,
            virtual_keyboard,
            security_context,
            content_type,
            tablet,
            system_bell,
            alpha_modifier,
            fifo,
            commit_timing,
            pacing: Default::default(),
            foreign_toplevel_list,
            foreign_toplevel_mgmt,
            screencopy,
            output_management,
            seat,
            popups: PopupManager::default(),
            outputs: Vec::new(),
            disabled_outputs: Vec::new(),
            mirrors: Vec::new(),
            primary_override: None,
            night: crate::night::Night::default(),
            out: HashMap::new(),
            windows: HashMap::new(),
            by_surface: HashMap::new(),
            unmapped: Vec::new(),
            next_win: 1,
            view: View::default(),
            ghosts: Vec::new(),
            next_ghost: 0,
            window_outputs_dirty: false,
            dirty_output_windows: HashSet::new(),
            popup_surfaces: HashMap::new(),
            outputs_dirty: false,
            recovery: Default::default(),
            labels: {
                let mut l = crate::text::Labels::new();
                l.warm_up();
                l
            },
            icons: crate::icons::Icons::new(),
            ipc,
            palette,
            startup_renderer: settings.renderer_choice(),
            settings,
            cursor_status: first_cursor,
            cursor_override: None,
            pointer_pos: Point::from((0.0, 0.0)),
            pointer_resting: true,
            pointer_sent: None,
            cursor_theme,
            dnd_icon: None,
            dnd_offset: (0, 0).into(),
            layer_focus: None,
            popup_grab: None,
            popup_order: Vec::new(),
            lock: LockState::Unlocked,
            suppressed_keys: HashSet::new(),
            translated_keys: HashSet::new(),
            keyboards,
            idle_inhibitors: Default::default(),
            valid_tokens: HashSet::new(),
            idle: Default::default(),
            power: Default::default(),
            children: Default::default(),
            forwarded_buttons: HashSet::new(),
            flush_retry: None,
            flush_retry_ticks: 0,
            backed_up_clients: HashSet::new(),
            backed_up_next: HashSet::new(),
            flush_clients_buf: Vec::new(),
            last_button_serial: None,
        };
        State { backend, az, lg: LogicHost::default() }
    }

    /// Runs after every batch of events: tidies up, rolls a failed logic
    /// back, renders what is due, and sends everything queued to clients.
    pub fn on_loop_iteration(&mut self) {
        self.az.popups.cleanup();
        self.check_popup_grab();
        self.az.prune_popups();
        self.refresh_windows();
        // The safe point between frames: no logic code is on the stack.
        self.recover_logic();
        if std::mem::take(&mut self.az.outputs_dirty) {
            // An output that came while the displays are off, or a panel
            // behind the closed lid, goes dark before its first frame.
            self.apply_power();
            // Flush Wayland output/xdg-output changes to Xwayland BEFORE
            // syncing RandR primary output so Xwayland sees the updated
            // wl_output list first.
            self.flush_clients();
            crate::xwayland::sync_outputs(self);
            self.lg_call((), |vt, st| (vt.outputs_changed)(st));
            if self.az.lock.is_locked() {
                // The keyboard may still point at a lock surface on the
                // display that just went away. Select a surviving prompt
                // even when no new surface needs to be created.
                self.update_keyboard_focus();
            }
        }
        self.lg_call((), |vt, st| (vt.loop_iteration)(st));
        self.lg_call((), |vt, st| (vt.publish)(st));
        self.az.refresh_window_outputs();
        self.az.ipc.flush();
        crate::protocols::foreign_toplevel::refresh(self);
        self.redraw_due();
        self.check_lock();
        crate::protocols::screencopy::flush_pending(self);
        self.flush_clients();
    }

    /// Flushes outgoing Wayland buffers per client. When any client's socket
    /// returns `WouldBlock`, marks it as backed up and arms a retry timer with
    /// bounded backoff so queued events drain promptly once the client reads
    /// again without spinning forever if a client stays paused.
    fn flush_clients(&mut self) {
        let mut backend = self.az.dh.backend_handle();
        let mut clients = std::mem::take(&mut self.az.flush_clients_buf);
        clients.clear();
        // `with_all_clients` holds the backend lock, so collect ids first.
        backend.with_all_clients(|id| clients.push(id));

        let mut prev_backed_up = std::mem::take(&mut self.az.backed_up_clients);
        let mut next_backed_up = std::mem::take(&mut self.az.backed_up_next);
        next_backed_up.clear();
        let mut newly_backed_up = false;
        for id in &clients {
            match backend.flush(Some(id.clone())) {
                Ok(()) => {
                    if prev_backed_up.contains(id)
                        && let Ok(data) = backend.get_client_data(id.clone())
                        && let Some(cs) = (*data).downcast_ref::<ClientState>()
                    {
                        cs.backed_up.store(false, Ordering::Relaxed);
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if !prev_backed_up.contains(id) {
                        newly_backed_up = true;
                        if let Ok(data) = backend.get_client_data(id.clone())
                            && let Some(cs) = (*data).downcast_ref::<ClientState>()
                        {
                            cs.backed_up.store(true, Ordering::Relaxed);
                        }
                    }
                    next_backed_up.insert(id.clone());
                }
                Err(e) if matches!(e.kind(), ErrorKind::BrokenPipe | ErrorKind::ConnectionReset) => {
                    // Leave `cs.backed_up` intact until `disconnected()` runs so
                    // a client dropped while backed up still logs why.
                }
                Err(e) => {
                    warn!(client = ?id, "flushing client: {e}");
                }
            }
        }
        let any_backed_up = !next_backed_up.is_empty();
        prev_backed_up.clear();
        self.az.backed_up_clients = next_backed_up;
        self.az.backed_up_next = prev_backed_up;
        self.az.flush_clients_buf = clients;

        if any_backed_up {
            if newly_backed_up {
                // Give a newly backed-up client a fresh fast window; only
                // re-arm the timer if it had already backed off.
                if self.az.flush_retry_ticks >= FLUSH_RETRY_FAST_TICKS
                    && let Some(token) = self.az.flush_retry.take()
                {
                    self.az.lh.remove(token);
                }
                self.az.flush_retry_ticks = 0;
            }
            if self.az.flush_retry.is_none() {
                self.az.flush_retry_ticks = 0;
                self.az.flush_retry = self
                    .az
                    .lh
                    .insert_source(Timer::from_duration(FLUSH_RETRY_INITIAL), |_, _, state: &mut State| {
                        state.az.flush_retry_ticks = state.az.flush_retry_ticks.saturating_add(1);
                        TimeoutAction::ToDuration(flush_retry_delay(state.az.flush_retry_ticks))
                    })
                    .ok();
            }
        } else {
            self.az.flush_retry_ticks = 0;
            if let Some(token) = self.az.flush_retry.take() {
                self.az.lh.remove(token);
            }
        }
    }

    /// Renders the outputs whose redraw is queued and due.
    pub fn redraw_due(&mut self) {
        let mut outputs: Vec<Output> = self.az.outputs.clone();
        outputs.extend(self.az.mirrors.iter().map(|(m, _)| m.clone()));
        let mut released = false;
        for output in outputs {
            let queued = self.az.out.get(&output).is_some_and(|o| o.redraw_queued);
            if !queued || !self.backend.frame_due(&mut self.az, &output) {
                continue;
            }
            // Timestamped commits due when this frame shows go in it.
            released |= self.release_timed(&output);
            // A mirror shows its source's picture, pointer and all.
            let source = self.az.mirror_source(&output);
            let started = Instant::now();
            let scene = match &source {
                Some(s) => self.scene(s, crate::scene::Purpose::Capture { cursor: true }),
                None => self.scene(&output, crate::scene::Purpose::Screen),
            };
            let clear = crate::render::clear_color(&self.az);
            self.backend.redraw(&mut self.az, &output, scene, clear, started);
            released |= self.release_cleared();
        }
        if released {
            // What came through draws next, maybe on an output already
            // passed over: come round again.
            self.az.signal.wakeup();
        }
    }

    /// Drops windows whose clients went away without saying so.
    fn refresh_windows(&mut self) {
        let dead: Vec<WinId> = self.az.windows.values().filter(|m| !m.alive()).map(|m| m.id).collect();
        for id in dead {
            self.unmap_window(id);
        }
        self.az.unmapped.retain(|u| u.window.toplevel().is_some_and(|t| t.alive()));
        crate::xwayland::reap_dead_override_redirects(self);
    }

    /// Takes in what the logic says about the windows: each one's place
    /// and state, and the desktop's. Surfaces' outputs follow changes.
    pub fn publish_view(&mut self, view: View, windows: impl IntoIterator<Item = (WinId, WinView)>) {
        let stacking_changed = view.stacking != self.az.view.stacking;
        let mut moved = stacking_changed;
        let mut x11_moved: Vec<(X11Surface, Rect, bool)> = Vec::new();
        let mut x11_hidden_changed: Vec<(X11Surface, bool)> = Vec::new();
        for (id, w) in windows {
            if let Some(m) = self.az.windows.get_mut(&id)
                && m.view != w
            {
                let rect_changed = m.view.rect != w.rect;
                let size_changed = m.view.rect.w != w.rect.w || m.view.rect.h != w.rect.h;
                let shown_changed = m.view.shown != w.shown;
                moved |= rect_changed || shown_changed;
                if let Some(x11) = m.x11() {
                    if rect_changed {
                        x11_moved.push((x11.clone(), w.rect, size_changed));
                    }
                    if shown_changed {
                        x11_hidden_changed.push((x11.clone(), !w.shown));
                    }
                }
                m.view = w;
            }
        }
        if moved {
            self.az.window_outputs_dirty = true;
        }
        self.az.view = view;
        for (x11, hidden) in x11_hidden_changed {
            let _ = x11.set_hidden(hidden);
        }
        for (x11, rect, size_changed) in x11_moved {
            if size_changed {
                crate::xwayland::sync_x11_geometry(&x11, rect);
            } else {
                crate::xwayland::sync_x11_position(&x11, rect.x, rect.y);
            }
        }
        if stacking_changed {
            crate::xwayland::sync_stacking(self);
        }
    }
}

impl Aizome {
    // ---- outputs ---------------------------------------------------------

    /// An output's rectangle in the global layout, in points.
    pub fn output_geometry(&self, output: &Output) -> Rectangle<i32, Logical> {
        let loc = output.current_location();
        let size = self
            .output_pixels(output)
            .map(|size| size.to_f64().to_logical(output.current_scale().fractional_scale()).to_i32_round())
            .unwrap_or_else(|| Size::from((0, 0)));
        Rectangle::new(loc, size)
    }

    /// An output's size in pixels, as it's drawn and captured: its mode's,
    /// turned by its transform.
    pub fn output_pixels(&self, output: &Output) -> Option<Size<i32, Physical>> {
        output.current_mode().map(|m| output.current_transform().transform_size(m.size))
    }

    pub fn output_rect(&self, output: &Output) -> Rect {
        to_rect(self.output_geometry(output))
    }

    /// The area left for windows: the output minus layer-shell exclusive
    /// zones.
    pub fn usable_area(&self, output: &Output) -> Rect {
        let geo = self.output_geometry(output);
        let map = layer_map_for_output(output);
        let mut zone = map.non_exclusive_zone();
        zone.loc += geo.loc;
        to_rect(zone)
    }

    /// The Deskbar's rectangle on an output, if the shell shows one.
    pub fn deskbar_rect(&self, output: &Output) -> Option<Rect> {
        let geo = self.output_geometry(output);
        let map = layer_map_for_output(output);
        let layer = map.layers().find(|l| l.namespace() == "aizome-deskbar")?;
        let mut r = map.layer_geometry(layer)?;
        r.loc += geo.loc;
        Some(to_rect(r))
    }

    pub fn output_by_name(&self, name: &str) -> Option<Output> {
        self.outputs.iter().find(|o| o.name() == name).cloned()
    }

    /// The output containing a point, or the first.
    pub fn output_at(&self, p: Point<f64, Logical>) -> Option<Output> {
        self.outputs
            .iter()
            .find(|o| self.output_geometry(o).to_f64().contains(p))
            .or_else(|| self.outputs.first())
            .cloned()
    }

    /// The output showing most of a rectangle.
    pub fn output_for_rect(&self, r: Rect) -> Option<Output> {
        let best = self
            .outputs
            .iter()
            .map(|o| (o, self.output_rect(o).intersection(r).map(|i| i.area()).unwrap_or(0)))
            .max_by_key(|(_, a)| *a);
        match best {
            Some((o, a)) if a > 0 => Some(o.clone()),
            _ => self.output_at(Point::from((r.x as f64, r.y as f64))),
        }
    }

    /// Where new windows go: the output under the pointer.
    pub fn active_output(&self) -> Option<Output> {
        // Our copy of the pointer's place: asking the pointer from inside its
        // callbacks would deadlock on its lock.
        let p = self.pointer_pos;
        self.output_at(p)
    }

    pub fn queue_redraw(&mut self, output: &Output) {
        if let Some(o) = self.out.get_mut(output) {
            o.redraw_queued = true;
        }
    }

    pub fn queue_redraw_all(&mut self) {
        for o in self.out.values_mut() {
            o.redraw_queued = true;
        }
    }

    /// Queues a redraw on every output a rectangle (a window's content)
    /// touches, with room for its decorations.
    pub fn queue_redraw_rect(&mut self, r: Rect) {
        let r = r.grow(self.view.outset);
        let hit: Vec<Output> = self.outputs.iter().filter(|o| self.output_rect(o).intersects(r)).cloned().collect();
        for o in hit {
            self.queue_redraw(&o);
        }
    }

    // ---- windows -----------------------------------------------------------

    pub fn window_for_surface(&self, surface: &WlSurface) -> Option<WinId> {
        self.by_surface.get(surface).copied()
    }

    /// A new window's id.
    pub fn next_window_id(&mut self) -> WinId {
        let id = self.next_win;
        self.next_win += 1;
        id
    }

    /// Where the logic last put a window (its content), if it shows.
    pub fn window_rect(&self, id: WinId) -> Option<Rect> {
        self.windows.get(&id).map(|m| m.view.rect)
    }

    /// A window's app id (what its client says).
    pub fn window_app(&self, id: WinId) -> Option<String> {
        self.windows.get(&id).map(|m| m.app_id_and_title().0)
    }

    /// The process behind a window (its client's credentials, or the cached
    /// authoritative X11 client PID for XWayland windows).
    pub fn window_pid(&self, id: WinId) -> Option<i32> {
        let m = self.windows.get(&id)?;
        if let Some(x11) = m.x11() {
            return self.xwayland.cached_pid(x11.window_id());
        }
        use smithay::reexports::wayland_server::Resource;
        let surface = m.surface()?;
        let client = self.dh.get_client(surface.id()).ok()?;
        client.get_credentials(&self.dh).ok().map(|c| c.pid)
    }

    /// An app's windows.
    pub fn windows_of_app(&self, app: &str) -> Vec<WinId> {
        let mut v: Vec<WinId> =
            self.windows.keys().copied().filter(|id| self.window_app(*id).as_deref() == Some(app)).collect();
        v.sort();
        v
    }

    /// Apps with windows, most recently used first, each with its windows
    /// in focus order (every window, on every Desk), as the logic last
    /// said.
    pub fn apps_mru(&self) -> Vec<(String, Vec<WinId>)> {
        let mut order: Vec<WinId> = self.view.mru.iter().copied().filter(|id| self.windows.contains_key(id)).collect();
        let mut rest: Vec<WinId> = self.windows.keys().copied().filter(|id| !order.contains(id)).collect();
        rest.sort();
        order.extend(rest);
        let mut apps: Vec<(String, Vec<WinId>)> = Vec::new();
        for id in order {
            let app = self.window_app(id).unwrap_or_default();
            match apps.iter_mut().find(|(a, _)| *a == app) {
                Some((_, ws)) => ws.push(id),
                None => apps.push((app, vec![id])),
            }
        }
        apps
    }

    /// Whether a window shows now (as the logic last said).
    pub fn window_shown(&self, id: WinId) -> bool {
        self.windows.get(&id).is_some_and(|m| m.view.shown)
    }

    /// Updates `wl_surface.enter` / `leave` for every surface in `surface`'s
    /// subsurface tree placed at `global_origin` across all active outputs,
    /// using the exact same global surface origin used for rendering.
    pub fn update_surface_tree_outputs(&self, surface: &WlSurface, global_origin: Point<i32, Logical>, shown: bool) {
        for o in &self.outputs {
            let overlap = shown.then(|| {
                let og = self.output_geometry(o);
                Rectangle::new(og.loc - global_origin, og.size)
            });
            output_update(o, overlap, surface);
        }
    }

    /// Updates `wl_surface.enter` / `leave` for a popup's subsurface tree and
    /// clears output membership for any child whose `wl_subsurface` was
    /// destroyed while its `wl_surface` stayed alive.
    pub fn update_popup_tree_outputs(&mut self, surface: &WlSurface, global_origin: Point<i32, Logical>, shown: bool) {
        let mut current = Vec::new();
        with_surface_tree_downward(
            surface,
            (),
            |_, _, _| TraversalAction::DoChildren(()),
            |wl, _, _| current.push(wl.clone()),
            |_, _, _| true,
        );
        if let Some(prev) = self.popup_surfaces.get(&surface.id()) {
            for old in prev {
                if old.alive() && !current.iter().any(|c| c == old) {
                    for o in &self.outputs {
                        output_update(o, None, old);
                    }
                }
            }
        }
        self.update_surface_tree_outputs(surface, global_origin, shown);
        if shown {
            self.popup_surfaces.insert(surface.id(), current);
        } else {
            self.popup_surfaces.remove(&surface.id());
        }
    }

    /// Reconciles `wl_surface.enter` / `leave` for all popups anchored to
    /// layers on `output` using their exact global render origins.
    pub fn refresh_layer_popups(&mut self, output: &Output) {
        let layer_surfaces: Vec<WlSurface> =
            layer_map_for_output(output).layers().map(|l| l.wl_surface().clone()).collect();
        for layer_wl in layer_surfaces {
            let Some((root_origin, _, crate::input::Owner::Layer)) = self.popup_root(&layer_wl) else {
                continue;
            };
            let popups: Vec<_> = PopupManager::popups_for_surface(&layer_wl).collect();
            for (p, offset) in popups {
                self.update_popup_tree_outputs(p.wl_surface(), root_origin + offset - p.geometry().loc, true);
            }
        }
    }

    /// Clears `wl_surface.enter` membership for `surface`'s tree across all
    /// active outputs (used when a popup role is destroyed or dismissed while
    /// its `wl_surface` remains alive).
    pub fn leave_surface_tree(&mut self, surface: &WlSurface) {
        for o in &self.outputs {
            output_update(o, None, surface);
        }
        if let Some(prev) = self.popup_surfaces.remove(&surface.id()) {
            for old in prev {
                if old.alive() {
                    for o in &self.outputs {
                        output_update(o, None, &old);
                    }
                }
            }
        }
    }

    /// Updates `wl_surface.enter` / `leave` for one mapped window's toplevel
    /// and popup surface trees from their exact global render origins.
    fn refresh_mapped_window_outputs(&mut self, id: WinId) {
        let Some((wl, shown, rect_loc, origin)) = self.windows.get(&id).and_then(|m| {
            let wl = m.window.wl_surface()?.into_owned();
            let rect_loc = Point::from((m.view.rect.x, m.view.rect.y));
            let origin = rect_loc - m.window.geometry().loc;
            Some((wl, m.view.shown, rect_loc, origin))
        }) else {
            return;
        };
        self.update_surface_tree_outputs(&wl, origin, shown);
        let popups: Vec<_> = PopupManager::popups_for_surface(&wl).collect();
        for (popup, offset) in popups {
            // Same global surface origin as `popups.rs` (`placed_popups`):
            // `rect.loc + popup_offset - popup.geometry().loc`, avoiding
            // `Window::refresh`'s `p - g` offset and per-output stale cache.
            let popup_origin = rect_loc + offset - popup.geometry().loc;
            self.update_popup_tree_outputs(popup.wl_surface(), popup_origin, shown);
        }
    }

    /// Updates `wl_surface.enter` / `leave` for all mapped X11 override-redirect
    /// windows from their exact global render origins.
    pub fn refresh_override_redirect_outputs(&self) {
        for or in &self.x11_override_redirect {
            if let Some(wl) = or.wl_surface() {
                self.update_surface_tree_outputs(&wl, or.surface.last_configure().loc, true);
            }
        }
    }

    /// Visits every client surface category tracked by the compositor so
    /// post-frame, pacing, and output teardown loops share one canonical
    /// enumeration (exhaustive `match` on [`SurfaceEntry`] makes forgetting a
    /// surface kind a compile-time error).
    pub fn visit_surfaces(&self, scope: SurfaceScope<'_>, mut f: impl FnMut(SurfaceEntry<'_>)) {
        for m in self.windows.values() {
            f(SurfaceEntry::Window(m));
        }
        for or in &self.x11_override_redirect {
            f(SurfaceEntry::X11OverrideRedirect(&or.surface));
        }
        match scope {
            SurfaceScope::ForOutput(output) => {
                let map = layer_map_for_output(output);
                for layer in map.layers() {
                    f(SurfaceEntry::Layer(layer));
                }
                drop(map);
                if let Some(lock) = self.out.get(output).and_then(|o| o.lock_surface.as_ref()) {
                    f(SurfaceEntry::Lock(output, lock));
                }
            }
            SurfaceScope::AllOutputs => {
                for output in &self.outputs {
                    let map = layer_map_for_output(output);
                    for layer in map.layers() {
                        f(SurfaceEntry::Layer(layer));
                    }
                    drop(map);
                    if let Some(lock) = self.out.get(output).and_then(|o| o.lock_surface.as_ref()) {
                        f(SurfaceEntry::Lock(output, lock));
                    }
                }
            }
        }
        if let CursorImageStatus::Surface(s) = &self.cursor_status {
            f(SurfaceEntry::Cursor(s));
        }
        if let Some(icon) = &self.dnd_icon {
            f(SurfaceEntry::DndIcon(icon));
        }
        for u in &self.unmapped {
            f(SurfaceEntry::Unmapped(u));
        }
    }

    /// Updates which outputs each dirty window's surfaces (and popups) are on.
    pub fn refresh_window_outputs(&mut self) {
        let all_dirty = self.window_outputs_dirty;
        let ids: Vec<WinId> = if all_dirty {
            self.window_outputs_dirty = false;
            self.dirty_output_windows.clear();
            self.windows.keys().copied().collect()
        } else if !self.dirty_output_windows.is_empty() {
            self.dirty_output_windows.drain().collect()
        } else {
            return;
        };
        for id in ids {
            self.refresh_mapped_window_outputs(id);
        }
        if all_dirty {
            self.refresh_override_redirect_outputs();
        }
    }

    /// The palette follows the theme and focus colour; everything
    /// redraws (the logic rebuilds its labels when it hears).
    pub fn set_palette(&mut self, palette: Palette) {
        if palette != self.palette {
            self.palette = palette;
            self.queue_redraw_all();
        }
    }

    /// The current monotonic time, as smithay's frame callbacks want it.
    pub fn now(&self) -> Duration {
        Duration::from(self.clock.now())
    }

    pub fn motion_ms(&self) -> u32 {
        self.settings.appearance.motion_ms()
    }
}

pub fn to_rect(r: Rectangle<i32, Logical>) -> Rect {
    Rect::new(r.loc.x, r.loc.y, r.size.w, r.size.h)
}

pub fn from_rect(r: Rect) -> Rectangle<i32, Logical> {
    Rectangle::new((r.x, r.y).into(), (r.w, r.h).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flush_retry_backs_off_after_fast_burst() {
        for tick in 0..FLUSH_RETRY_FAST_TICKS {
            assert_eq!(flush_retry_delay(tick), Duration::from_millis(16));
        }
        assert_eq!(flush_retry_delay(FLUSH_RETRY_FAST_TICKS), Duration::from_millis(32));
        assert_eq!(flush_retry_delay(FLUSH_RETRY_FAST_TICKS + 1), Duration::from_millis(64));
        assert_eq!(flush_retry_delay(FLUSH_RETRY_FAST_TICKS + 2), Duration::from_millis(128));
        assert_eq!(flush_retry_delay(FLUSH_RETRY_FAST_TICKS + 3), Duration::from_millis(256));
        assert_eq!(flush_retry_delay(FLUSH_RETRY_FAST_TICKS + 4), Duration::from_millis(512));
        assert_eq!(flush_retry_delay(FLUSH_RETRY_FAST_TICKS + 5), Duration::from_secs(1));
        assert_eq!(flush_retry_delay(u32::MAX), Duration::from_secs(1));
    }
}
