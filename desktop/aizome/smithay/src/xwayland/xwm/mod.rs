//!
//! Xwayland Window Manager module
//!
//! Provides an [`X11Wm`] type, which will register itself as a window manager
//! for a previously spawned Xwayland instances, allowing
//! backwards-compatibility by seamlessly integrating X11 windows into a wayland
//! compositor.
//!
//! To use this functionality you must first spawn an
//! [`XWayland`](super::XWayland) instance to attach a [`X11Wm`] to.
//!
//! # Associating an [`X11Surface`] with a [`WlSurface`][wayland_server::protocol::wl_surface::WlSurface]
//!
//! When an X11 window is created, XWayland will associate it with a
//! `wl_surface` that it creates via the wayland connection. This happens in two
//! steps:
//!
//!  - Via the [xwayland shell](crate::wayland::xwayland_shell) protocol, a
//!    serial number is set on the surface, and it is given the
//!    "xwayland_shell" role.
//!  - Via the X11 connection, a matching `WL_SURFACE_SERIAL` atom is set on the
//!    X11 window, which can be queried with
//!    [`X11Surface::wl_surface_serial()`].
//!
//! Note that these two steps can happen in any order.
//!
//! # Example
//!
//! ```no_run
//! #  use smithay::wayland::compositor::{CompositorHandler, CompositorState, CompositorClientState};
//! #  use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
//! #  use smithay::wayland::selection::{SelectionTarget, SelectionHandler, data_device::{DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler}};
//! #  use smithay::xwayland::{XWayland, XWaylandEvent, X11Wm, X11Surface, XwmHandler, xwm::{XwmId, ResizeEdge, Reorder}};
//! #  use smithay::utils::{Rectangle, Logical};
//! #  use std::os::unix::io::OwnedFd;
//! #  use std::process::Stdio;
//! #
//! struct State { /* ... */ }
//! # impl XWaylandShellHandler for State {
//! #     fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
//! #         unreachable!()
//! #     }
//! # }
//! # use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
//! # use smithay::wayland::pointer_constraints::PointerConstraintsHandler;
//! # use smithay::input::{Seat, SeatState, SeatHandler, pointer::CursorImageStatus, dnd::DndGrabHandler};
//! # use smithay::backend::input::KeyState;
//! # use smithay::input::{
//! #   pointer::{PointerTarget, AxisFrame, MotionEvent, ButtonEvent, RelativeMotionEvent,
//! #             GestureSwipeBeginEvent, GestureSwipeUpdateEvent, GestureSwipeEndEvent,
//! #             GesturePinchBeginEvent, GesturePinchUpdateEvent, GesturePinchEndEvent,
//! #             GestureHoldBeginEvent, GestureHoldEndEvent},
//! #   keyboard::{KeyboardTarget, KeysymHandle, ModifiersState},
//! #   touch::{DownEvent, UpEvent, MotionEvent as TouchMotionEvent, ShapeEvent, OrientationEvent, TouchTarget},
//! # };
//! # use smithay::utils::{IsAlive, Serial};
//! #
//! # impl CompositorHandler for State {
//! #     fn compositor_state(&mut self) -> &mut CompositorState { unimplemented!() }
//! #     fn client_compositor_state<'a>(&self, client: &'a wayland_server::Client) -> &'a CompositorClientState { unimplemented!() }
//! #     fn commit(&mut self, surface: &wayland_server::protocol::wl_surface::WlSurface) {}
//! # }
//! #
//! # type Target = WlSurface;
//! # impl SeatHandler for State {
//! #     type KeyboardFocus = Target;
//! #     type PointerFocus = Target;
//! #     type TouchFocus = Target;
//! #     fn seat_state(&mut self) -> &mut SeatState<Self> { unreachable!() }
//! #     fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&Target>) {}
//! #     fn cursor_image(&mut self, seat: &Seat<Self>, image: CursorImageStatus) {}
//! # }
//! # impl PointerConstraintsHandler for State {}
//! # impl DndGrabHandler for State {}
//! # impl DataDeviceHandler for State {
//! #     fn data_device_state(&mut self) -> &mut DataDeviceState { unreachable!() }
//! # }
//! # impl SelectionHandler for State {
//! #     type SelectionUserData = ();
//! # }
//! # impl WaylandDndGrabHandler for State {}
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
//! #
//! # let dh = unreachable!();
//! # let handle: smithay::reexports::calloop::LoopHandle<'static, State> = unreachable!();
//!
//! let (xwayland, client) = XWayland::spawn(
//!     &dh,
//!     None,
//!     std::iter::empty::<(String, String)>(),
//!     std::iter::empty::<String>(),
//!     true,
//!     Stdio::null(),
//!     Stdio::null(),
//!     |_| (),
//! )
//! .expect("failed to start XWayland");

//! let ret = handle.insert_source(xwayland, move |event, _, data| match event {
//!     XWaylandEvent::Ready {
//!         x11_socket,
//!         display_number: _,
//!     } => {
//!         let wm = X11Wm::start_wm(
//!             handle.clone(),
//!             &dh,
//!             x11_socket,
//!             client.clone(),
//!         )
//!         .expect("Failed to attach X11 Window Manager");
//!
//!         // store the WM somewhere
//!     }
//!     XWaylandEvent::Error => eprintln!("XWayland failed to start!"),
//! }); if let Err(e) = ret { tracing::error!( "Failed to insert the
//! XWaylandSource into the event loop: {}", e ); }
//! ```

use crate::{
    input::{
        SeatHandler,
        dnd::{DndFocus, DndGrabHandler},
    },
    output::Output,
    utils::{Client, Logical, Point, Rectangle, Size, x11rb::X11Source},
    wayland::{
        selection::SelectionTarget,
        xwayland_shell::{self, XWaylandShellHandler},
    },
};
use calloop::{Interest, LoopHandle, Mode, PostAction, RegistrationToken, generic::Generic, ping};
use portable_atomic::AtomicF64;
use rustix::fs::OFlags;
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    ops::Deref,
    os::unix::{
        io::{AsFd, OwnedFd},
        net::UnixStream,
    },
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Instant,
};
use tracing::{debug, debug_span, info, trace, warn};
use wayland_server::{DisplayHandle, Resource};

pub use x11rb::protocol::xproto::Window as X11Window;
use x11rb::{
    connection::Connection as _,
    errors::{ReplyError, ReplyOrIdError},
    properties::{WmHints, WmHintsState},
    protocol::{
        Event,
        composite::{ConnectionExt as _, Redirect},
        randr::{ConnectionExt as _, Notify, NotifyMask},
        render::{ConnectionExt as _, CreatePictureAux, PictType, PictureWrapper},
        sync::{ConnectionExt as _, Counter},
        xfixes::ConnectionExt as _,
        xproto::{
            AtomEnum, CONFIGURE_NOTIFY_EVENT, ChangeWindowAttributesAux, Colormap, ColormapAlloc,
            ConfigWindow, ConfigureNotifyEvent, ConfigureWindowAux, ConnectionExt, CreateGCAux,
            CreateWindowAux, CursorWrapper, EventMask, FontWrapper, GcontextWrapper, ImageFormat, InputFocus,
            NotifyDetail, NotifyMode, PixmapWrapper, PropMode, Property, QueryExtensionReply, Screen,
            StackMode, Visualid, WindowClass,
        },
    },
    rust_connection::{ConnectionError, DefaultStream, RustConnection},
    wrapper::ConnectionExt as _,
};

mod dnd;
mod mwm;
pub use self::mwm::*;
pub mod settings;
use settings::{NameError, Value, XSettings};
mod selection;
mod surface;
use self::dnd::XWmDnd;
pub use self::dnd::{XwmOfferData, dnd_machine};
pub use self::selection::selection_machine;
use self::selection::*;
pub use self::surface::*;

#[allow(missing_docs)]
mod atoms {
    x11rb::atom_manager! {
        /// Atoms used by the XWM and X11Surface types
        pub Atoms:
        AtomsCookie {
            // wayland-stuff
            WL_SURFACE_ID,
            WL_SURFACE_SERIAL,

            // private
            _SMITHAY_CLOSE_CONNECTION,

            // data formats
            UTF8_STRING,
            TEXT,
            TEXT_PLAIN_UTF8: b"text/plain;charset=utf-8",
            MANAGER,

            // client -> server
            WM_NAME,
            WM_HINTS,
            WM_PROTOCOLS,
            WM_TAKE_FOCUS,
            WM_DELETE_WINDOW,
            WM_CHANGE_STATE,
            _NET_WM_NAME,
            _NET_WM_MOVERESIZE,
            _NET_MOVERESIZE_WINDOW,
            _NET_WM_PID,
            _NET_WM_WINDOW_OPACITY,
            _NET_WM_WINDOW_TYPE,
            _NET_WM_WINDOW_TYPE_COMBO,
            _NET_WM_WINDOW_TYPE_DESKTOP,
            _NET_WM_WINDOW_TYPE_DND,
            _NET_WM_WINDOW_TYPE_DOCK,
            _NET_WM_WINDOW_TYPE_DROPDOWN_MENU,
            _NET_WM_WINDOW_TYPE_DIALOG,
            _NET_WM_WINDOW_TYPE_MENU,
            _NET_WM_WINDOW_TYPE_NOTIFICATION,
            _NET_WM_WINDOW_TYPE_NORMAL,
            _NET_WM_WINDOW_TYPE_POPUP_MENU,
            _NET_WM_WINDOW_TYPE_SPLASH,
            _NET_WM_WINDOW_TYPE_TOOLBAR,
            _NET_WM_WINDOW_TYPE_TOOLTIP,
            _NET_WM_WINDOW_TYPE_UTILITY,
            _NET_WM_STATE_MODAL,
            _NET_WM_OPAQUE_REGION,
            _MOTIF_WM_HINTS,
            _NET_STARTUP_ID,
            _GTK_FRAME_EXTENTS,

            // server -> client
            WM_S0,
            WM_STATE,
            _NET_WM_CM_S0,
            _NET_SUPPORTED,
            _NET_ACTIVE_WINDOW,
            _NET_CLIENT_LIST,
            _NET_CLIENT_LIST_STACKING,
            _NET_WM_PING,
            _NET_WM_STATE,
            _NET_WM_STATE_MAXIMIZED_VERT,
            _NET_WM_STATE_MAXIMIZED_HORZ,
            _NET_WM_STATE_HIDDEN,
            _NET_WM_STATE_FULLSCREEN,
            _NET_WM_STATE_DEMANDS_ATTENTION,
            _NET_WM_STATE_FOCUSED,
            _NET_WM_STATE_ABOVE,
            _NET_WM_STATE_BELOW,
            _NET_WM_STATE_SHADED,
            _NET_WM_STATE_SKIP_TASKBAR,
            _NET_WM_STATE_SKIP_PAGER,
            _NET_WM_STATE_STICKY,
            _NET_WM_SYNC_REQUEST,
            _NET_WM_SYNC_REQUEST_COUNTER,
            _NET_SHOWING_DESKTOP,
            _NET_SUPPORTING_WM_CHECK,
            _XSETTINGS_SETTINGS,
            _XWAYLAND_ALLOW_COMMITS,

            // selection
            _WL_SELECTION,
            CLIPBOARD_MANAGER,
            CLIPBOARD,
            PRIMARY,
            TARGETS,
            TIMESTAMP,
            INCR,
            DELETE,
            MULTIPLE,
            SAVE_TARGETS,
            _XSETTINGS_S0,

            // dnd
            XdndSelection,
            XdndAware,
            XdndStatus,
            XdndPosition,
            XdndEnter,
            XdndLeave,
            XdndDrop,
            XdndFinished,
            XdndProxy,
            XdndTypeList,
            XdndActionMove,
            XdndActionCopy,
            XdndActionAsk,
            XdndActionPrivate,
        }
    }
}
pub use self::atoms::Atoms;

use super::XWaylandClientData;

crate::utils::ids::id_gen!(xwm_id);

const XSYNC_REQUIRED_MAJOR_VERSION: u8 = 3;
const XSYNC_REQUIRED_MINOR_VERSION: u8 = 1;

/// Id of an X11 WM
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct XwmId(usize);

/// Window asks to be re-stacked
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Reorder {
    /// to the top of the stack
    Top,
    /// directly above the given window id
    Above(X11Window),
    /// directly below the given window id
    Below(X11Window),
    /// to the bottom of the stack
    Bottom,
}

enum StackingDirection {
    Downwards,
    Upwards,
}

impl StackingDirection {
    fn pos_comparator(&self, pos: usize, last_pos: usize) -> bool {
        match self {
            Self::Downwards => last_pos < pos,
            Self::Upwards => last_pos > pos,
        }
    }

    fn stack_mode(&self) -> StackMode {
        match self {
            Self::Downwards => StackMode::BELOW,
            Self::Upwards => StackMode::ABOVE,
        }
    }
}

/// Handler trait for X11Wm interactions
pub trait XwmHandler {
    /// [`X11Wm`] getter for a given ID.
    fn xwm_state(&mut self, xwm: XwmId) -> &mut X11Wm;

    /// Fallible [`X11Wm`] getter for a given ID.
    ///
    /// Returns `None` if the `X11Wm` with this `XwmId` has already been torn
    /// down or replaced (e.g. after an Xwayland crash mid-drag).
    fn try_xwm_state(&mut self, xwm: XwmId) -> Option<&mut X11Wm> {
        Some(self.xwm_state(xwm))
    }

    /// A new X11 window was created.
    ///
    /// New windows are not mapped yet, but various information is already accessible.
    /// In general new windows will either stay in this state, if they serve secondary purposes
    /// or request to be mapped shortly afterwards.
    fn new_window(&mut self, xwm: XwmId, window: X11Surface);
    /// A new X11 window with the override redirect flag.
    ///
    /// New override_redirect windows are not mapped yet, but can become any time.
    /// Window manager are not supposed to manage these windows and thus cannot intercept
    /// most operations (including mapping).
    ///
    /// It is best to replicate their state in smithay as faithfully as possible (e.g. positioning)
    /// and don't touch their state in any way.
    fn new_override_redirect_window(&mut self, xwm: XwmId, window: X11Surface);
    /// Window requests to be mapped.
    ///
    /// To grant the wish you have to call `X11Surface::set_mapped(true)` for the window to become visible.
    fn map_window_request(&mut self, xwm: XwmId, window: X11Surface);
    /// Notification a window was mapped successfully
    fn map_window_notify(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Override redirect window was mapped.
    ///
    /// This is a notification. The XWM cannot prohibit override redirect windows to become mapped.
    fn mapped_override_redirect_window(&mut self, xwm: XwmId, window: X11Surface);
    /// Window was unmapped.
    fn unmapped_window(&mut self, xwm: XwmId, window: X11Surface);
    /// Window was destroyed
    fn destroyed_window(&mut self, xwm: XwmId, window: X11Surface);

    /// Window asks to be positioned or sized differently.
    ///
    /// Requests can be granted by calling [`X11Surface::configure`] with updated values.
    #[allow(clippy::too_many_arguments)]
    fn configure_request(
        &mut self,
        xwm: XwmId,
        window: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        reorder: Option<Reorder>,
    );
    /// Window was reconfigured.
    ///
    /// This call will be done as a notification for both normal and override-redirect windows.
    /// Override-redirect windows can modify their size, position and stack order at any time and the compositor
    /// should properly reflect these new values to avoid bugs.
    fn configure_notify(
        &mut self,
        xwm: XwmId,
        window: X11Surface,
        geometry: Rectangle<i32, Logical>,
        above: Option<X11Window>,
    );
    /// A window property has changed.
    fn property_notify(&mut self, xwm: XwmId, window: X11Surface, property: WmWindowProperty) {
        let _ = (xwm, window, property);
    }
    /// Window requests to be maximized.
    fn maximize_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window requests to be unmaximized.
    fn unmaximize_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window requests to be fullscreened.
    fn fullscreen_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window requests to be unfullscreened.
    fn unfullscreen_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window requests to be set as a modal dialog (see [`X11Surface::is_modal`]).
    fn modal_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window requests to no longer be a modal dialog.
    fn unmodal_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window requests to be minimized.
    fn minimize_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window requests to be unminimized.
    fn unminimize_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }

    /// Window requests to be placed above other windows.
    fn above_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window requests to no longer be placed above other windows.
    fn unabove_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window requests to be placed below other windows.
    fn below_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window requests to no longer be placed below other windows.
    fn unbelow_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window requests to be made sticky.
    ///
    /// This is usually used to indicate that the window should be shown on all workspaces.
    fn stick_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window requests to be unstuck.
    fn unstick_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window requests to be shaded.
    fn shade_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window requests to be unshaded.
    fn unshade_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window indicates it requires the user's attention.
    fn demands_attention_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window no longer indicates it requires the user's attention.
    fn undemands_attention_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }

    /// Window requests to be resized.
    ///
    /// The window will be holding a grab on the mouse button provided and requests
    /// to be resized on the edges passed.
    fn resize_request(&mut self, xwm: XwmId, window: X11Surface, button: u32, resize_edge: ResizeEdge);
    /// Window requests to cancel an active `_NET_WM_MOVERESIZE` operation.
    fn cancel_move_resize_request(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }
    /// Window requests to be moved.
    ///
    /// The window will be holding a grab on the mouse button provided.
    fn move_request(&mut self, xwm: XwmId, window: X11Surface, button: u32);

    /// Window requests to be set as active window.
    ///
    /// A client may include a `currently_active_window` in the request to
    /// indicate this is a focus change from another window by the same client.
    fn active_window_request(
        &mut self,
        xwm: XwmId,
        window: X11Surface,
        timestamp: u32,
        currently_active_window: Option<X11Surface>,
    ) {
        let _ = (xwm, window, timestamp, currently_active_window);
    }

    /// Window has responded to a `_NET_WM_PING` request.
    fn ping_acked(&mut self, xwm: XwmId, window: X11Surface, timestamp: u32) {
        let _ = (xwm, window, timestamp);
    }

    /// A client has acknowledged a `_NET_WM_SYNC_REQUEST` request.
    ///
    /// This is informational only; a compositor need not implement this or take any particular
    /// action.
    fn sync_request_acked(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }

    /// A client's `_NET_WM_SYNC_REQUEST` has timed out.
    ///
    /// This is informational only; a compositor need not implement this or take any particular
    /// action.
    fn sync_request_timeout(&mut self, xwm: XwmId, window: X11Surface) {
        let _ = (xwm, window);
    }

    /// Window requests access to the given selection.
    fn allow_selection_access(&mut self, xwm: XwmId, selection: SelectionTarget) -> bool {
        let _ = (xwm, selection);
        false
    }

    /// The given selection is being read by an X client and needs to be written to the provided file descriptor
    fn send_selection(&mut self, xwm: XwmId, selection: SelectionTarget, mime_type: String, fd: OwnedFd) {
        let _ = (xwm, selection, mime_type, fd);
        panic!(
            "`allow_selection_access` returned true without `send_selection` implementation to handle transfers."
        );
    }

    /// A new selection was set by an X client with provided mime_types
    fn new_selection(&mut self, xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        let _ = (xwm, selection, mime_types);
    }

    /// A proviously set selection of an X client got cleared
    fn cleared_selection(&mut self, xwm: XwmId, selection: SelectionTarget) {
        let _ = (xwm, selection);
    }

    /// The primary output of the randr protocol state was updated
    fn randr_primary_output_change(&mut self, xwm: XwmId, output_name: Option<String>) {
        let _ = (xwm, output_name);
    }

    /// Application requests enabling "show desktop" mode
    fn show_desktop_request(&mut self, xwm: XwmId) {
        let _ = xwm;
    }

    /// Application requests disabling "show desktop" mode
    fn unshow_desktop_request(&mut self, xwm: XwmId) {
        let _ = xwm;
    }

    /// WM has lost connection to X server
    fn disconnected(&mut self, _xwm: XwmId) {}
}

/// The runtime state of an reparenting XWayland window manager.
#[derive(Debug)]
pub struct X11Wm {
    id: XwmId,
    conn: Arc<RustConnection>,
    client_scale: Arc<AtomicF64>,
    screen: Screen,
    wm_window: OwnedX11Window,
    atoms: Atoms,
    servertime_counter: Option<Counter>,
    xsettings: XSettings,
    randr_primary: u32,

    sequences_to_ignore: VecDeque<u16>,
    colormaps: RefCell<HashMap<Visualid, Colormap>>,

    // selections
    _xfixes_data: QueryExtensionReply,
    clipboard: XWmSelection,
    primary: XWmSelection,
    dnd: XWmDnd,

    pub(crate) windows: Vec<X11Surface>,
    // oldest mapped -> newest
    client_list: Vec<X11Window>,
    // bottom -> top
    client_list_stacking: Vec<X11Window>,

    is_showing_desktop: bool,

    pub(super) focus_release: FocusReleaseHandle,
    pub(super) last_x11_timestamp: Arc<AtomicU32>,
    focus_release_token: Option<RegistrationToken>,
    x11_source_token: Option<RegistrationToken>,
    offer_expiry_ping: ping::Ping,
    offer_expiry_ping_token: Option<RegistrationToken>,
    offer_expiry_timer_token: Option<RegistrationToken>,
    transfer_watchdog_ping: ping::Ping,
    transfer_watchdog_ping_token: Option<RegistrationToken>,
    transfer_watchdog_timer_token: Option<RegistrationToken>,

    span: tracing::Span,
}

impl Drop for X11Wm {
    fn drop(&mut self) {
        xwm_id::remove(self.id.0);

        // Break reference cycle caused by deferred_sync hook
        for window in std::mem::take(&mut self.windows) {
            window.handle_destroyed();
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct FocusReleaseHandle {
    pending: Arc<AtomicBool>,
    signal: ping::Ping,
    conn: Weak<RustConnection>,
}

impl FocusReleaseHandle {
    fn new(conn: &Arc<RustConnection>) -> std::io::Result<(Self, ping::PingSource)> {
        let (signal, source) = ping::make_ping()?;
        Ok((
            Self {
                pending: Arc::new(AtomicBool::new(false)),
                signal,
                conn: Arc::downgrade(conn),
            },
            source,
        ))
    }

    fn schedule(&self) {
        self.pending.store(true, Ordering::Release);
        self.signal.ping();
    }

    fn cancel(&self) {
        self.pending.store(false, Ordering::Release);
    }

    fn dispatch(&self) {
        if !self.pending.swap(false, Ordering::AcqRel) {
            return;
        }
        let Some(conn) = self.conn.upgrade() else { return };
        if let Err(err) = conn.set_input_focus(InputFocus::NONE, x11rb::NONE, x11rb::CURRENT_TIME) {
            warn!("Unable to release X11 keyboard focus: {}", err);
        }
        let _ = conn.flush();
    }
}

/// Edge values for resizing
///
// These values are used to indicate which edge of a surface is being dragged in a resize operation.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum ResizeEdge {
    Top,
    Bottom,
    Left,
    TopLeft,
    BottomLeft,
    Right,
    TopRight,
    BottomRight,
}

/// Errors generated working with Xwm Selections
#[derive(thiserror::Error, Debug)]
pub enum SelectionError {
    /// X11 Error occurred setting the selection
    #[error(transparent)]
    X11Error(#[from] ReplyOrIdError),
    /// Calloop error occurred trying to register transfer with event loop
    #[error(transparent)]
    Calloop(#[from] calloop::Error),
    /// Unable to determine internal Atom for given mime-type
    #[error("Unable to determine ATOM matching mime-type")]
    UnableToDetermineAtom,
}

impl From<ConnectionError> for SelectionError {
    #[inline]
    fn from(err: ConnectionError) -> Self {
        SelectionError::X11Error(err.into())
    }
}

/// Errors generated updating XSETTINGS
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// X11 Error occurred updating XSETTINGS
    #[error(transparent)]
    X11Error(#[from] ConnectionError),
    /// A provided name isn't allowed
    #[error("Name '{name}' isn't valid: {error}")]
    NameError {
        /// Name that failed to parse
        name: String,
        #[source]
        /// Validation error
        error: NameError,
    },
}

/// Errors generated updating the primary output
#[derive(Debug, thiserror::Error)]
pub enum PrimaryOutputError {
    /// X11 Error occurred updating xrandr primary output
    #[error(transparent)]
    X11Error(#[from] ReplyError),
    /// The output was unknown to Xwayland
    #[error("The provided output wasn't known to Xwayland")]
    OutputUnknown,
}

impl From<ConnectionError> for PrimaryOutputError {
    fn from(value: ConnectionError) -> Self {
        PrimaryOutputError::X11Error(value.into())
    }
}

#[derive(Debug, Clone)]
struct OwnedX11Window {
    conn: Weak<RustConnection>,
    window: Arc<X11Window>,
}

impl OwnedX11Window {
    fn new(window: X11Window, conn: &Arc<RustConnection>) -> Self {
        OwnedX11Window {
            conn: Arc::downgrade(conn),
            window: Arc::new(window),
        }
    }
}

impl PartialEq for OwnedX11Window {
    fn eq(&self, other: &Self) -> bool {
        *self.window == *other.window
    }
}

impl PartialEq<X11Window> for OwnedX11Window {
    fn eq(&self, other: &X11Window) -> bool {
        *self.window == *other
    }
}

impl Deref for OwnedX11Window {
    type Target = X11Window;

    fn deref(&self) -> &Self::Target {
        &self.window
    }
}

impl Drop for OwnedX11Window {
    fn drop(&mut self) {
        if let Some(window) = Arc::get_mut(&mut self.window) {
            if let Some(conn) = self.conn.upgrade() {
                if let Err(err) = conn.destroy_window(*window) {
                    warn!("Failed to destroy window: {}", err);
                }
                let _ = conn.flush();
            }
        }
    }
}

impl X11Wm {
    /// Start a new window manager for a given Xwayland connection
    ///
    /// ## Arguments
    /// - `handle` is an eventloop handle used to queue up and handle incoming X11 events
    /// - `dh` is the corresponding display handle to the wayland connection of the Xwayland instance
    /// - `connection` is the corresponding x11 client connection of the Xwayland instance
    /// - `client` is the wayland client instance of the Xwayland instance
    pub fn start_wm<D>(
        handle: LoopHandle<'static, D>,
        dh: &DisplayHandle,
        connection: UnixStream,
        client: wayland_server::Client,
    ) -> Result<Self, Box<dyn std::error::Error>>
    where
        D: XwmHandler,
        D: xwayland_shell::XWaylandShellHandler,
        D: SeatHandler,
        D: DndGrabHandler,
        <D as SeatHandler>::PointerFocus: DndFocus<D>,
        <D as SeatHandler>::TouchFocus: DndFocus<D>,
        D: 'static,
    {
        let id = XwmId(xwm_id::next());
        let span = debug_span!("xwayland_wm", id = id.0);
        let _guard = span.enter();

        // Create an X11 connection. XWayland only uses screen 0.
        let screen = 0;
        let stream = DefaultStream::from_unix_stream(connection)?.0;
        let conn = RustConnection::connect_to_stream(stream, screen)?;
        let atoms = Atoms::new(&conn)?.reply()?;
        let screen = conn.setup().roots[0].clone();
        let randr_primary = conn.randr_get_output_primary(screen.root)?.reply()?.output;

        let sync_init = conn
            .sync_initialize(XSYNC_REQUIRED_MAJOR_VERSION, XSYNC_REQUIRED_MINOR_VERSION)?
            .reply_unchecked();
        let sync_supported = sync_init.ok().flatten().is_some();
        let servertime_counter = if sync_supported {
            conn.sync_list_system_counters()?
                .reply_unchecked()?
                .and_then(|reply| {
                    reply
                        .counters
                        .into_iter()
                        .find(|counter| counter.name == b"SERVERTIME" && counter.counter != x11rb::NONE)
                })
                .map(|counter| counter.counter)
        } else {
            None
        };

        {
            let font = FontWrapper::open_font(&conn, "cursor".as_bytes())?;
            let cursor = CursorWrapper::create_glyph_cursor(
                &conn,
                font.font(),
                font.font(),
                68,
                69,
                0,
                0,
                0,
                u16::MAX,
                u16::MAX,
                u16::MAX,
            )?;

            // Actually become the WM by redirecting some operations
            conn.change_window_attributes(
                screen.root,
                &ChangeWindowAttributesAux::default()
                    .event_mask(
                        EventMask::SUBSTRUCTURE_REDIRECT
                            | EventMask::SUBSTRUCTURE_NOTIFY
                            | EventMask::PROPERTY_CHANGE
                            | EventMask::FOCUS_CHANGE,
                    )
                    // and also set a default root cursor in case downstream doesn't
                    .cursor(cursor.cursor()),
            )?;
            // Watch for primary output changes
            conn.randr_select_input(screen.root, NotifyMask::OUTPUT_CHANGE | NotifyMask::SCREEN_CHANGE)?;
        }

        // Tell XWayland that we are the WM by acquiring the WM_S0 selection. No X11 clients are accepted before this.
        let win = conn.generate_id()?;
        conn.create_window(
            screen.root_depth,
            win,
            screen.root,
            // x, y, width, height, border width
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        conn.set_selection_owner(win, atoms.WM_S0, x11rb::CURRENT_TIME)?;
        conn.set_selection_owner(win, atoms._NET_WM_CM_S0, x11rb::CURRENT_TIME)?;
        conn.composite_redirect_subwindows(screen.root, Redirect::MANUAL)?;

        // Set some EWMH properties
        let net_supported_base = [
            atoms._NET_WM_STATE,
            atoms._NET_WM_STATE_MAXIMIZED_HORZ,
            atoms._NET_WM_STATE_MAXIMIZED_VERT,
            atoms._NET_WM_STATE_HIDDEN,
            atoms._NET_WM_STATE_FULLSCREEN,
            atoms._NET_WM_STATE_MODAL,
            atoms._NET_WM_STATE_FOCUSED,
            atoms._NET_WM_STATE_ABOVE,
            atoms._NET_WM_STATE_BELOW,
            atoms._NET_WM_STATE_SHADED,
            atoms._NET_WM_STATE_SKIP_TASKBAR,
            atoms._NET_WM_STATE_SKIP_PAGER,
            atoms._NET_WM_STATE_STICKY,
            atoms._NET_WM_STATE_DEMANDS_ATTENTION,
            atoms._NET_ACTIVE_WINDOW,
            atoms._NET_WM_MOVERESIZE,
            atoms._NET_MOVERESIZE_WINDOW,
            atoms._NET_CLIENT_LIST,
            atoms._NET_CLIENT_LIST_STACKING,
            atoms._NET_SHOWING_DESKTOP,
            atoms._NET_WM_OPAQUE_REGION,
            atoms._NET_WM_PING,
            atoms._GTK_FRAME_EXTENTS,
        ];
        let net_supported = if sync_supported {
            net_supported_base
                .into_iter()
                .chain([atoms._NET_WM_SYNC_REQUEST, atoms._NET_WM_SYNC_REQUEST_COUNTER])
                .collect::<Vec<_>>()
        } else {
            net_supported_base.to_vec()
        };
        conn.change_property32(
            PropMode::REPLACE,
            screen.root,
            atoms._NET_SUPPORTED,
            AtomEnum::ATOM,
            &net_supported,
        )?;
        conn.change_property32(
            PropMode::REPLACE,
            screen.root,
            atoms._NET_CLIENT_LIST,
            AtomEnum::WINDOW,
            &[],
        )?;
        conn.change_property32(
            PropMode::REPLACE,
            screen.root,
            atoms._NET_CLIENT_LIST_STACKING,
            AtomEnum::WINDOW,
            &[],
        )?;
        conn.change_property32(
            PropMode::REPLACE,
            screen.root,
            atoms._NET_ACTIVE_WINDOW,
            AtomEnum::WINDOW,
            &[0],
        )?;
        conn.change_property32(
            PropMode::REPLACE,
            screen.root,
            atoms._NET_SHOWING_DESKTOP,
            AtomEnum::CARDINAL,
            &[0],
        )?;
        conn.change_property32(
            PropMode::REPLACE,
            screen.root,
            atoms._NET_SUPPORTING_WM_CHECK,
            AtomEnum::WINDOW,
            &[win],
        )?;
        conn.change_property32(
            PropMode::REPLACE,
            win,
            atoms._NET_SUPPORTING_WM_CHECK,
            AtomEnum::WINDOW,
            &[win],
        )?;
        conn.change_property8(
            PropMode::REPLACE,
            win,
            atoms._NET_WM_NAME,
            atoms.UTF8_STRING,
            "Smithay X WM".as_bytes(),
        )?;
        debug!(window = win, "Created WM Window");

        let conn = Arc::new(conn);

        // Negotiate XFixes before creating XSettings / selections so
        // `xfixes_select_selection_input` always follows `QueryVersion`.
        let _xfixes_data = conn
            .query_extension(x11rb::protocol::xfixes::X11_EXTENSION_NAME.as_bytes())?
            .reply_unchecked()?
            .ok_or(ConnectionError::UnsupportedExtension)?;
        if !_xfixes_data.present {
            return Err(ConnectionError::UnsupportedExtension.into());
        }
        conn.xfixes_query_version(1, 0)?.reply_unchecked()?; // we just need version 1 for clipboard monitoring

        let xsettings = XSettings::new(&conn, screen.root_depth, screen.root, &atoms)?;
        conn.flush()?;

        let source = X11Source::new(Arc::clone(&conn), win, atoms._SMITHAY_CLOSE_CONNECTION);

        let client_data = client.get_data::<XWaylandClientData>().unwrap();
        let client_scale = client_data.compositor_state.clone_client_scale();

        // We need this for the commit hook.
        client_data.user_data().insert_if_missing(|| id);

        let (transfer_watchdog_ping, transfer_watchdog_source) = ping::make_ping()?;

        let clipboard = XWmSelection::new(&conn, &screen, &atoms, atoms.CLIPBOARD)?;
        let primary = XWmSelection::new(&conn, &screen, &atoms, atoms.PRIMARY)?;
        let dnd = XWmDnd::new(&conn, &screen, &atoms, transfer_watchdog_ping.clone())?;
        let wm_window = OwnedX11Window::new(win, &conn);

        let (focus_release, focus_release_source) = FocusReleaseHandle::new(&conn)?;
        let focus_release_token = {
            let release = focus_release.clone();
            handle.insert_source(focus_release_source, move |_, _, _| release.dispatch())?
        };

        let (offer_expiry_ping, offer_expiry_source) = ping::make_ping()?;
        let expiry_handle = handle.downgrade();
        let offer_expiry_ping_token = handle.insert_source(offer_expiry_source, move |_, _, data| {
            let Some(lh) = expiry_handle.upgrade() else { return };
            let Some(xwm) = data.try_xwm_state(id) else { return };
            if let Some(prev) = xwm.offer_expiry_timer_token.take() {
                lh.remove(prev);
            }
            let timer = calloop::timer::Timer::from_duration(dnd::OFFER_FINISH_TIMEOUT);
            if let Ok(token) = lh.insert_source(timer, move |_, _, data: &mut D| {
                if let Some(xwm) = data.try_xwm_state(id) {
                    xwm.offer_expiry_timer_token = None;
                    xwm.dnd.expire_stale_offer();
                }
                calloop::timer::TimeoutAction::Drop
            }) {
                xwm.offer_expiry_timer_token = Some(token);
            }
        })?;

        let watchdog_handle = handle.downgrade();
        let transfer_watchdog_ping_token = handle.insert_source(transfer_watchdog_source, move |_, _, data| {
            let Some(lh) = watchdog_handle.upgrade() else { return };
            let Some(xwm) = data.try_xwm_state(id) else { return };
            if xwm.transfer_watchdog_timer_token.is_some() {
                return;
            }
            let Some(deadline) = xwm.next_transfer_deadline() else { return };
            let wait = deadline.saturating_duration_since(Instant::now());
            let timer = calloop::timer::Timer::from_duration(wait);
            let timer_lh = lh.clone();
            if let Ok(token) = lh.insert_source(timer, move |_, _, data: &mut D| {
                let Some(xwm) = data.try_xwm_state(id) else {
                    return calloop::timer::TimeoutAction::Drop;
                };
                let now = Instant::now();
                let next = [
                    xwm.clipboard
                        .prune_stalled_transfers(&timer_lh, now, TRANSFER_IDLE_TIMEOUT),
                    xwm.primary
                        .prune_stalled_transfers(&timer_lh, now, TRANSFER_IDLE_TIMEOUT),
                    xwm.dnd
                        .selection
                        .prune_stalled_transfers(&timer_lh, now, TRANSFER_IDLE_TIMEOUT),
                ]
                .into_iter()
                .flatten()
                .min();
                if let Some(next_deadline) = next {
                    calloop::timer::TimeoutAction::ToDuration(
                        next_deadline.saturating_duration_since(Instant::now()),
                    )
                } else {
                    xwm.transfer_watchdog_timer_token = None;
                    calloop::timer::TimeoutAction::Drop
                }
            }) {
                xwm.transfer_watchdog_timer_token = Some(token);
            }
        })?;

        drop(_guard);
        let event_handle = handle.downgrade();
        let dh = dh.clone();
        let x11_source_token = handle.insert_source(source, move |event, _, data| match event {
            calloop::channel::Event::Msg(event) => {
                if let Some(event_handle) = event_handle.upgrade() {
                    if let Err(err) = handle_event(&event_handle, &dh, data, id, event) {
                        warn!(id = id.0, err = ?err, "Failed to handle X11 event");
                    }
                }
            }
            calloop::channel::Event::Closed => {
                data.disconnected(id);
            }
        })?;

        let wm = Self {
            id,
            conn,
            client_scale,
            screen,
            atoms,
            servertime_counter,
            xsettings,
            randr_primary,
            wm_window,
            _xfixes_data,
            clipboard,
            primary,
            dnd,
            sequences_to_ignore: VecDeque::new(),
            colormaps: Default::default(),
            windows: Vec::new(),
            client_list: Vec::new(),
            client_list_stacking: Vec::new(),
            is_showing_desktop: false,
            focus_release,
            last_x11_timestamp: Arc::new(AtomicU32::new(x11rb::CURRENT_TIME)),
            focus_release_token: Some(focus_release_token),
            x11_source_token: Some(x11_source_token),
            offer_expiry_ping,
            offer_expiry_ping_token: Some(offer_expiry_ping_token),
            offer_expiry_timer_token: None,
            transfer_watchdog_ping,
            transfer_watchdog_ping_token: Some(transfer_watchdog_ping_token),
            transfer_watchdog_timer_token: None,
            span,
        };
        Ok(wm)
    }

    pub(super) fn arm_offer_expiry(&self) {
        self.offer_expiry_ping.ping();
    }

    pub(super) fn arm_transfer_watchdog(&self) {
        self.transfer_watchdog_ping.ping();
    }

    pub(super) fn disarm_transfer_watchdog_if_idle<D>(&mut self, loop_handle: &LoopHandle<'_, D>) {
        if self.next_transfer_deadline().is_none()
            && let Some(token) = self.transfer_watchdog_timer_token.take()
        {
            loop_handle.remove(token);
        }
    }

    fn next_transfer_deadline(&self) -> Option<Instant> {
        [
            self.clipboard.next_transfer_deadline(TRANSFER_IDLE_TIMEOUT),
            self.primary.next_transfer_deadline(TRANSFER_IDLE_TIMEOUT),
            self.dnd.selection.next_transfer_deadline(TRANSFER_IDLE_TIMEOUT),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Cleanly unregister the X11 event source, focus-release ping source, offer
    /// expiry timer, and all in-flight selection/DnD calloop transfer sources
    /// before dropping `X11Wm`.
    pub fn unregister<D>(&mut self, handle: &LoopHandle<'_, D>) {
        if let Some(token) = self.x11_source_token.take() {
            handle.remove(token);
        }
        if let Some(token) = self.focus_release_token.take() {
            handle.remove(token);
        }
        if let Some(token) = self.offer_expiry_ping_token.take() {
            handle.remove(token);
        }
        if let Some(token) = self.offer_expiry_timer_token.take() {
            handle.remove(token);
        }
        if let Some(token) = self.transfer_watchdog_ping_token.take() {
            handle.remove(token);
        }
        if let Some(token) = self.transfer_watchdog_timer_token.take() {
            handle.remove(token);
        }
        self.clipboard.destroy_all(handle);
        self.primary.destroy_all(handle);
        self.dnd.destroy_all(handle);
    }

    /// Id of this X11 WM
    pub fn id(&self) -> XwmId {
        self.id
    }

    /// Returns whether an X11-originated XDND drag is currently active.
    pub fn is_xdnd_active(&self) -> bool {
        self.dnd.xdnd_active.load(Ordering::Acquire)
    }

    /// Returns whether a Wayland-originated XDND offer is currently active on an X11 target.
    pub fn has_active_offer(&self) -> bool {
        self.dnd.active_offer.is_some()
    }

    /// Whether or not the XSYNC extension is present
    ///
    /// This can be used to tell if the `_NET_WM_SYNC_REQUEST` protocol can be used.
    pub fn sync_supported(&self) -> bool {
        self.servertime_counter.is_some()
    }

    /// Returns the local client PIDs currently connected to the Xwayland server
    /// via X-Resource (`XResQueryClients` + `XResQueryClientIds`).
    pub fn connected_client_pids(&self) -> Result<Vec<u32>, ReplyOrIdError> {
        use x11rb::protocol::res::{ClientIdMask, ClientIdSpec, query_client_ids, query_clients};

        let clients = query_clients(&*self.conn)?.reply()?.clients;
        if clients.is_empty() {
            return Ok(Vec::new());
        }
        let specs: Vec<ClientIdSpec> = clients
            .iter()
            .map(|c| ClientIdSpec {
                client: c.resource_base,
                mask: ClientIdMask::LOCAL_CLIENT_PID,
            })
            .collect();
        let reply = query_client_ids(&*self.conn, &specs)?.reply()?;
        let mut pids = Vec::new();
        for id_val in reply.ids {
            if let Some(&pid) = id_val.value.first() {
                if pid > 0 && !pids.contains(&pid) {
                    pids.push(pid);
                }
            }
        }
        Ok(pids)
    }

    /// Raises a window in the internal X11 state
    ///
    /// Needs to be called to match raising of windows inside the compositor to keep the stacking order
    /// in sync with the compositor to avoid erroneous behavior.
    pub fn raise_window<'a, W: X11Relatable + 'a>(&mut self, window: &'a W) -> Result<(), ConnectionError> {
        if let Some(elem) = self.windows.iter().find(|s| window.is_window(s)) {
            if self.client_list_stacking.last() == Some(&elem.window_id()) {
                return Ok(());
            }

            let _guard = scopeguard::guard((), |_| {
                let _ = self.conn.ungrab_server();
                let _ = self.conn.flush();
            });
            self.conn.grab_server()?;
            self.conn.configure_window(
                elem.mapped_window_id().unwrap_or_else(|| elem.window_id()),
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            )?;
            self.client_list_stacking.retain(|e| *e != elem.window_id());
            self.client_list_stacking.push(elem.window_id());
            self.conn.change_property32(
                PropMode::REPLACE,
                self.screen.root,
                self.atoms._NET_CLIENT_LIST_STACKING,
                AtomEnum::WINDOW,
                &self.client_list_stacking,
            )?;
        }
        Ok(())
    }

    fn update_stacking_order_impl<'a, W: X11Relatable + 'a>(
        &mut self,
        order: impl Iterator<Item = &'a W>,
        direction: StackingDirection,
    ) -> Result<(), ConnectionError> {
        // Index live windows once so pruning and stacking computation avoid
        // repeated O(N) scans and heap allocations while holding a server grab.
        let live_windows: HashMap<X11Window, &X11Surface> =
            self.windows.iter().map(|s| (s.window_id(), s)).collect();

        // Prune any ghost entries from client_list_stacking first so indices
        // correspond 1:1 with live `self.windows` entries.
        self.client_list_stacking
            .retain(|w| live_windows.contains_key(w));

        let mut last_pos = None;
        let mut ops: Vec<(X11Window, X11Window)> = Vec::new();

        for relatable in order {
            let pos = self
                .client_list_stacking
                .iter()
                .position(|w| live_windows.get(w).is_some_and(|s| relatable.is_window(s)));
            if let (Some(pos), Some(last_pos)) = (pos, last_pos) {
                if direction.pos_comparator(pos, last_pos) {
                    let sibling_id = self.client_list_stacking[last_pos];
                    let elem_id = self.client_list_stacking.remove(pos);
                    let sibling_wire = live_windows
                        .get(&sibling_id)
                        .and_then(|s| s.mapped_window_id())
                        .unwrap_or(sibling_id);
                    let elem_wire = live_windows
                        .get(&elem_id)
                        .and_then(|s| s.mapped_window_id())
                        .unwrap_or(elem_id);
                    ops.push((elem_wire, sibling_wire));
                    self.client_list_stacking.insert(last_pos, elem_id);
                    continue;
                }
            }

            if pos.is_some() {
                last_pos = pos;
            }
        }

        if ops.is_empty() {
            return Ok(());
        }

        let _guard = scopeguard::guard((), |_| {
            let _ = self.conn.ungrab_server();
            let _ = self.conn.flush();
        });
        self.conn.grab_server()?;

        let stack_mode = direction.stack_mode();
        for (elem_wire, sibling_wire) in ops {
            self.conn.configure_window(
                elem_wire,
                &ConfigureWindowAux::new()
                    .sibling(sibling_wire)
                    .stack_mode(stack_mode),
            )?;
        }
        self.conn.change_property32(
            PropMode::REPLACE,
            self.screen.root,
            self.atoms._NET_CLIENT_LIST_STACKING,
            AtomEnum::WINDOW,
            &self.client_list_stacking,
        )?;
        Ok(())
    }

    /// Updates the stacking order by moving provided windows downwards.
    ///
    /// This function reorders provided x11 windows in such a way,
    /// that windows inside the internal X11 stack follow the provided `order`
    /// in reverse without moving other windows around as much as possible. The
    /// internal stack stores windows bottom -> top, so due to the reversal, `order`
    /// here is **top -> bottom**.
    ///
    /// Window IDs unknown to this XWM will be ignored.
    /// The first window in `order` found will not be moved.
    ///
    /// If a window is encountered in `order` that is stacked above the previous window,
    /// it will be moved to be directly below the previous window in `order`.
    /// E.g. Windows `C -> A -> B` given in order with an internal stack of `D -> A -> B -> C`,
    /// will be reordered as `D -> B -> A -> C`. `A` is below `C`, so it isn't moved,
    /// then `B` is moved to be directly below `A`.
    ///
    /// Windows in the internal stack that are not present in `order`
    /// will be skipped over in the process.
    ///
    /// So if windows `A -> C` are given in order and the internal stack is `C -> B -> A`,
    /// no reordering will occur.
    ///
    /// See [`X11Wm::update_stacking_order_upwards`] for the bottom-to-top variant
    /// or [`X11Wm::raise_window`] for a simpler single-window raise.
    pub fn update_stacking_order_downwards<'a, W: X11Relatable + 'a>(
        &mut self,
        order: impl Iterator<Item = &'a W>,
    ) -> Result<(), ConnectionError> {
        self.update_stacking_order_impl(order, StackingDirection::Downwards)
    }

    /// Updates the stacking order by moving provided windows upwards.
    ///
    /// This function reorders provided x11 windows in such a way,
    /// that windows inside the internal X11 stack follow the provided `order`
    /// without moving other windows around as much as possible. The internal stack
    /// stores windows bottom -> top, so `order` here is **bottom -> top**.
    ///
    /// Window IDs unknown to this XWM will be ignored.
    /// The first window in `order` found will not be moved.
    ///
    /// If a window is encountered in `order` that is stacked below the previous window,
    /// it will be moved to be directly above the previous window in `order`.
    /// E.g. Windows `C -> A -> B -> E` given in order with an internal stack of `D -> A -> B -> C`,
    /// will be reordered as `D -> C -> A -> B`. First `A` is moved to be directly
    /// above `C`, then `B` is moved to be directly above `A`.
    ///
    /// Windows in the internal stack that are not present in `order`
    /// will be skipped over in the process.
    ///
    /// So if windows `A -> C` are given in order and the internal stack is `A -> B -> C`,
    /// no reordering will occur.
    ///
    /// See [`X11Wm::update_stacking_order_downwards`] for the top-to-bottom variant
    /// or [`X11Wm::raise_window`] for a simpler single-window raise.
    pub fn update_stacking_order_upwards<'a, W: X11Relatable + 'a>(
        &mut self,
        order: impl Iterator<Item = &'a W>,
    ) -> Result<(), ConnectionError> {
        self.update_stacking_order_impl(order, StackingDirection::Upwards)
    }

    /// Set the default cursor used by X clients.
    ///
    /// `pixels` is expected to be in `rgba`-format with each channel encoded as an u8.
    ///
    /// This function will panic, if `pixels` is not at least `size.w * size.h * 4` long.
    pub fn set_cursor(
        &mut self,
        pixels: &[u8],
        size: Size<u16, Logical>,
        hotspot: Point<u16, Logical>,
    ) -> Result<(), ReplyOrIdError> {
        assert!(pixels.len() >= size.w as usize * size.h as usize * 4usize);
        let pixmap = PixmapWrapper::create_pixmap(&*self.conn, 32, self.screen.root, size.w, size.h)?;
        let Some(render_format) = self
            .conn
            .render_query_pict_formats()?
            .reply_unchecked()?
            .unwrap_or_default()
            .formats
            .into_iter()
            .find(|f| {
                f.type_ == PictType::DIRECT
                    && f.depth == 32
                    && f.direct.alpha_mask == 0xff
                    && f.direct.red_mask == 0xff
                    && f.direct.green_mask == 0xff
                    && f.direct.blue_mask == 0xff
            })
            .map(|f| f.id)
        else {
            return Err(ReplyOrIdError::ConnectionError(ConnectionError::UnknownError));
            // TODO proper error type
        };
        let picture = PictureWrapper::create_picture(
            &*self.conn,
            pixmap.pixmap(),
            render_format,
            &CreatePictureAux::new(),
        )?;
        {
            let gc = GcontextWrapper::create_gc(&*self.conn, pixmap.pixmap(), &CreateGCAux::new())?;
            self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                pixmap.pixmap(),
                gc.gcontext(),
                size.w,
                size.h,
                0,
                0,
                0,
                32,
                pixels,
            )?;
        }
        let cursor = self.conn.generate_id()?;
        self.conn
            .render_create_cursor(cursor, picture.picture(), hotspot.x, hotspot.y)?;
        self.conn
            .change_window_attributes(self.screen.root, &ChangeWindowAttributesAux::new().cursor(cursor))?;
        let _ = self.conn.free_cursor(cursor);
        self.conn.flush()?;
        Ok(())
    }

    /// Notify Xwayland of a new selection.
    ///
    /// `mime_types` being `None` indicate there is no active selection anymore.
    pub fn new_selection(
        &mut self,
        selection: SelectionTarget,
        mime_types: Option<Vec<String>>,
    ) -> Result<(), ReplyOrIdError> {
        let selection = match selection {
            SelectionTarget::Clipboard => &mut self.clipboard,
            SelectionTarget::Primary => &mut self.primary,
        };

        if let Some(mime_types) = mime_types {
            selection.proxy_requested = true;
            selection.mime_types = mime_types;
            self.conn
                .set_selection_owner(*selection.window, selection.atom, x11rb::CURRENT_TIME)?;
            self.conn.flush()?;
        } else {
            let was_proxy = selection.owner_state.is_wayland_proxy() || selection.proxy_requested;
            selection.proxy_requested = false;
            if was_proxy {
                selection.mime_types = Vec::new();
                self.conn
                    .set_selection_owner(x11rb::NONE, selection.atom, selection.timestamp())?;
                self.conn.flush()?;
            }
        }

        Ok(())
    }

    /// Request to transfer the active `selection` for the provided `mime_type` to the provided file descriptor.
    pub fn send_selection(
        &mut self,
        selection_type: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
    ) -> Result<(), SelectionError> {
        let selection = match selection_type {
            SelectionTarget::Clipboard => &mut self.clipboard,
            SelectionTarget::Primary => &mut self.primary,
        };

        info!(
            selection = ?selection_type,
            ?mime_type,
            "Send request from XWayland",
        );

        let atom = match selection.offered_atoms.get(&mime_type).copied() {
            Some(atom) => atom,
            None => atom_from_mime(&mime_type, &self.conn, &self.atoms)?
                .ok_or(SelectionError::UnableToDetermineAtom)?,
        };

        debug!("Mime-type {:?} / Atom {:?}", mime_type, atom);

        if let Err(err) = rustix::fs::fcntl_setfl(&fd, OFlags::WRONLY | OFlags::NONBLOCK) {
            warn!(?err, "Failed to restrict wl file descriptor");
        }

        let incoming_window = self.conn.generate_id()?;
        self.conn.create_window(
            self.screen.root_depth,
            incoming_window,
            self.screen.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            self.screen.root_visual,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        self.conn.convert_selection(
            incoming_window,
            selection.atom,
            atom,
            self.atoms._WL_SELECTION,
            x11rb::CURRENT_TIME,
        )?;
        self.conn.flush()?;

        selection.prune_expired_pending();
        selection.pending_transfers.lock().unwrap().insert(
            incoming_window,
            PendingTransfer::new(OwnedX11Window::new(incoming_window, &self.conn), fd),
        );
        self.arm_transfer_watchdog();
        Ok(())
    }

    /// Atomically updates XSETTINGS with the newly provided name/value pairs
    /// (validating every name before mutating any state).
    pub fn set_xsettings(
        &mut self,
        settings: impl Iterator<Item = (String, Value)>,
    ) -> Result<(), SettingsError> {
        let batch: Vec<(String, Value)> = settings.collect();
        for (name, _) in &batch {
            XSettings::validate_name(name).map_err(|error| SettingsError::NameError {
                name: name.clone(),
                error,
            })?;
        }
        self.xsettings.set_batch(batch).map_err(|error| SettingsError::NameError {
            name: String::new(),
            error,
        })?;
        self.xsettings.update(&self.conn)?;
        self.conn.flush()?;
        Ok(())
    }

    /// Sets `Xft.dpi` on the X11 root window's `RESOURCE_MANAGER` property
    /// without clobbering any other user X resources.
    pub fn set_xft_dpi(&self, dpi: u32) -> Result<(), ReplyOrIdError> {
        settings::set_root_xft_dpi(&self.conn, self.screen.root, dpi)
    }

    /// Updates one or more keys on the X11 root window's `RESOURCE_MANAGER`
    /// property without clobbering any other user X resources.
    pub fn set_xresources(&self, updates: &[(&str, &str)]) -> Result<(), ReplyOrIdError> {
        settings::set_root_xresources(&self.conn, self.screen.root, updates)
    }

    /// Removes settings from XSETTINGS.
    pub fn remove_xsettings(&mut self, names: impl Iterator<Item = String>) -> Result<(), ConnectionError> {
        let removed = names.fold(false, |any_removed, name| {
            self.xsettings.remove(&name).is_some() | any_removed
        });
        if removed {
            self.xsettings.update(&self.conn)?;
        }
        Ok(())
    }

    /// Clears all settings from XSETTINGS.
    pub fn clear_xsettings(&mut self) -> Result<(), ConnectionError> {
        self.xsettings.clear();
        self.xsettings.update(&self.conn)
    }

    /// Gets the current primary output as advertised by xrandr
    pub fn get_randr_primary_output(&self) -> Result<Option<String>, ReplyError> {
        let current_primary = self
            .conn
            .randr_get_output_primary(self.screen.root)?
            .reply()?
            .output;
        self.get_randr_output_name(current_primary)
    }

    fn get_randr_output_name(&self, output: u32) -> Result<Option<String>, ReplyError> {
        if output == x11rb::NONE {
            return Ok(None);
        }

        let res = self
            .conn
            .randr_get_screen_resources_current(self.screen.root)?
            .reply()?;
        let info = self
            .conn
            .randr_get_output_info(output, res.config_timestamp)?
            .reply()?;
        Ok(Some(String::from_utf8_lossy(&info.name).into_owned()))
    }

    /// Updates the primary output as advertised by xrandr
    pub fn set_randr_primary_output(&mut self, output: Option<&Output>) -> Result<(), PrimaryOutputError> {
        let current_primary = self
            .conn
            .randr_get_output_primary(self.screen.root)?
            .reply()?
            .output;
        let Some(output) = output else {
            if current_primary != x11rb::NONE {
                self.conn
                    .randr_set_output_primary(self.screen.root, x11rb::NONE)?;
                self.conn.flush()?;
            }
            self.randr_primary = x11rb::NONE;
            return Ok(());
        };

        let res = self
            .conn
            .randr_get_screen_resources_current(self.screen.root)?
            .reply()?;
        for output_xid in res.outputs {
            let info = self
                .conn
                .randr_get_output_info(output_xid, res.config_timestamp)?
                .reply()?;
            let name =
                std::str::from_utf8(&info.name).expect("X11 protocol violation, output name not utf-8");
            if name == output.name() {
                // we got our output
                if output_xid != current_primary {
                    self.conn.randr_set_output_primary(self.screen.root, output_xid)?;
                    self.conn.flush()?;
                }
                // Update `self.randr_primary` directly instead of pushing to
                // `sequences_to_ignore`: `RandrNotify` already deduplicates via
                // `current_primary != xwm.randr_primary`, whereas ignoring the
                // last request's sequence number with no trailing X11 request
                // would cause X11Wm to drop all subsequent events from other
                // X11 clients (which carry the connection's last sequence number).
                self.randr_primary = output_xid;
                return Ok(());
            }
        }

        Err(PrimaryOutputError::OutputUnknown)
    }

    /// Sets the state of the "showing desktop" flag
    ///
    /// This updates the `_NET_SHOWING_DESKTOP` property on the root window to reflect whether or
    /// not the compositor is in "show desktop" mode.  This mode is usually used to temporarily
    /// hide all windows so the user can see the desktop.
    ///
    /// Note that this function does not show or hide any windows; the compositor is expected to
    /// manage window state itself.
    pub fn set_showing_desktop(&mut self, is_showing_desktop: bool) -> Result<(), ReplyOrIdError> {
        if self.is_showing_desktop != is_showing_desktop {
            let value = if is_showing_desktop { 1 } else { 0 };
            self.conn.change_property32(
                PropMode::REPLACE,
                self.screen.root,
                self.atoms._NET_SHOWING_DESKTOP,
                AtomEnum::CARDINAL,
                &[value],
            )?;
            self.conn.flush()?;
            self.is_showing_desktop = is_showing_desktop;
        }

        Ok(())
    }

    /// Returns the state of the "showing desktop" flag
    pub fn is_showing_desktop(&self) -> bool {
        self.is_showing_desktop
    }

    fn colormap_for_visual(&self, visual: Visualid) -> Result<Colormap, ReplyOrIdError> {
        if let Some(colormap) = self.colormaps.borrow().get(&visual) {
            Ok(*colormap)
        } else {
            let colormap = self.conn.generate_id()?;
            self.conn
                .create_colormap(ColormapAlloc::NONE, colormap, self.screen.root, visual)?
                .check()?;
            self.colormaps.borrow_mut().insert(visual, colormap);
            Ok(colormap)
        }
    }
}

fn handle_event<D>(
    loop_handle: &LoopHandle<'_, D>,
    dh: &DisplayHandle,
    state: &mut D,
    xwm_id: XwmId,
    event: Event,
) -> Result<(), Box<dyn std::error::Error>>
where
    D: XwmHandler,
    D: xwayland_shell::XWaylandShellHandler,
    D: SeatHandler,
    D: DndGrabHandler,
    <D as SeatHandler>::PointerFocus: DndFocus<D>,
    <D as SeatHandler>::TouchFocus: DndFocus<D>,
    D: 'static,
{
    let xwm = state.xwm_state(xwm_id);
    let span = xwm.span.clone();
    let _guard = span.enter();
    let conn = xwm.conn.clone();

    let mut should_ignore = false;
    if let Some(seqno) = event.wire_sequence_number() {
        // `sequences_to_ignore` is pushed in request emission order (monotonically
        // modulo 2^16), so a FIFO VecDeque handles 65535 -> 0 wraparound cleanly.
        while let Some(&to_ignore) = xwm.sequences_to_ignore.front() {
            if to_ignore == seqno {
                should_ignore = true;
                break;
            }
            if to_ignore.wrapping_sub(seqno) <= u16::MAX / 2 {
                // `to_ignore` is strictly ahead of `seqno`.
                break;
            }
            xwm.sequences_to_ignore.pop_front();
        }
    }

    trace!(
        event = ?event,
        should_ignore = should_ignore,
        "Got X11 event",
    );
    if should_ignore {
        return Ok(());
    }

    // Record the freshest non-zero X11 server timestamp from events we already
    // receive so `WM_TAKE_FOCUS` carries a valid server timestamp without any
    // synchronous round-trip.
    let event_ts = match &event {
        Event::PropertyNotify(n) => n.time,
        Event::SelectionNotify(n) => n.time,
        Event::SelectionRequest(n) => n.time,
        Event::XfixesSelectionNotify(n) => n.timestamp,
        Event::RandrScreenChangeNotify(n) => n.timestamp,
        Event::SyncAlarmNotify(n) => n.timestamp,
        _ => x11rb::CURRENT_TIME,
    };
    if event_ts != x11rb::CURRENT_TIME {
        xwm.last_x11_timestamp.store(event_ts, Ordering::Release);
    }

    // If this is `true` then this event comes from another client, otherwise it was generated by the X11 server
    let event_sent_by_client = event.sent_event();

    match event {
        Event::CreateNotify(n) => {
            if n.window == *xwm.wm_window
                || n.window == *xwm.xsettings.window
                || xwm.clipboard.has_window(&n.window)
                || xwm.primary.has_window(&n.window)
                || xwm.dnd.has_window(&n.window)
            {
                return Ok(());
            }

            // Short-lived windows (e.g. GTK probe/DnD windows) may already be
            // destroyed before CreateNotify is handled; treat BadWindow as a no-op.
            let Some(attrs) = conn.get_window_attributes(n.window)?.reply_unchecked()? else {
                debug!(window = n.window, "ignoring CreateNotify for already-destroyed window");
                return Ok(());
            };
            if attrs.class != WindowClass::INPUT_OUTPUT {
                return Ok(());
            }

            xwm.conn.change_window_attributes(
                n.window,
                &ChangeWindowAttributesAux::new()
                    .event_mask(EventMask::PROPERTY_CHANGE | EventMask::FOCUS_CHANGE),
            )?;
            xwm.conn.flush()?;

            if xwm.windows.iter().any(|s| s.mapped_window_id() == Some(n.window)) {
                return Ok(());
            }

            let geometry = Rectangle::<i32, Client>::new(
                (n.x as i32, n.y as i32).into(),
                (n.width as i32, n.height as i32).into(),
            )
            .to_f64()
            .to_logical(xwm.client_scale.load(Ordering::Acquire))
            .to_i32_round();

            let surface = X11Surface::new(
                Some(xwm),
                n.window,
                n.override_redirect,
                Arc::downgrade(&conn),
                xwm.atoms,
                xwm.servertime_counter,
                geometry,
                xwm.dnd.xdnd_active.clone(),
            );
            surface.update_properties()?;
            xwm.windows.push(surface.clone());

            drop(_guard);
            if n.override_redirect {
                state.new_override_redirect_window(xwm_id, surface);
            } else {
                state.new_window(xwm_id, surface);
            }
        }
        Event::MapRequest(r) => {
            if let Some(surface) = xwm.windows.iter().find(|x| x.window_id() == r.window).cloned() {
                if surface.state.lock().unwrap().mapped_onto.is_none() {
                    // we reparent windows, because a lot of stuff expects, that we do
                    let geo_cookie = conn.get_geometry(r.window)?;
                    let attrs_cookie = conn.get_window_attributes(r.window)?;
                    let (Some(geo), Some(attrs)) = (geo_cookie.reply_unchecked()?, attrs_cookie.reply_unchecked()?)
                    else {
                        debug!(window = r.window, "ignoring MapRequest for already-destroyed window");
                        return Ok(());
                    };
                    let colormap = xwm.colormap_for_visual(attrs.visual)?;

                    let win = r.window;
                    let frame_win = conn.generate_id()?;
                    let win_aux = CreateWindowAux::new()
                        .event_mask(
                            EventMask::SUBSTRUCTURE_NOTIFY
                                | EventMask::SUBSTRUCTURE_REDIRECT
                                | EventMask::PROPERTY_CHANGE,
                        )
                        .colormap(colormap)
                        .background_pixmap(x11rb::NONE)
                        .border_pixel(0);

                    {
                        let _guard = scopeguard::guard((), |_| {
                            let _ = conn.ungrab_server();
                            let _ = conn.flush();
                        });

                        conn.grab_server()?;
                        let cookie1 = conn.create_window(
                            geo.depth,
                            frame_win,
                            xwm.screen.root,
                            geo.x,
                            geo.y,
                            geo.width,
                            geo.height,
                            0,
                            WindowClass::INPUT_OUTPUT,
                            attrs.visual,
                            &win_aux,
                        )?;
                        let cookie2 = conn.reparent_window(win, frame_win, 0, 0)?;
                        conn.map_window(win)?;

                        // Ignore all events caused by reparent_window(). All those events have the sequence number
                        // of the reparent_window() request, thus remember its sequence number. The
                        // grab_server()/ungrab_server() is done so that the server does not handle other clients
                        // in-between, which could cause other events to get the same sequence number.
                        xwm.sequences_to_ignore
                            .push_back(cookie1.sequence_number() as u16);
                        xwm.sequences_to_ignore
                            .push_back(cookie2.sequence_number() as u16);
                    }

                    surface.state.lock().unwrap().mapped_onto = Some(frame_win);

                    // A MapRequest can only happen when an X11 window does not have the
                    // override-redirect flag set. It's possible for a window to be created as
                    // override-redirect and later set the flag to false before mapping.
                    // In that case, we set the X11Surface's override-redirect state to false here
                    // to prevent `set_mapped` and `configure` from failing.
                    surface.state.lock().unwrap().override_redirect = false;

                    // Clear any stale _NET_WM_STATE from a prior withdraw/XID reuse,
                    // then read initial _NET_WM_STATE set by the client before mapping.
                    // Per EWMH spec, clients may set _NET_WM_STATE prior to mapping
                    // and the window manager must respect it.
                    {
                        surface.state.lock().unwrap().net_state.clear();
                    }
                    if let Ok(reply) = conn
                        .get_property(false, win, xwm.atoms._NET_WM_STATE, AtomEnum::ATOM, 0, 1024)?
                        .reply()
                    {
                        if let Some(states) = reply.value32() {
                            let mut state_lock = surface.state.lock().unwrap();
                            for atom in states {
                                state_lock.net_state.insert(atom);
                            }
                        }
                    }

                    if let Ok(Some(hints)) = WmHints::get(&*conn, win)?.reply_unchecked() {
                        let mut state = surface.state.lock().unwrap();
                        if matches!(hints.initial_state, Some(WmHintsState::Iconic)) {
                            state.net_state.insert(xwm.atoms._NET_WM_STATE_HIDDEN);
                        } else {
                            state.net_state.remove(&xwm.atoms._NET_WM_STATE_HIDDEN);
                        }
                    }

                    drop(_guard);
                    state.map_window_request(xwm_id, surface);
                }
            }
        }
        Event::MapNotify(n) => {
            trace!(window = ?n.window, "mapped X11 Window");
            if let Some(surface) = xwm
                .windows
                .iter()
                .find(|x|
                      // don't include the reparenting windows
                      (x.window_id() == n.window && n.override_redirect) ||
                      x.mapped_window_id() == Some(n.window))
                .cloned()
            {
                // Client may have changed override-redirect flag since window creation
                surface.state.lock().unwrap().override_redirect = n.override_redirect;

                if n.override_redirect {
                    drop(_guard);
                    state.mapped_override_redirect_window(xwm_id, surface);
                } else {
                    xwm.client_list.push(surface.window_id());
                    xwm.client_list_stacking.push(surface.window_id());
                    conn.change_property32(
                        PropMode::APPEND,
                        xwm.screen.root,
                        xwm.atoms._NET_CLIENT_LIST,
                        AtomEnum::WINDOW,
                        &[surface.window_id()],
                    )?;
                    conn.change_property32(
                        PropMode::APPEND,
                        xwm.screen.root,
                        xwm.atoms._NET_CLIENT_LIST_STACKING,
                        AtomEnum::WINDOW,
                        &[surface.window_id()],
                    )?;
                    drop(_guard);
                    state.map_window_notify(xwm_id, surface);
                }
            }
        }
        Event::ConfigureRequest(r) => {
            if let Some(surface) = xwm.windows.iter().find(|x| x.window_id() == r.window).cloned() {
                drop(_guard);

                let client_scale = xwm.client_scale.load(Ordering::Acquire);

                // Pass the request to downstream to decide
                state.configure_request(
                    xwm_id,
                    surface.clone(),
                    if u16::from(r.value_mask) & u16::from(ConfigWindow::X) != 0 {
                        Some(((r.x as f64) / client_scale).round() as i32)
                    } else {
                        None
                    },
                    if u16::from(r.value_mask) & u16::from(ConfigWindow::Y) != 0 {
                        Some(((r.y as f64) / client_scale).round() as i32)
                    } else {
                        None
                    },
                    if u16::from(r.value_mask) & u16::from(ConfigWindow::WIDTH) != 0 {
                        Some(((r.width as f64) / client_scale).round() as u32)
                    } else {
                        None
                    },
                    if u16::from(r.value_mask) & u16::from(ConfigWindow::HEIGHT) != 0 {
                        Some(((r.height as f64) / client_scale).round() as u32)
                    } else {
                        None
                    },
                    if u16::from(r.value_mask) & u16::from(ConfigWindow::STACK_MODE) != 0 {
                        match r.stack_mode {
                            StackMode::ABOVE => {
                                if u16::from(r.value_mask) & u16::from(ConfigWindow::SIBLING) != 0 {
                                    Some(Reorder::Above(r.sibling))
                                } else {
                                    Some(Reorder::Top)
                                }
                            }
                            StackMode::BELOW => {
                                if u16::from(r.value_mask) & u16::from(ConfigWindow::SIBLING) != 0 {
                                    Some(Reorder::Below(r.sibling))
                                } else {
                                    Some(Reorder::Bottom)
                                }
                            }
                            _ => None,
                        }
                    } else {
                        None
                    },
                );
                // Synthetic event
                surface.configure(None).map_err(|err| match err {
                    X11SurfaceError::UnsupportedForOverrideRedirect => unreachable!(),
                    err => err,
                })?;
            }
        }
        Event::ConfigureNotify(n) => {
            trace!(window = ?n, "configured X11 Window");

            let client_scale = xwm.client_scale.load(Ordering::Acquire);
            let geometry = Rectangle::<i32, Client>::new(
                (n.x as i32, n.y as i32).into(),
                (n.width as i32, n.height as i32).into(),
            )
            .to_f64()
            .to_logical(client_scale)
            .to_i32_round();

            if let Some(surface) = xwm
                .windows
                .iter()
                .find(|x| x.mapped_window_id() == Some(n.window))
                .cloned()
            {
                drop(_guard);
                state.configure_notify(
                    xwm_id,
                    surface,
                    geometry,
                    if n.above_sibling == x11rb::NONE {
                        None
                    } else {
                        Some(n.above_sibling)
                    },
                );
            } else if let Some(surface) = xwm.windows.iter().find(|x| x.window_id() == n.window).cloned() {
                if surface.is_override_redirect() {
                    surface.state.lock().unwrap().last_configure = geometry;
                    drop(_guard);
                    state.configure_notify(
                        xwm_id,
                        surface,
                        geometry,
                        if n.above_sibling == x11rb::NONE {
                            None
                        } else {
                            Some(n.above_sibling)
                        },
                    );
                }
            }
        }
        Event::UnmapNotify(n) => {
            let surface = xwm.windows.iter().find(|x| x.window_id() == n.window).cloned();

            // Based on ICCCM 4.1.4: https://www.x.org/releases/current/doc/xorg-docs/icccm/icccm.html#Changing_Window_State
            let ignore = surface.as_ref().is_none_or(|surface| {
                if surface.is_override_redirect() {
                    // Window not managed by us, so we only care about the real notify sent by the server
                    event_sent_by_client
                } else {
                    // If it is no longer in our frame, this is most likely a second part of the Withdraw sequence, so it's safe to ignore
                    surface.state.lock().unwrap().mapped_onto.is_none()
                }
            });

            if ignore {
                trace!(
                    window = ?n.window,
                    surface_found = ?surface.is_some(),
                    event_sent_by_client, "ignoring UnmapNotify"
                );
            } else if let Some(surface) = surface {
                xwm.client_list.retain(|w| *w != surface.window_id());
                xwm.client_list_stacking.retain(|w| *w != surface.window_id());
                {
                    let _guard = scopeguard::guard((), |_| {
                        let _ = conn.ungrab_server();
                        let _ = conn.flush();
                    });
                    conn.grab_server()?;
                    conn.change_property32(
                        PropMode::REPLACE,
                        xwm.screen.root,
                        xwm.atoms._NET_CLIENT_LIST,
                        AtomEnum::WINDOW,
                        &xwm.client_list,
                    )?;
                    conn.change_property32(
                        PropMode::REPLACE,
                        xwm.screen.root,
                        xwm.atoms._NET_CLIENT_LIST_STACKING,
                        AtomEnum::WINDOW,
                        &xwm.client_list_stacking,
                    )?;
                    if !surface.is_override_redirect() {
                        let client_scale = xwm.client_scale.load(Ordering::Acquire);
                        let (root_x, root_y, frame) = {
                            let mut state = surface.state.lock().unwrap();
                            let client_loc = state
                                .last_configure
                                .loc
                                .to_f64()
                                .to_client_precise_round::<_, i32>(client_scale);
                            (client_loc.x, client_loc.y, state.mapped_onto.take())
                        };

                        // It is possible that synthetic UnmapNotify will reach us when the window is mapped (eg. quick show-hide sequence),
                        // honor the request and unmap before reparenting, to make sure it does not remap after reparent
                        let cookie = conn.unmap_window(n.window)?;
                        xwm.sequences_to_ignore
                            .push_back(cookie.sequence_number() as u16);

                        conn.reparent_window(
                            n.window,
                            xwm.screen.root,
                            root_x.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                            root_y.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                        )?;
                        if let Some(frame) = frame {
                            conn.destroy_window(frame)?;
                        }
                        surface.reset_on_withdraw(&conn);
                        conn.change_property32(
                            PropMode::REPLACE,
                            n.window,
                            xwm.atoms.WM_STATE,
                            xwm.atoms.WM_STATE,
                            &[0 /*WithdrawnState*/, 0 /*WINDOW_NONE*/],
                        )?;
                    }
                }
                drop(_guard);
                state.unmapped_window(xwm_id, surface.clone());
                {
                    surface.set_wl_surface(state, None);
                }
            }
        }
        Event::DestroyNotify(n) => {
            xwm.clipboard.window_destroyed(&n.window, loop_handle);
            xwm.primary.window_destroyed(&n.window, loop_handle);
            xwm.dnd.window_destroyed(&n.window, loop_handle);

            if let Some(pos) = xwm.windows.iter().position(|x| x.window_id() == n.window) {
                let surface = xwm.windows.remove(pos);

                // Keep _NET_CLIENT_LIST and _NET_CLIENT_LIST_STACKING in lockstep and
                // destroy any reparenting frame left behind when DestroyNotify skips UnmapNotify.
                let prev_client_len = xwm.client_list.len();
                let prev_stack_len = xwm.client_list_stacking.len();
                xwm.client_list.retain(|w| *w != n.window);
                xwm.client_list_stacking.retain(|w| *w != n.window);
                if xwm.client_list.len() != prev_client_len {
                    let _ = conn.change_property32(
                        PropMode::REPLACE,
                        xwm.screen.root,
                        xwm.atoms._NET_CLIENT_LIST,
                        AtomEnum::WINDOW,
                        &xwm.client_list,
                    );
                }
                if xwm.client_list_stacking.len() != prev_stack_len {
                    let _ = conn.change_property32(
                        PropMode::REPLACE,
                        xwm.screen.root,
                        xwm.atoms._NET_CLIENT_LIST_STACKING,
                        AtomEnum::WINDOW,
                        &xwm.client_list_stacking,
                    );
                }
                let (lingering_frame, pending_serial) = {
                    let mut st = surface.state.lock().unwrap();
                    (st.mapped_onto.take(), st.wl_surface_serial)
                };
                if let Some(frame) = lingering_frame {
                    let _ = conn.destroy_window(frame);
                }

                surface.handle_destroyed();
                drop(_guard);
                if let Some(serial) = pending_serial {
                    XWaylandShellHandler::xwayland_shell_state(state).cancel_x11(serial);
                }
                state.destroyed_window(xwm_id, surface);
            }
        }
        Event::XfixesSelectionNotify(n) => {
            if n.selection == xwm.atoms._XSETTINGS_S0 {
                // Only reclaim when the selection becomes unowned so we never
                // enter a SetSelectionOwner ping-pong loop with another daemon.
                if n.owner == x11rb::NONE {
                    let _ = xwm.xsettings.reclaim_owner(&conn);
                }
                return Ok(());
            }

            let selection = match n.selection {
                x if x == xwm.atoms.CLIPBOARD => &mut xwm.clipboard,
                x if x == xwm.atoms.PRIMARY => &mut xwm.primary,
                x if x == xwm.atoms.XdndSelection => {
                    let id = xwm.id();
                    drop(_guard);
                    return XWmDnd::xfixes_selection_notify(dh, state, id, n).map_err(Into::into);
                }
                _ => return Ok(()),
            };

            match selection
                .owner_state
                .on_xfixes_notify(n.owner, *selection.window, n.timestamp)
            {
                OwnerTransition::Unchanged => return Ok(()),
                OwnerTransition::BecameWaylandProxy => {
                    selection.offered_atoms.clear();
                    selection.abort_incoming(loop_handle);
                    if !selection.proxy_requested {
                        // Wayland cleared the selection before our async
                        // `SetSelectionOwner` round-trip completed; immediately
                        // release X11 ownership so no stale proxy lingers.
                        conn.set_selection_owner(x11rb::NONE, selection.atom, n.timestamp)?;
                        conn.flush()?;
                    }
                    xwm.disarm_transfer_watchdog_if_idle(loop_handle);
                    return Ok(());
                }
                OwnerTransition::ClearedFromX11Client => {
                    selection.proxy_requested = false;
                    selection.offered_atoms.clear();
                    selection.abort_incoming(loop_handle);
                    let selection_ty = selection.type_().unwrap();
                    xwm.disarm_transfer_watchdog_if_idle(loop_handle);
                    drop(_guard);
                    state.cleared_selection(xwm_id, selection_ty);
                    return Ok(());
                }
                OwnerTransition::BecameX11Client { .. } => {
                    selection.proxy_requested = false;
                    selection.offered_atoms.clear();
                    selection.abort_incoming(loop_handle);
                    // Query the new selection's TARGETS, which triggers SelectionNotify.
                    conn.convert_selection(
                        *selection.window,
                        selection.atom,
                        xwm.atoms.TARGETS,
                        xwm.atoms._WL_SELECTION,
                        n.timestamp,
                    )?;
                    conn.flush()?;
                    xwm.disarm_transfer_watchdog_if_idle(loop_handle);
                }
            }
        }
        Event::SelectionNotify(n) => {
            let selection = match n.selection {
                x if x == xwm.atoms.CLIPBOARD => &mut xwm.clipboard,
                x if x == xwm.atoms.PRIMARY => &mut xwm.primary,
                x if x == xwm.atoms.XdndSelection => &mut xwm.dnd.selection,
                _ => return Ok(()),
            };

            match SelectionNotifyKind::decode(n.property, n.target) {
                SelectionNotifyKind::Refused => {
                    // ICCCM §2.2: property == NONE signals refused conversion.
                    selection.pending_transfers.lock().unwrap().remove(&n.requestor);
                    if let Some(transfer) = selection.incoming.remove(&n.requestor) {
                        transfer.destroy(loop_handle);
                    }
                    xwm.disarm_transfer_watchdog_if_idle(loop_handle);
                }
                SelectionNotifyKind::Data { target, .. } if target == xwm.atoms.TARGETS => {
                    if let Some(prop) = conn
                        .get_property(
                            true,
                            *selection.window,
                            xwm.atoms._WL_SELECTION,
                            AtomEnum::ANY,
                            0,
                            4096,
                        )?
                        .reply_unchecked()?
                    {
                        if prop.type_ == AtomEnum::ATOM.into() {
                            if let Some(values) = prop.value32() {
                                let raw_atoms: Vec<u32> = values.collect();
                                let (mime_types, offered_atoms) =
                                    resolve_offered_mime_types(&raw_atoms, &conn, &xwm.atoms)?;
                                selection.offered_atoms = offered_atoms;

                                if let Some(selection) = selection.type_() {
                                    drop(_guard);
                                    XwmHandler::new_selection(state, xwm_id, selection, mime_types);
                                }
                            }
                        }
                    }
                }
                SelectionNotifyKind::Data { property, target } => {
                    let transfer = if let Some(transfer) = selection.incoming.get_mut(&n.requestor) {
                        transfer
                    } else {
                        let Some(pending) = selection.pending_transfers.lock().unwrap().remove(&n.requestor)
                        else {
                            warn!(
                                "No file descriptor for incoming transfer to {}. Dropping...",
                                n.requestor
                            );
                            return Ok(());
                        };
                        let PendingTransfer { window, fd, .. } = pending;

                        let loop_handle_clone = loop_handle.clone();
                        let incoming_window = *window;
                        let atom = n.selection;
                        let token = loop_handle
                            .insert_source(
                                Generic::new(fd, Interest::WRITE, Mode::Level),
                                move |_, fd, data| {
                                    let Some(xwm) = data.try_xwm_state(xwm_id) else {
                                        return Ok(PostAction::Remove);
                                    };
                                    let conn = xwm.conn.clone();
                                    let atoms = xwm.atoms;
                                    let selection = match atom {
                                        x if x == atoms.CLIPBOARD => &mut xwm.clipboard,
                                        x if x == atoms.PRIMARY => &mut xwm.primary,
                                        x if x == atoms.XdndSelection => &mut xwm.dnd.selection,
                                        _ => unreachable!(),
                                    };
                                    if let Some(transfer) = selection.incoming.get_mut(&incoming_window) {
                                        match write_selection_callback(fd.as_fd(), &conn, &atoms, transfer) {
                                            Ok(IncomingAction::WaitForWritable) => {
                                                return Ok(PostAction::Continue);
                                            }
                                            Ok(IncomingAction::WaitForProperty) if !transfer.incr_done => {
                                                return Ok(PostAction::Disable);
                                            }
                                            Ok(_) | Err(_) => {
                                                selection
                                                    .incoming
                                                    .remove(&incoming_window)
                                                    .unwrap()
                                                    .destroy(&loop_handle_clone);
                                                xwm.disarm_transfer_watchdog_if_idle(&loop_handle_clone);
                                            }
                                        };
                                    }
                                    Ok(PostAction::Remove)
                                },
                            )
                            .map_err(|err| err.error)?;
                        loop_handle.disable(&token)?;

                        let transfer = IncomingTransfer {
                            token: Some(token),
                            window,
                            incr: false,
                            source_data: std::collections::VecDeque::new(),
                            total_bytes: 0,
                            latin1_to_utf8: target == u32::from(AtomEnum::STRING),
                            incr_done: false,
                            last_activity: Instant::now(),
                        };
                        selection.incoming.insert(incoming_window, transfer);
                        xwm.transfer_watchdog_ping.ping();
                        selection.incoming.get_mut(&incoming_window).unwrap()
                    };

                    if let Some(prop) = conn
                        .get_property(
                            true,
                            *transfer.window,
                            property,
                            AtomEnum::ANY,
                            0,
                            MAX_SELECTION_LONG_LENGTH,
                        )?
                        .reply_unchecked()?
                    {
                        let type_ = prop.type_;
                        if type_ == xwm.atoms.INCR {
                            transfer.incr = true;
                            return Ok(());
                        } else if transfer.token.is_some() {
                            if type_ == u32::from(AtomEnum::STRING) {
                                transfer.latin1_to_utf8 = true;
                            }
                            if transfer.read_selection_prop(prop) {
                                let _ = loop_handle.enable(transfer.token.as_ref().unwrap());
                            } else if let Some(transfer) = selection.incoming.remove(&n.requestor) {
                                transfer.destroy(loop_handle);
                                xwm.disarm_transfer_watchdog_if_idle(loop_handle);
                            }
                        } else {
                            selection.incoming.remove(&n.requestor);
                            xwm.disarm_transfer_watchdog_if_idle(loop_handle);
                        }
                    } else if let Some(transfer) = selection.incoming.remove(&n.requestor) {
                        transfer.destroy(loop_handle);
                        xwm.disarm_transfer_watchdog_if_idle(loop_handle);
                    }
                }
            }
        }
        Event::SelectionRequest(n) => {
            let selection_type = match n.selection {
                x if x == xwm.atoms.CLIPBOARD => xwm.clipboard.type_(),
                x if x == xwm.atoms.PRIMARY => xwm.primary.type_(),
                x if x == xwm.atoms.XdndSelection => xwm.dnd.selection.type_(),
                _ => {
                    warn!(
                        target = ?n.selection,
                        "Got SelectionRequest for unknown Target",
                    );
                    send_selection_notify_resp(&conn, &n, false)?;
                    return Ok(());
                }
            };

            // work around borrowing
            drop(_guard);
            let allow_access = selection_type
                .map(|type_| state.allow_selection_access(xwm_id, type_))
                .unwrap_or(true);

            let xwm = state.xwm_state(xwm_id);
            let selection = match n.selection {
                x if x == xwm.atoms.CLIPBOARD => &mut xwm.clipboard,
                x if x == xwm.atoms.PRIMARY => &mut xwm.primary,
                x if x == xwm.atoms.XdndSelection => &mut xwm.dnd.selection,
                _ => unreachable!(),
            };

            let _guard = xwm.span.enter();
            if n.requestor == *selection.window {
                warn!("Got SelectionRequest from our own selection window.");
                send_selection_notify_resp(&conn, &n, false)?;
                return Ok(());
            }

            if selection.window != n.owner {
                if n.time != x11rb::CURRENT_TIME && n.time < selection.timestamp() {
                    warn!(
                        got = n.time,
                        expected = selection.timestamp(),
                        "Ignoring request with too old timestamp",
                    );
                    send_selection_notify_resp(&conn, &n, false)?;
                }

                // dont fail requests, when we are not the owner anymore
                return Ok(());
            }

            if allow_access {
                let dest_property = effective_request_property(n.property, n.target);
                match n.target {
                    x if x == xwm.atoms.TARGETS => {
                        if selection.mime_types.is_empty() {
                            send_selection_notify_resp(&conn, &n, false)?;
                            return Ok(());
                        }

                        let mut targets = vec![xwm.atoms.TARGETS, xwm.atoms.TIMESTAMP];
                        let push_unique = |targets: &mut Vec<u32>, atom: u32| {
                            if !targets.contains(&atom) {
                                targets.push(atom);
                            }
                        };
                        for mime in &selection.mime_types {
                            if mime == "text/plain;charset=utf-8" {
                                push_unique(&mut targets, xwm.atoms.UTF8_STRING);
                                push_unique(&mut targets, xwm.atoms.TEXT_PLAIN_UTF8);
                                push_unique(&mut targets, AtomEnum::STRING.into());
                            } else if let Some(atom) = atom_from_mime(mime, &conn, &xwm.atoms).ok().flatten() {
                                push_unique(&mut targets, atom);
                            }
                        }
                        trace!(requstor = n.requestor, ?targets, "Sending TARGETS");
                        conn.change_property32(
                            PropMode::REPLACE,
                            n.requestor,
                            dest_property,
                            AtomEnum::ATOM,
                            &targets,
                        )?;
                        send_selection_notify_resp(&conn, &n, true)?;
                    }
                    x if x == xwm.atoms.TIMESTAMP => {
                        let ts = selection.timestamp();
                        trace!(
                            requestor = n.requestor,
                            timestamp = ts,
                            "Sending TIMESTAMP",
                        );
                        conn.change_property32(
                            PropMode::REPLACE,
                            n.requestor,
                            dest_property,
                            AtomEnum::INTEGER,
                            &[ts],
                        )?;
                        send_selection_notify_resp(&conn, &n, true)?;
                    }
                    x if x == xwm.atoms.DELETE => {
                        send_selection_notify_resp(&conn, &n, true)?;
                    }
                    target => {
                        let mime_type = if target == u32::from(AtomEnum::STRING) {
                            if selection
                                .mime_types
                                .iter()
                                .any(|m| m == "text/plain;charset=utf-8")
                            {
                                "text/plain;charset=utf-8".to_string()
                            } else if selection.mime_types.iter().any(|m| m == "text/plain") {
                                "text/plain".to_string()
                            } else {
                                warn!("STRING requested by X client but no text mime offered");
                                send_selection_notify_resp(&conn, &n, false)?;
                                return Ok(());
                            }
                        } else {
                            let Some(mime_type) = mime_from_atom(target, &conn, &xwm.atoms)? else {
                                debug!("Unable to determine mime type from atom: {}", target);
                                send_selection_notify_resp(&conn, &n, false)?;
                                return Ok(());
                            };
                            if !selection.mime_types.contains(&mime_type) {
                                warn!(mime_type, "Mime type requested by X client not offered",);
                                send_selection_notify_resp(&conn, &n, false)?;
                                return Ok(());
                            }
                            mime_type
                        };

                        // Keep `send_fd` blocking (standard Wayland `wl_data_source.send`
                        // contract so >64 KiB writers like `wl-copy` or screenshot-to-clipboard
                        // don't get EAGAIN after one pipe buffer), while making only `recv_fd`
                        // non-blocking for calloop.
                        let (recv_fd, send_fd) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)
                            .map_err(|err| ConnectionError::IoError(std::io::Error::from(err)))?;
                        rustix::fs::fcntl_setfl(&recv_fd, rustix::fs::OFlags::NONBLOCK)
                            .map_err(|err| ConnectionError::IoError(std::io::Error::from(err)))?;

                        // It seems that if we ever try to reply to a selection request after
                        // another has been sent by the same requestor, the requestor never reads
                        // from it. It appears to only ever read from the latest, so purge stale
                        // transfers to prevent clipboard hangs.

                        if let Some(transfer) = selection.outgoing.remove(&n.requestor) {
                            debug!(
                                requestor = transfer.request.requestor,
                                "Destroying stale transfer",
                            );
                            if !transfer.is_incr() {
                                send_selection_notify_resp(&transfer.conn, &transfer.request, false)?;
                            }
                            transfer.destroy(loop_handle);
                        }

                        let requestor = n.requestor;
                        let atom = selection.atom;
                        let loop_handle_clone = loop_handle.clone();

                        let token = loop_handle.insert_source(
                            Generic::new(recv_fd, Interest::READ, Mode::Level),
                            move |_, fd, data| {
                                let Some(xwm) = data.try_xwm_state(xwm_id) else {
                                    return Ok(PostAction::Remove);
                                };
                                let conn = xwm.conn.clone();
                                let atoms = xwm.atoms;
                                let selection = match atom {
                                    x if x == atoms.CLIPBOARD => &mut xwm.clipboard,
                                    x if x == atoms.PRIMARY => &mut xwm.primary,
                                    x if x == atoms.XdndSelection => &mut xwm.dnd.selection,
                                    _ => unreachable!(),
                                };

                                if let Some(transfer) = selection.outgoing.get_mut(&requestor) {
                                    match read_selection_callback(&conn, &atoms, fd.as_fd(), transfer) {
                                        Ok(OutgoingAction::WaitForReadable) => {
                                            return Ok(PostAction::Continue);
                                        } // transfer ongoing
                                        Ok(OutgoingAction::PauseReading) => {
                                            return Ok(PostAction::Disable);
                                        } // backpressure until PropertyNotify(DELETE)
                                        Ok(OutgoingAction::Done) => {
                                            let _ = transfer.token.take();
                                            selection.outgoing.remove(&requestor);
                                            xwm.disarm_transfer_watchdog_if_idle(&loop_handle_clone);
                                        }
                                        Err(err) => {
                                            warn!(?err, "Transfer aborted");
                                            let _ = transfer.token.take();
                                            selection.outgoing.remove(&requestor);
                                            xwm.disarm_transfer_watchdog_if_idle(&loop_handle_clone);
                                        }
                                        Ok(OutgoingAction::DoneReading) => {
                                            let _ = transfer.token.take();
                                            // Cleanup will happen on property delete for incremental transfers
                                        }
                                    };
                                }

                                Ok(PostAction::Remove)
                            },
                        );

                        let token = match token {
                            Ok(token) => token,
                            Err(err) => {
                                warn!(
                                    err = ?err.error,
                                    "Failed to initialize event loop source for clipboard transfer",

                                );
                                send_selection_notify_resp(&conn, &n, false)?;
                                return Ok(());
                            }
                        };

                        debug!(requestor = n.requestor, ?mime_type, "Created outgoing transfer",);
                        let mut transfer = OutgoingTransfer::new(conn.clone(), n);
                        transfer.token = Some(token);
                        selection.outgoing.insert(n.requestor, transfer);
                        xwm.transfer_watchdog_ping.ping();

                        let selection_type = selection.type_();
                        drop(_guard);

                        if let Some(selection_type) = selection_type {
                            XwmHandler::send_selection(state, xwm_id, selection_type, mime_type, send_fd);
                        } else {
                            xwm.dnd.transfer(&mime_type, send_fd);
                        }
                    }
                }
            } else {
                // selection was denied
                send_selection_notify_resp(&conn, &n, false)?;
            }
        }
        Event::PropertyNotify(n) => {
            if n.state == Property::NEW_VALUE && n.atom == xwm.atoms._WL_SELECTION {
                if let Some(selection) = if xwm.clipboard.incoming.contains_key(&n.window) {
                    Some(&mut xwm.clipboard)
                } else if xwm.primary.incoming.contains_key(&n.window) {
                    Some(&mut xwm.primary)
                } else if xwm.dnd.selection.incoming.contains_key(&n.window) {
                    Some(&mut xwm.dnd.selection)
                } else {
                    None
                } {
                    let transfer = selection.incoming.get_mut(&n.window).unwrap();
                    if transfer.incr {
                        if let Some(prop) = conn
                            .get_property(
                                false,
                                *transfer.window,
                                xwm.atoms._WL_SELECTION,
                                AtomEnum::ANY,
                                0,
                                MAX_SELECTION_LONG_LENGTH,
                            )?
                            .reply_unchecked()?
                        {
                            if prop.value_len == 0 {
                                let _ = conn.delete_property(*transfer.window, xwm.atoms._WL_SELECTION);
                                let _ = conn.flush();
                                debug!(?transfer, "Incr Transfer complete!");
                                if transfer.source_data.is_empty() {
                                    selection.incoming.remove(&n.window).unwrap().destroy(loop_handle);
                                    xwm.disarm_transfer_watchdog_if_idle(loop_handle);
                                } else {
                                    transfer.incr_done = true;
                                }
                            } else if transfer.read_selection_prop(prop) {
                                if let Some(token) = transfer.token.as_ref() {
                                    let _ = loop_handle.enable(token);
                                } else {
                                    selection.incoming.remove(&n.window);
                                    xwm.disarm_transfer_watchdog_if_idle(loop_handle);
                                }
                            } else {
                                let _ = conn.delete_property(*transfer.window, xwm.atoms._WL_SELECTION);
                                let _ = conn.flush();
                                selection.incoming.remove(&n.window).unwrap().destroy(loop_handle);
                                xwm.disarm_transfer_watchdog_if_idle(loop_handle);
                            }
                        }
                    }
                }
            } else if n.atom == xwm.atoms._NET_WM_SYNC_REQUEST_COUNTER {
                if let Some(surface) = xwm.windows.iter().find(|w| w.window_id() == n.window).cloned() {
                    surface.init_net_wm_sync_request()?;
                }
            }

            if n.state == Property::DELETE {
                if let Some(selection) = if xwm
                    .clipboard
                    .outgoing
                    .get(&n.window)
                    .is_some_and(|t| t.is_incr() && t.property == n.atom)
                {
                    Some(&mut xwm.clipboard)
                } else if xwm
                    .primary
                    .outgoing
                    .get(&n.window)
                    .is_some_and(|t| t.is_incr() && t.property == n.atom)
                {
                    Some(&mut xwm.primary)
                } else if xwm
                    .dnd
                    .selection
                    .outgoing
                    .get(&n.window)
                    .is_some_and(|t| t.is_incr() && t.property == n.atom)
                {
                    Some(&mut xwm.dnd.selection)
                } else {
                    None
                } {
                    let transfer = selection.outgoing.get_mut(&n.window).unwrap();
                    transfer.last_activity = Instant::now();
                    let finished = transfer.on_property_deleted()?;
                    if finished {
                        if let Some(transfer) = selection.outgoing.remove(&n.window) {
                            transfer.destroy(loop_handle);
                        }
                        xwm.disarm_transfer_watchdog_if_idle(loop_handle);
                    } else if transfer.needs_more_data() {
                        if let Some(token) = transfer.token.as_ref() {
                            let _ = loop_handle.enable(token);
                        }
                    }
                }
            }

            if let Some(surface) = xwm.windows.iter().find(|x| x.window_id() == n.window).cloned() {
                if let Some(property) = surface.update_property(n.atom)? {
                    drop(_guard);
                    state.property_notify(xwm_id, surface, property);
                }
            }
        }
        Event::FocusIn(n)
            if n.event == xwm.screen.root
                && matches!(n.detail, NotifyDetail::NONE | NotifyDetail::POINTER_ROOT) =>
        {
            conn.change_property32(
                PropMode::REPLACE,
                xwm.screen.root,
                xwm.atoms._NET_ACTIVE_WINDOW,
                AtomEnum::WINDOW,
                &[x11rb::NONE],
            )?;
        }
        Event::FocusIn(n)
            if n.detail != NotifyDetail::POINTER
                && !matches!(n.mode, NotifyMode::GRAB | NotifyMode::UNGRAB) =>
        {
            if xwm.windows.iter().any(|x| x.window_id() == n.event) {
                conn.change_property32(
                    PropMode::REPLACE,
                    xwm.screen.root,
                    xwm.atoms._NET_ACTIVE_WINDOW,
                    AtomEnum::WINDOW,
                    &[n.event],
                )?;
            }
        }
        Event::ClientMessage(msg) => {
            if tracing::enabled!(tracing::Level::TRACE) {
                if let Some(reply) = conn.get_atom_name(msg.type_)?.reply_unchecked()? {
                    trace!(
                        event = %String::from_utf8_lossy(&reply.name),
                        message = ?msg,
                        "got X11 client event message",
                    );
                }
            }
            match msg.type_ {
                x if x == xwm.atoms.WL_SURFACE_ID => {
                    let wid = msg.data.as_data32()[0];
                    info!(
                        window = ?msg.window,
                        surface = ?wid,
                        "mapped X11 window to surface",
                    );
                    if let Some(surface) = xwm
                        .windows
                        .iter_mut()
                        .find(|x| x.window_id() == msg.window || x.mapped_window_id() == Some(msg.window))
                    {
                        // This is the old, deprecated method for associating a
                        // wl_surface with an X11 window. It can race with the
                        // lifecycle of the wl_surface. Still, we can make it
                        // available to compositors who want to support old
                        // versions of xwayland by manually matching on ID in an
                        // idle callback.
                        surface.state.lock().unwrap().wl_surface_id = Some(wid);
                    }
                }
                x if x == xwm.atoms.WL_SURFACE_SERIAL => {
                    // This handles the case that the serial was already set on
                    // the wayland side. For the reverse order, we have a commit
                    // hook.
                    if let Some(xsurface) = xwm
                        .windows
                        .iter_mut()
                        .find(|x| x.window_id() == msg.window || x.mapped_window_id() == Some(msg.window))
                        .cloned()
                    {
                        drop(_guard);

                        let serial_lo = msg.data.as_data32()[0];
                        let serial_hi = msg.data.as_data32()[1];
                        let serial = u64::from(serial_lo) | (u64::from(serial_hi) << 32);

                        let surface_state = xsurface.state.clone();
                        let mut guard = surface_state.lock().unwrap();
                        guard.wl_surface_serial = Some(serial);
                        std::mem::drop(guard);

                        match xwayland_shell::XWaylandShellHandler::xwayland_shell_state(state)
                            .arrive_x11(serial, xsurface.window_id())
                        {
                            xwayland_shell::rendezvous::ArriveX11::Matched(wl_surface) => {
                                debug!(
                                    window = ?xsurface.window_id(),
                                    wl_surface = ?wl_surface.id().protocol_id(),
                                    "associated X11 window to wl_surface",
                                );
                                xsurface.set_wl_surface(state, Some(wl_surface.clone()));
                                XWaylandShellHandler::surface_associated(state, xwm_id, wl_surface, xsurface);
                            }
                            xwayland_shell::rendezvous::ArriveX11::Pending => {
                                debug!(
                                    window = ?msg.window,
                                    serial = serial,
                                    "no matching wl_surface yet for X11 window",
                                );
                                xsurface.set_wl_surface(state, None);
                            }
                            xwayland_shell::rendezvous::ArriveX11::InvalidSerial => {
                                warn!(window = ?msg.window, "Ignoring WL_SURFACE_SERIAL with zero serial");
                            }
                        }
                    }
                }
                x if x == xwm.atoms.WM_CHANGE_STATE => {
                    let data = msg.data.as_data32();
                    if let Some(surface) = xwm.windows.iter().find(|x| x.window_id() == msg.window).cloned() {
                        drop(_guard);
                        match data[0] {
                            1 => state.unminimize_request(xwm_id, surface),
                            3 => state.minimize_request(xwm_id, surface),
                            _ => {}
                        }
                    }
                }
                x if x == xwm.atoms._NET_WM_STATE => {
                    let data = msg.data.as_data32();
                    debug!(
                        "X11: Got _NET_WM_STATE change request to ({:?}): {:?} / {:?}",
                        match &data[0] {
                            0 => "REMOVE",
                            1 => "SET",
                            2 => "TOGGLE",
                            _ => "Unknown",
                        },
                        conn.get_atom_name(data[1])?
                            .reply_unchecked()?
                            .map(|reply| String::from_utf8(reply.name)),
                        conn.get_atom_name(data[2])?
                            .reply_unchecked()?
                            .map(|reply| String::from_utf8(reply.name)),
                    );
                    if let Some(surface) = xwm.windows.iter().find(|x| x.window_id() == msg.window).cloned() {
                        let atoms = xwm.atoms;
                        drop(_guard);
                        let is_both_max = (data[1] == atoms._NET_WM_STATE_MAXIMIZED_HORZ
                            && data[2] == atoms._NET_WM_STATE_MAXIMIZED_VERT)
                            || (data[1] == atoms._NET_WM_STATE_MAXIMIZED_VERT
                                && data[2] == atoms._NET_WM_STATE_MAXIMIZED_HORZ);
                        if is_both_max {
                            match data[0] {
                                0 => {
                                    if surface.is_maximized() {
                                        state.unmaximize_request(xwm_id, surface);
                                    }
                                }
                                1 => {
                                    if !surface.is_maximized() {
                                        state.maximize_request(xwm_id, surface);
                                    }
                                }
                                2 => {
                                    if surface.is_maximized() {
                                        state.unmaximize_request(xwm_id, surface);
                                    } else {
                                        state.maximize_request(xwm_id, surface);
                                    }
                                }
                                _ => {}
                            }
                        } else {
                            // EWMH allows up to two distinct state properties in data[1] and data[2].
                            for &prop in &[data[1], data[2]] {
                                if prop == AtomEnum::NONE.into() {
                                    continue;
                                }
                                let surface = surface.clone();
                                if prop == atoms._NET_WM_STATE_FULLSCREEN {
                                    match data[0] {
                                        0 => state.unfullscreen_request(xwm_id, surface),
                                        1 => state.fullscreen_request(xwm_id, surface),
                                        2 => {
                                            if surface.is_fullscreen() {
                                                state.unfullscreen_request(xwm_id, surface)
                                            } else {
                                                state.fullscreen_request(xwm_id, surface)
                                            }
                                        }
                                        _ => {}
                                    }
                                } else if prop == atoms._NET_WM_STATE_MODAL {
                                    match data[0] {
                                        0 => state.unmodal_request(xwm_id, surface),
                                        1 => state.modal_request(xwm_id, surface),
                                        2 => {
                                            if surface.is_modal() {
                                                state.unmodal_request(xwm_id, surface)
                                            } else {
                                                state.modal_request(xwm_id, surface)
                                            }
                                        }
                                        _ => {}
                                    }
                                } else if prop == atoms._NET_WM_STATE_ABOVE {
                                    match data[0] {
                                        0 => state.unabove_request(xwm_id, surface),
                                        1 => state.above_request(xwm_id, surface),
                                        2 => {
                                            if surface.is_above() {
                                                state.unabove_request(xwm_id, surface)
                                            } else {
                                                state.above_request(xwm_id, surface)
                                            }
                                        }
                                        _ => {}
                                    }
                                } else if prop == atoms._NET_WM_STATE_BELOW {
                                    match data[0] {
                                        0 => state.unbelow_request(xwm_id, surface),
                                        1 => state.below_request(xwm_id, surface),
                                        2 => {
                                            if surface.is_below() {
                                                state.unbelow_request(xwm_id, surface)
                                            } else {
                                                state.below_request(xwm_id, surface)
                                            }
                                        }
                                        _ => {}
                                    }
                                } else if prop == atoms._NET_WM_STATE_STICKY {
                                    match data[0] {
                                        0 => state.unstick_request(xwm_id, surface),
                                        1 => state.stick_request(xwm_id, surface),
                                        2 => {
                                            if surface.is_sticky() {
                                                state.unstick_request(xwm_id, surface)
                                            } else {
                                                state.stick_request(xwm_id, surface)
                                            }
                                        }
                                        _ => {}
                                    }
                                } else if prop == atoms._NET_WM_STATE_SHADED {
                                    match data[0] {
                                        0 => state.unshade_request(xwm_id, surface),
                                        1 => state.shade_request(xwm_id, surface),
                                        2 => {
                                            if surface.is_shaded() {
                                                state.unshade_request(xwm_id, surface)
                                            } else {
                                                state.shade_request(xwm_id, surface)
                                            }
                                        }
                                        _ => {}
                                    }
                                } else if prop == atoms._NET_WM_STATE_DEMANDS_ATTENTION {
                                    match data[0] {
                                        0 => state.undemands_attention_request(xwm_id, surface),
                                        1 => state.demands_attention_request(xwm_id, surface),
                                        2 => {
                                            if surface.demands_attention() {
                                                state.undemands_attention_request(xwm_id, surface)
                                            } else {
                                                state.demands_attention_request(xwm_id, surface)
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                }
                x if x == xwm.atoms._NET_WM_MOVERESIZE => {
                    if let Some(surface) = xwm.windows.iter().find(|x| x.window_id() == msg.window).cloned() {
                        drop(_guard);
                        let data = msg.data.as_data32();
                        match data[2] {
                            x @ 0..=7 => {
                                let resize_edge = match x {
                                    0 => ResizeEdge::TopLeft,
                                    1 => ResizeEdge::Top,
                                    2 => ResizeEdge::TopRight,
                                    3 => ResizeEdge::Right,
                                    4 => ResizeEdge::BottomRight,
                                    5 => ResizeEdge::Bottom,
                                    6 => ResizeEdge::BottomLeft,
                                    7 => ResizeEdge::Left,
                                    _ => unreachable!(),
                                };
                                state.resize_request(xwm_id, surface, data[3], resize_edge);
                            }
                            8 => state.move_request(xwm_id, surface, data[3]),
                            11 => state.cancel_move_resize_request(xwm_id, surface),
                            _ => {} // ignore keyboard moves/resizes for now
                        }
                    }
                }
                x if x == xwm.atoms._NET_MOVERESIZE_WINDOW => {
                    if let Some(surface) = xwm.windows.iter().find(|x| x.window_id() == msg.window).cloned() {
                        let data = msg.data.as_data32();
                        let flags = data[0];
                        let scale = xwm.client_scale.load(Ordering::Acquire);
                        let width = ((flags & (1 << 10)) != 0 && data[3] > 0)
                            .then(|| ((data[3] as f64) / scale).round().max(1.0) as u32);
                        let height = ((flags & (1 << 11)) != 0 && data[4] > 0)
                            .then(|| ((data[4] as f64) / scale).round().max(1.0) as u32);
                        if width.is_some() || height.is_some() {
                            drop(_guard);
                            state.configure_request(xwm_id, surface, None, None, width, height, None);
                        }
                    }
                }
                x if x == xwm.atoms._NET_ACTIVE_WINDOW => {
                    let data = msg.data.as_data32();
                    let timestamp = data[1];
                    let currently_active_window =
                        xwm.windows.iter().find(|x| x.window_id() == data[2]).cloned();
                    if let Some(surface) = xwm.windows.iter().find(|x| x.window_id() == msg.window).cloned() {
                        drop(_guard);
                        state.active_window_request(xwm_id, surface, timestamp, currently_active_window);
                    }
                }
                x if x == xwm.atoms.WM_PROTOCOLS => {
                    let data = msg.data.as_data32();

                    match data[0] {
                        x if x == xwm.atoms._NET_WM_PING => {
                            let timestamp = data[1];
                            // Some older clients will not faithfully copy the data back to us, and
                            // will only set the timestamp, so `data[2]` may be zero or unreliable.
                            let window_id = data[2];

                            let surface = (window_id != x11rb::NONE)
                                .then(|| xwm.windows.iter().find(|x| x.window_id() == window_id))
                                .flatten()
                                .filter(|surface| {
                                    surface.state.lock().unwrap().pending_ping_timestamp == Some(timestamp)
                                })
                                .or_else(|| {
                                    xwm.windows.iter().find(|x| {
                                        x.state.lock().unwrap().pending_ping_timestamp == Some(timestamp)
                                    })
                                })
                                .cloned();

                            if let Some(surface) = surface {
                                surface.state.lock().unwrap().pending_ping_timestamp = None;
                                drop(_guard);
                                state.ping_acked(xwm_id, surface.clone(), timestamp);
                            }
                        }

                        _ => {
                            if tracing::enabled!(tracing::Level::DEBUG) {
                                let name = conn
                                    .get_atom_name(data[0])?
                                    .reply_unchecked()?
                                    .map(|r| String::from_utf8_lossy(&r.name).into_owned());
                                debug!("Unhandled WM_PROTOCOLS client msg of type {:?}", name);
                            }
                        }
                    }
                }
                x if x == xwm.atoms._NET_SHOWING_DESKTOP => {
                    let data = msg.data.as_data32();
                    let show_desktop = data[0];
                    if show_desktop == 1 && !xwm.is_showing_desktop {
                        drop(_guard);
                        state.show_desktop_request(xwm_id);
                    } else if show_desktop == 0 && xwm.is_showing_desktop {
                        drop(_guard);
                        state.unshow_desktop_request(xwm_id);
                    }
                }
                // Dnd events incoming
                x if x == xwm.atoms.XdndStatus => {
                    if xwm
                        .dnd
                        .handle_status(msg.data, &xwm.atoms, xwm.client_scale.clone())
                    {
                        xwm.arm_offer_expiry();
                    }
                }
                x if x == xwm.atoms.XdndFinished => {
                    xwm.dnd.handle_finished(msg.data);
                    if !xwm.dnd.has_active_offer()
                        && let Some(tok) = xwm.offer_expiry_timer_token.take()
                    {
                        loop_handle.remove(tok);
                    }
                }
                // Dnd events incoming
                x if x == xwm.atoms.XdndEnter => {
                    xwm.dnd.handle_enter(msg.window, msg.data)?;
                    // Re-poke any active DnDGrab whose Wayland `enter` was delayed
                    // while waiting for XdndEnter to populate MIME types.
                    drop(_guard);
                    let seats = state.seat_state().seats.clone();
                    for seat in seats {
                        if let Some(pointer) = seat.get_pointer()
                            && pointer.is_grabbed()
                        {
                            pointer.frame(state);
                        }
                    }
                }
                x if x == xwm.atoms.XdndPosition => {
                    xwm.dnd.handle_position(msg.window, msg.data)?;
                }
                x if x == xwm.atoms.XdndLeave => {
                    if let Some(grab) = xwm.dnd.handle_leave(msg.window, msg.data)? {
                        drop(_guard);
                        dnd::cancel_active_drag_grab(state, grab);
                    }
                }
                x if x == xwm.atoms.XdndDrop => {
                    xwm.dnd.handle_drop(msg.window, msg.data)?;
                }
                x => {
                    if tracing::enabled!(tracing::Level::DEBUG) {
                        let name = conn
                            .get_atom_name(x)?
                            .reply_unchecked()?
                            .map(|r| String::from_utf8_lossy(&r.name).into_owned());
                        debug!("Unhandled client msg of type {:?}", name);
                    }
                }
            }
        }
        Event::RandrNotify(n) => {
            if n.sub_code == Notify::OUTPUT_CHANGE {
                let current_primary = xwm
                    .conn
                    .randr_get_output_primary(xwm.screen.root)?
                    .reply()?
                    .output;
                if current_primary != xwm.randr_primary {
                    xwm.randr_primary = current_primary;
                    match xwm.get_randr_output_name(current_primary) {
                        Ok(primary_name) => {
                            drop(_guard);
                            state.randr_primary_output_change(xwm_id, primary_name);
                        }
                        Err(err) => {
                            warn!(?err, "Failed to query RandR primary output name");
                        }
                    }
                }
            }
        }
        Event::RandrScreenChangeNotify(n) => {
            xwm.screen.width_in_pixels = n.width;
            xwm.screen.height_in_pixels = n.height;
            xwm.screen.width_in_millimeters = n.mwidth;
            xwm.screen.height_in_millimeters = n.mheight;

            xwm.dnd.update_screen(&xwm.screen)?;
        }
        Event::SyncAlarmNotify(n) => {
            if let Some(surface) = xwm
                .windows
                .iter()
                .find(|x| {
                    let state = x.state.lock().unwrap();
                    state.sync_alarm == Some(n.alarm) || state.sync_timeout_alarm == Some(n.alarm)
                })
                .cloned()
            {
                let is_sync_ack = surface.state.lock().unwrap().sync_alarm == Some(n.alarm);

                if is_sync_ack {
                    if surface.handle_sync_alarm(n.counter_value) {
                        drop(_guard);
                        state.sync_request_acked(xwm_id, surface);
                    }
                } else {
                    surface.handle_sync_timeout();
                    drop(_guard);
                    state.sync_request_timeout(xwm_id, surface);
                }
            }
        }
        Event::Error(err) => {
            info!(?err, "Got X11 Error");
        }
        _ => {}
    }
    conn.flush()?;
    Ok(())
}

fn send_configure_notify(
    conn: &RustConnection,
    win: &X11Window,
    geometry: Rectangle<i32, Client>,
    override_redirect: bool,
) -> Result<(), ConnectionError> {
    conn.send_event(
        false,
        *win,
        EventMask::STRUCTURE_NOTIFY,
        ConfigureNotifyEvent {
            response_type: CONFIGURE_NOTIFY_EVENT,
            sequence: 0,
            event: *win,
            window: *win,
            above_sibling: x11rb::NONE,
            x: geometry.loc.x as i16,
            y: geometry.loc.y as i16,
            width: geometry.size.w as u16,
            height: geometry.size.h as u16,
            border_width: 0,
            override_redirect,
        },
    )?;
    conn.flush()?;
    Ok(())
}

/// Resolves an X11 `TARGETS` or `XdndTypeList` atom list into deduplicated
/// Wayland MIME types + preferred-atom mapping in a single pipelined X11
/// round-trip, capping unique atoms at `MAX_TARGETS_ATOMS` and falling back
/// from legacy `STRING` to `text/plain;charset=utf-8` when no UTF-8 target is
/// advertised.
pub(super) fn resolve_offered_mime_types(
    raw_atoms: &[u32],
    conn: &impl ConnectionExt,
    atoms: &Atoms,
) -> Result<(Vec<String>, HashMap<String, u32>), ConnectionError> {
    let string_atom: u32 = AtomEnum::STRING.into();
    let mut unique_atoms = Vec::new();
    let mut seen_atoms = std::collections::HashSet::new();
    let mut saw_string = false;

    for &atom in raw_atoms {
        if atom == 0
            || atom == atoms.TARGETS
            || atom == atoms.TIMESTAMP
            || atom == atoms.MULTIPLE
            || atom == atoms.DELETE
            || atom == atoms.SAVE_TARGETS
        {
            continue;
        }
        if atom == string_atom {
            saw_string = true;
            continue;
        }
        if seen_atoms.insert(atom) {
            if unique_atoms.len() >= MAX_TARGETS_ATOMS {
                break;
            }
            unique_atoms.push(atom);
        }
    }

    // Pipeline all unknown `GetAtomName` queries into a single round-trip.
    let mut cookies = Vec::new();
    for &atom in &unique_atoms {
        if atom != atoms.TEXT && atom != atoms.UTF8_STRING && atom != atoms.TEXT_PLAIN_UTF8 {
            cookies.push((atom, conn.get_atom_name(atom)?));
        }
    }
    let mut resolved = HashMap::with_capacity(cookies.len());
    for (atom, cookie) in cookies {
        if let Some(name) = cookie
            .reply_unchecked()?
            .and_then(|reply| String::from_utf8(reply.name).ok())
        {
            resolved.insert(atom, name);
        }
    }

    let mut mime_types = Vec::new();
    let mut offered_atoms = HashMap::new();
    for atom in unique_atoms {
        let mime = if atom == atoms.TEXT {
            "text/plain".to_string()
        } else if atom == atoms.UTF8_STRING || atom == atoms.TEXT_PLAIN_UTF8 {
            "text/plain;charset=utf-8".to_string()
        } else if let Some(name) = resolved.remove(&atom) {
            name
        } else {
            continue;
        };
        if matches!(
            mime.as_str(),
            "TARGETS" | "TIMESTAMP" | "MULTIPLE" | "DELETE" | "SAVE_TARGETS"
        ) {
            continue;
        }
        if !offered_atoms.contains_key(&mime) {
            offered_atoms.insert(mime.clone(), atom);
            mime_types.push(mime);
        }
    }

    // Legacy ICCCM X11 owners (xterm, Motif, Tcl/Tk) often advertise only `STRING`.
    if saw_string && !offered_atoms.contains_key("text/plain;charset=utf-8") {
        offered_atoms.insert("text/plain;charset=utf-8".to_string(), string_atom);
        mime_types.push("text/plain;charset=utf-8".to_string());
    }

    Ok((mime_types, offered_atoms))
}

fn mime_from_atom(
    atom: u32,
    conn: &impl ConnectionExt,
    atoms: &Atoms,
) -> Result<Option<String>, ConnectionError> {
    Ok(match atom {
        x if x == atoms.TEXT => Some("text/plain".to_string()),
        x if x == atoms.UTF8_STRING || x == atoms.TEXT_PLAIN_UTF8 => {
            Some("text/plain;charset=utf-8".to_string())
        }
        x => conn
            .get_atom_name(x)?
            .reply_unchecked()?
            .and_then(|reply| String::from_utf8(reply.name).ok()),
    })
}

fn atom_from_mime(
    mime: &(impl AsRef<str> + ?Sized),
    conn: &impl ConnectionExt,
    atoms: &Atoms,
) -> Result<Option<u32>, ConnectionError> {
    Ok(match mime.as_ref() {
        "text/plain" => Some(atoms.TEXT),
        "text/plain;charset=utf-8" => Some(atoms.UTF8_STRING),
        mime => conn
            .intern_atom(false, mime.as_bytes())?
            .reply_unchecked()?
            .map(|reply| reply.atom),
    })
}
