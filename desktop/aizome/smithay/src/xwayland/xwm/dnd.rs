use std::{
    any::Any,
    cmp,
    collections::HashMap,
    fmt,
    os::fd::OwnedFd,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use calloop::{LoopHandle, ping};
use portable_atomic::AtomicF64;
use rustix::fs::OFlags;
use smallvec::SmallVec;
use tracing::{debug, trace, warn};
#[cfg(feature = "wayland_frontend")]
use wayland_server::DisplayHandle;
use x11rb::{
    CURRENT_TIME,
    connection::Connection as _,
    errors::{ConnectionError, ReplyOrIdError},
    protocol::{
        xfixes::SelectionNotifyEvent,
        xproto::{
            Atom, AtomEnum, ClientMessageData, ClientMessageEvent, ConfigureWindowAux, ConnectionExt,
            CreateWindowAux, EventMask, PropMode, Screen, StackMode, Window as X11Window, WindowClass,
        },
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

use crate::{
    backend::input::InputTime,
    input::{
        Seat, SeatHandler,
        dnd::{DnDGrab, DndAction, DndFocus, DndGrabHandler, OfferData, Source, SourceMetadata},
        pointer::Focus,
    },
    utils::{IsAlive, Logical, Point, SERIAL_COUNTER, Serial},
    xwayland::{
        X11Surface, XwmHandler,
        xwm::{
            Atoms, OwnedX11Window, XwmId, atom_from_mime, resolve_offered_mime_types,
            selection::{PendingTransfer, XWmSelection},
        },
    },
};

// TODO: We should have a central source for this
const BTN_LEFT: u32 = 0x110;
const DND_VERSION: u32 = 5;
const MIN_DND_VERSION: u32 = 2;
const MAX_CHILD_TRAVERSAL_DEPTH: usize = 32;
/// Maximum time to wait for `XdndFinished` (or pending `XdndStatus` after an
/// early drop) from an X11 drop target before expiring a stale `WaylandOffer`
/// so it cannot permanently lock out X11 drags.
pub(super) const OFFER_FINISH_TIMEOUT: Duration = Duration::from_secs(5);

/// Typestate machines and branded XDND protocol primitives.
///
/// Attempting to send an XDND message to a raw `X11Window` without going through
/// a validated [`TargetEndpoint`] (carrying `XdndProxy` resolution), or attempting
/// to transition a closed offer, does not compile:
///
/// ```compile_fail,E0599
/// use smithay::xwayland::xwm::dnd_machine::offer::Closed;
/// fn illegal(c: Closed<'_>) {
///     let _ = c.on_drop();
/// }
/// ```
#[allow(missing_docs)]
pub mod dnd_machine {
    #![deny(clippy::wildcard_enum_match_arm)]

    use x11rb::protocol::xproto::Window as X11Window;

    /// Branded XDND target: bundles the `XdndAware` target window (which may be a
    /// nested child window such as a VST3 plugin editor) with the verified
    /// destination window (`proxy.unwrap_or(target)`) and negotiated protocol version.
    ///
    /// Keeping fields private forces all XDND wire senders to route through
    /// `destination()` (honoring `XdndProxy`) while placing `target()` in the
    /// `ClientMessageEvent.window` field.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TargetEndpoint {
        target: X11Window,
        destination: X11Window,
        version: u32,
    }

    impl TargetEndpoint {
        pub(super) fn new(target: X11Window, proxy: Option<X11Window>, version: u32) -> Self {
            Self {
                target,
                destination: proxy.unwrap_or(target),
                version,
            }
        }

        #[inline]
        pub fn target(&self) -> X11Window {
            self.target
        }

        #[inline]
        pub fn destination(&self) -> X11Window {
            self.destination
        }

        #[inline]
        pub fn version(&self) -> u32 {
            self.version
        }

        #[inline]
        pub fn matches_window(&self, window: X11Window) -> bool {
            self.target == window || self.destination == window
        }
    }

    /// Pack signed 16-bit X11 root `(x, y)` coordinates into `XdndPosition` `data[2]`
    /// without negative `y` sign-extending into the upper 16 bits (`x`).
    #[inline]
    pub fn pack_xdnd_xy(x: i32, y: i32) -> u32 {
        let x16 = x.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16 as u32;
        let y16 = y.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16 as u32;
        (x16 << 16) | y16
    }

    /// Typestate for Wayland → X11 XDND offer lifecycle.
    pub mod offer {
        #![deny(clippy::wildcard_enum_match_arm)]

        #[derive(Debug, Default)]
        pub struct OfferCtx {
            pub client_accepts: bool,
            /// Whether the current target endpoint has sent at least one `XdndStatus`.
            pub received_status: bool,
        }

        aizome_typestate::machine! {
            #[derive(Debug)]
            pub struct OfferPhase over OfferCtx {
                #[derive(Debug, Clone, Copy, PartialEq, Eq)]
                stored(Copy) OfferPhaseState;
                typed OfferPhaseAny;
                states {
                    /// Ready to send the next `XdndPosition` immediately.
                    HoverIdle,
                    /// An `XdndPosition` is in flight; further motion is cached until `XdndStatus`.
                    HoverAwaitingStatus,
                    /// User released mouse while `XdndPosition` was still in flight; waiting for
                    /// the final `XdndStatus` to decide `XdndDrop` vs `XdndLeave`.
                    DroppingAwaitingStatus,
                    /// `XdndDrop` has been sent; waiting for `XdndFinished`.
                    DroppedAwaitingFinish,
                    /// Terminal state (left, rejected, finished, or target destroyed).
                    Closed,
                }
                branches {
                    MotionOutcome = HoverIdle | HoverAwaitingStatus | DroppingAwaitingStatus | DroppedAwaitingFinish | Closed;
                    StatusOutcome = HoverIdle | HoverAwaitingStatus | DroppedAwaitingFinish | Closed;
                    DropOutcome = DroppingAwaitingStatus | DroppedAwaitingFinish | Closed;
                }
                with_typed(pub);
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum DropAction {
            WaitForStatus,
            SendDrop,
            SendLeaveAndClose,
            NoOp,
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum StatusAction {
            Idle,
            SendQueuedPosition,
            SendDrop,
            SendLeaveAndClose,
        }

        impl<'s> HoverIdle<'s> {
            pub fn on_motion(self) -> HoverAwaitingStatus<'s> {
                HoverAwaitingStatus::enter(self.ctx, ())
            }

            pub fn on_drop(self) -> (DropOutcome<'s>, DropAction) {
                if self.ctx.client_accepts {
                    (
                        DropOutcome::DroppedAwaitingFinish(DroppedAwaitingFinish::enter(self.ctx, ())),
                        DropAction::SendDrop,
                    )
                } else {
                    (
                        DropOutcome::Closed(Closed::enter(self.ctx, ())),
                        DropAction::SendLeaveAndClose,
                    )
                }
            }

            pub fn on_leave(self) -> Closed<'s> {
                Closed::enter(self.ctx, ())
            }

            pub fn on_unsolicited_status(self, accepted: bool) -> Self {
                self.ctx.received_status = true;
                self.ctx.client_accepts = accepted;
                self
            }
        }

        impl<'s> HoverAwaitingStatus<'s> {
            pub fn on_status(
                self,
                accepted: bool,
                has_queued_pos: bool,
            ) -> (StatusOutcome<'s>, StatusAction) {
                self.ctx.received_status = true;
                self.ctx.client_accepts = accepted;
                if has_queued_pos {
                    (
                        StatusOutcome::HoverAwaitingStatus(self),
                        StatusAction::SendQueuedPosition,
                    )
                } else {
                    (
                        StatusOutcome::HoverIdle(HoverIdle::enter(self.ctx, ())),
                        StatusAction::Idle,
                    )
                }
            }

            pub fn on_drop(self) -> (DropOutcome<'s>, DropAction) {
                if self.ctx.client_accepts || !self.ctx.received_status {
                    (
                        DropOutcome::DroppingAwaitingStatus(DroppingAwaitingStatus::enter(self.ctx, ())),
                        DropAction::WaitForStatus,
                    )
                } else {
                    (
                        DropOutcome::Closed(Closed::enter(self.ctx, ())),
                        DropAction::SendLeaveAndClose,
                    )
                }
            }

            pub fn on_leave(self) -> Closed<'s> {
                Closed::enter(self.ctx, ())
            }
        }

        impl OfferPhase {
            /// Transition back to `HoverIdle` with `client_accepts = false` when
            /// retargeting onto a different nested `XdndAware` child window.
            ///
            /// Only valid while hovering (`HoverIdle | HoverAwaitingStatus`);
            /// never resurrects a dropped or closed offer.
            pub fn retarget(&mut self) -> bool {
                self.with_typed(|st| match st {
                    OfferPhaseAny::HoverIdle(s) => {
                        s.ctx.client_accepts = false;
                        s.ctx.received_status = false;
                        (HoverIdle::enter(s.ctx, ()).into(), true)
                    }
                    OfferPhaseAny::HoverAwaitingStatus(s) => {
                        s.ctx.client_accepts = false;
                        s.ctx.received_status = false;
                        (HoverIdle::enter(s.ctx, ()).into(), true)
                    }
                    OfferPhaseAny::DroppingAwaitingStatus(s) => (s.into(), false),
                    OfferPhaseAny::DroppedAwaitingFinish(s) => (s.into(), false),
                    OfferPhaseAny::Closed(s) => (s.into(), false),
                })
            }

            /// Force-close an active offer (e.g. if `XdndEnter` fails on retarget).
            pub fn force_close(&mut self) {
                self.with_typed(|st| match st {
                    OfferPhaseAny::HoverIdle(s) => {
                        s.ctx.client_accepts = false;
                        s.ctx.received_status = false;
                        (Closed::enter(s.ctx, ()).into(), ())
                    }
                    OfferPhaseAny::HoverAwaitingStatus(s) => {
                        s.ctx.client_accepts = false;
                        s.ctx.received_status = false;
                        (Closed::enter(s.ctx, ()).into(), ())
                    }
                    OfferPhaseAny::DroppingAwaitingStatus(s) => {
                        s.ctx.client_accepts = false;
                        s.ctx.received_status = false;
                        (Closed::enter(s.ctx, ()).into(), ())
                    }
                    OfferPhaseAny::DroppedAwaitingFinish(s) => {
                        s.ctx.client_accepts = false;
                        s.ctx.received_status = false;
                        (Closed::enter(s.ctx, ()).into(), ())
                    }
                    OfferPhaseAny::Closed(s) => (s.into(), ()),
                });
            }
        }

        impl<'s> DroppingAwaitingStatus<'s> {
            pub fn on_status(self, accepted: bool) -> (StatusOutcome<'s>, StatusAction) {
                self.ctx.received_status = true;
                self.ctx.client_accepts = accepted;
                if accepted {
                    (
                        StatusOutcome::DroppedAwaitingFinish(DroppedAwaitingFinish::enter(self.ctx, ())),
                        StatusAction::SendDrop,
                    )
                } else {
                    (
                        StatusOutcome::Closed(Closed::enter(self.ctx, ())),
                        StatusAction::SendLeaveAndClose,
                    )
                }
            }
        }

        impl<'s> DroppedAwaitingFinish<'s> {
            pub fn on_finished(self) -> Closed<'s> {
                Closed::enter(self.ctx, ())
            }
        }
    }

    /// Joint X11 + Wayland lifecycle for an X11-originated drag (X11 → Wayland / X11 → X11).
    ///
    /// Replaces the two independent `(X11State, WlState)` enums and fixes both the
    /// `IsAlive` tautology and the drop-ordering race where Wayland finishes before `XdndDrop`.
    pub mod drag {
        #![deny(clippy::wildcard_enum_match_arm)]

        #[derive(Debug, Default)]
        pub struct DragCtx;

        aizome_typestate::machine! {
            #[derive(Debug)]
            pub struct DragPhase over DragCtx {
                #[derive(Debug, Clone, Copy, PartialEq, Eq)]
                stored(Copy) DragPhaseState;
                typed DragPhaseAny;
                states {
                    /// Drag is active on both sides.
                    Active,
                    /// X11 sent `XdndDrop`; waiting for Wayland `finished()` or `cancel()`.
                    X11DroppedWaitingWl,
                    /// Wayland target already finished reading & called `wl_data_offer.finish()`
                    /// before `XdndDrop` arrived from X11; next `XdndDrop` replies `XdndFinished(accepted=1)`.
                    WlFinishedWaitingX11Drop,
                    /// Drag cancelled on Wayland before `XdndDrop`; next `XdndDrop` replies `XdndFinished(accepted=0)`.
                    WlCancelledWaitingX11Drop,
                    /// Terminal finished/cancelled state.
                    Finished,
                }
                branches {
                    EventOutcome = Active | X11DroppedWaitingWl | WlFinishedWaitingX11Drop | WlCancelledWaitingX11Drop | Finished;
                }
                with_typed(pub);
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum XdndFinishedReply {
            None,
            Accepted,
            Rejected,
        }

        impl DragPhase {
            pub fn is_alive(&self) -> bool {
                matches!(
                    self.stored(),
                    DragPhaseState::Active(()) | DragPhaseState::X11DroppedWaitingWl(())
                )
            }

            pub fn on_x11_drop(&mut self) -> XdndFinishedReply {
                self.with_typed(|st| match st {
                    DragPhaseAny::Active(s) => (
                        X11DroppedWaitingWl::enter(s.ctx, ()).into(),
                        XdndFinishedReply::None,
                    ),
                    DragPhaseAny::WlFinishedWaitingX11Drop(s) => (
                        Finished::enter(s.ctx, ()).into(),
                        XdndFinishedReply::Accepted,
                    ),
                    DragPhaseAny::WlCancelledWaitingX11Drop(s) => (
                        Finished::enter(s.ctx, ()).into(),
                        XdndFinishedReply::Rejected,
                    ),
                    DragPhaseAny::X11DroppedWaitingWl(s) => (s.into(), XdndFinishedReply::None),
                    DragPhaseAny::Finished(s) => (s.into(), XdndFinishedReply::Rejected),
                })
            }

            pub fn on_wl_finished(&mut self) -> XdndFinishedReply {
                self.with_typed(|st| match st {
                    DragPhaseAny::Active(s) => (
                        WlFinishedWaitingX11Drop::enter(s.ctx, ()).into(),
                        XdndFinishedReply::None,
                    ),
                    DragPhaseAny::X11DroppedWaitingWl(s) => (
                        Finished::enter(s.ctx, ()).into(),
                        XdndFinishedReply::Accepted,
                    ),
                    DragPhaseAny::WlFinishedWaitingX11Drop(s) => (s.into(), XdndFinishedReply::None),
                    DragPhaseAny::WlCancelledWaitingX11Drop(s) => (s.into(), XdndFinishedReply::None),
                    DragPhaseAny::Finished(s) => (s.into(), XdndFinishedReply::None),
                })
            }

            pub fn on_wl_cancelled(&mut self) -> XdndFinishedReply {
                self.with_typed(|st| match st {
                    DragPhaseAny::Active(s) => (
                        WlCancelledWaitingX11Drop::enter(s.ctx, ()).into(),
                        XdndFinishedReply::None,
                    ),
                    DragPhaseAny::X11DroppedWaitingWl(s) => (
                        Finished::enter(s.ctx, ()).into(),
                        XdndFinishedReply::Rejected,
                    ),
                    DragPhaseAny::WlFinishedWaitingX11Drop(s) => (s.into(), XdndFinishedReply::None),
                    DragPhaseAny::WlCancelledWaitingX11Drop(s) => (s.into(), XdndFinishedReply::None),
                    DragPhaseAny::Finished(s) => (s.into(), XdndFinishedReply::None),
                })
            }

            pub fn mark_finished(&mut self) {
                self.with_typed(|st| match st {
                    DragPhaseAny::Active(s) => (Finished::enter(s.ctx, ()).into(), ()),
                    DragPhaseAny::X11DroppedWaitingWl(s) => (Finished::enter(s.ctx, ()).into(), ()),
                    DragPhaseAny::WlFinishedWaitingX11Drop(s) => (Finished::enter(s.ctx, ()).into(), ()),
                    DragPhaseAny::WlCancelledWaitingX11Drop(s) => (Finished::enter(s.ctx, ()).into(), ()),
                    DragPhaseAny::Finished(s) => (s.into(), ()),
                });
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::drag::*;
        use super::offer::*;
        use super::*;

        #[test]
        fn pack_xdnd_xy_handles_negative_coordinates() {
            let packed = pack_xdnd_xy(100, -50);
            assert_eq!((packed >> 16) as u16 as i16, 100);
            assert_eq!((packed & 0xffff) as u16 as i16, -50);

            let packed2 = pack_xdnd_xy(-12, -34);
            assert_eq!((packed2 >> 16) as u16 as i16, -12);
            assert_eq!((packed2 & 0xffff) as u16 as i16, -34);
        }

        #[test]
        fn wl_finished_before_x11_drop_replies_accepted_not_rejected() {
            let mut phase = DragPhase::new(DragCtx);
            assert!(phase.is_alive());
            assert_eq!(phase.on_wl_finished(), XdndFinishedReply::None);
            assert_eq!(phase.on_x11_drop(), XdndFinishedReply::Accepted);
            assert!(!phase.is_alive());
        }

        #[test]
        fn x11_drop_before_wl_finished_replies_accepted_then_not_alive() {
            let mut phase = DragPhase::new(DragCtx);
            assert_eq!(phase.on_x11_drop(), XdndFinishedReply::None);
            assert!(phase.is_alive());
            assert_eq!(phase.on_wl_finished(), XdndFinishedReply::Accepted);
            assert!(!phase.is_alive());
        }

        #[test]
        fn unaccepted_offer_drop_sends_leave_and_closes() {
            let mut offer = OfferPhase::new(OfferCtx {
                client_accepts: false,
                received_status: true,
            });
            let action = offer.with_typed(|st| match st {
                OfferPhaseAny::HoverIdle(s) => {
                    let (n, a) = s.on_drop();
                    (n.into(), a)
                }
                OfferPhaseAny::HoverAwaitingStatus(s) => (s.into(), DropAction::NoOp),
                OfferPhaseAny::DroppingAwaitingStatus(s) => (s.into(), DropAction::NoOp),
                OfferPhaseAny::DroppedAwaitingFinish(s) => (s.into(), DropAction::NoOp),
                OfferPhaseAny::Closed(s) => (s.into(), DropAction::NoOp),
            });
            assert_eq!(action, DropAction::SendLeaveAndClose);
            assert_eq!(*offer.stored(), OfferPhaseState::Closed(()));
        }

        #[test]
        fn drop_while_awaiting_status_defers_when_previously_accepted() {
            let mut offer = OfferPhase::new(OfferCtx {
                client_accepts: true,
                received_status: true,
            });
            offer.with_typed(|st| match st {
                OfferPhaseAny::HoverIdle(s) => (s.on_motion().into(), ()),
                other => (other, ()),
            });
            let drop_action = offer.with_typed(|st| match st {
                OfferPhaseAny::HoverAwaitingStatus(s) => {
                    let (n, a) = s.on_drop();
                    (n.into(), a)
                }
                other => (other, DropAction::NoOp),
            });
            assert_eq!(drop_action, DropAction::WaitForStatus);
            let status_action = offer.with_typed(|st| match st {
                OfferPhaseAny::DroppingAwaitingStatus(s) => {
                    let (n, a) = s.on_status(true);
                    (n.into(), a)
                }
                other => (other, StatusAction::Idle),
            });
            assert_eq!(status_action, StatusAction::SendDrop);
            assert_eq!(*offer.stored(), OfferPhaseState::DroppedAwaitingFinish(()));
        }

        #[test]
        fn early_drop_before_first_status_waits_then_drops_or_cancels() {
            // Accept path: release before first XdndStatus -> DroppingAwaitingStatus -> SendDrop.
            let mut offer = OfferPhase::new(OfferCtx::default());
            offer.with_typed(|st| match st {
                OfferPhaseAny::HoverIdle(s) => (s.on_motion().into(), ()),
                other => (other, ()),
            });
            let drop_action = offer.with_typed(|st| match st {
                OfferPhaseAny::HoverAwaitingStatus(s) => {
                    let (n, a) = s.on_drop();
                    (n.into(), a)
                }
                other => (other, DropAction::NoOp),
            });
            assert_eq!(drop_action, DropAction::WaitForStatus);
            assert_eq!(*offer.stored(), OfferPhaseState::DroppingAwaitingStatus(()));

            let status_action = offer.with_typed(|st| match st {
                OfferPhaseAny::DroppingAwaitingStatus(s) => {
                    let (n, a) = s.on_status(true);
                    (n.into(), a)
                }
                other => (other, StatusAction::Idle),
            });
            assert_eq!(status_action, StatusAction::SendDrop);
            assert_eq!(*offer.stored(), OfferPhaseState::DroppedAwaitingFinish(()));

            // Reject path: release before first XdndStatus -> XdndStatus(false) -> SendLeaveAndClose.
            let mut offer2 = OfferPhase::new(OfferCtx::default());
            offer2.with_typed(|st| match st {
                OfferPhaseAny::HoverIdle(s) => (s.on_motion().into(), ()),
                other => (other, ()),
            });
            offer2.with_typed(|st| match st {
                OfferPhaseAny::HoverAwaitingStatus(s) => {
                    let (n, _) = s.on_drop();
                    (n.into(), ())
                }
                other => (other, ()),
            });
            let reject_action = offer2.with_typed(|st| match st {
                OfferPhaseAny::DroppingAwaitingStatus(s) => {
                    let (n, a) = s.on_status(false);
                    (n.into(), a)
                }
                other => (other, StatusAction::Idle),
            });
            assert_eq!(reject_action, StatusAction::SendLeaveAndClose);
            assert_eq!(*offer2.stored(), OfferPhaseState::Closed(()));
        }
    }
}

use self::dnd_machine::{
    TargetEndpoint,
    drag::{DragCtx, DragPhase, XdndFinishedReply},
    offer::{DropAction, OfferCtx, OfferPhase, OfferPhaseAny, OfferPhaseState, StatusAction},
    pack_xdnd_xy,
};

#[derive(Debug)]
pub struct XWmDnd {
    pub selection: XWmSelection,
    pub active_offer: Option<XwmActiveOffer>,
    pub active_drag: Option<XwmActiveDrag>,
    pub xdnd_active: Arc<AtomicBool>,
    pub transfer_watchdog_ping: ping::Ping,
}

impl XWmDnd {
    pub fn new(
        conn: &Arc<RustConnection>,
        screen: &Screen,
        atoms: &Atoms,
        transfer_watchdog_ping: ping::Ping,
    ) -> Result<Self, ReplyOrIdError> {
        let selection = XWmSelection::new(conn, screen, atoms, atoms.XdndSelection)?;

        conn.change_property32(
            PropMode::REPLACE,
            *selection.window,
            atoms.XdndAware,
            AtomEnum::ATOM,
            &[DND_VERSION],
        )?;
        conn.flush()?;

        Ok(XWmDnd {
            selection,
            active_offer: None,
            active_drag: None,
            xdnd_active: Arc::new(AtomicBool::new(false)),
            transfer_watchdog_ping,
        })
    }

    pub fn update_screen(&self, screen: &Screen) -> Result<(), ReplyOrIdError> {
        if let Some(active_drag) = self.active_drag.as_ref() {
            let mut drag_state = active_drag.state.lock().unwrap();

            if drag_state.mapped {
                self.selection.conn.configure_window(
                    *active_drag.target,
                    &ConfigureWindowAux::new()
                        .width(screen.width_in_pixels as u32)
                        .height(screen.height_in_pixels as u32),
                )?;
                let _ = self.selection.conn.flush();
            } else {
                drag_state.pending_configure = Some((screen.width_in_pixels, screen.height_in_pixels));
            }
        }

        Ok(())
    }

    pub fn destroy_all<D>(&mut self, loop_handle: &LoopHandle<'_, D>) {
        self.selection.destroy_all(loop_handle);
        self.active_offer = None;
        if let Some(drag) = self.active_drag.take() {
            drag.state.lock().unwrap().phase.mark_finished();
        }
        self.xdnd_active.store(false, Ordering::Release);
    }

    pub fn window_destroyed<D>(&mut self, window: &X11Window, loop_handle: &LoopHandle<'_, D>) -> bool {
        let mut res = self.selection.window_destroyed(window, loop_handle);

        if let Some(active_drag) = self.active_drag.as_ref() {
            if active_drag.owner == *window
                || active_drag
                    .state
                    .lock()
                    .unwrap()
                    .source
                    .as_ref()
                    .is_some_and(|w| w == window)
            {
                if let Some(drag) = self.active_drag.take() {
                    drag.state.lock().unwrap().phase.mark_finished();
                }
                self.xdnd_active.store(false, Ordering::Release);
                res = true;
            }
        }

        // Also clear active_offer if its top-level surface, nested XdndAware child,
        // or proxy window is destroyed so it never permanently wedges future X11 drags.
        if let Some(active_offer) = self.active_offer.as_ref() {
            let matches = {
                let offer_state = active_offer.state.lock().unwrap();
                active_offer.top_level.window_id() == *window
                    || offer_state.endpoint.matches_window(*window)
            };
            if matches {
                if let Some(offer) = self.active_offer.take() {
                    offer.source.cancel();
                }
                res = true;
            }
        }

        res
    }

    pub fn has_window(&self, window: &X11Window) -> bool {
        if let Some(drag) = self.active_drag.as_ref() {
            if drag.target == *window {
                return true;
            }
        }

        self.selection.has_window(window)
    }

    /// Expire a dropped `active_offer` if the X11 target never sent `XdndFinished`
    /// (or never answered `XdndStatus` after an early drop).
    pub(super) fn expire_stale_offer(&mut self) {
        let expired = self.active_offer.as_ref().is_some_and(|offer| {
            let st = offer.state.lock().unwrap();
            matches!(st.phase.stored(), OfferPhaseState::Closed(()))
                || st
                    .dropped_at
                    .is_some_and(|t| t.elapsed() >= OFFER_FINISH_TIMEOUT)
        });
        if expired {
            warn!("Expiring stale XDND offer (X11 target did not send XdndFinished)");
            if let Some(offer) = self.active_offer.take() {
                let endpoint = offer.state.lock().unwrap().endpoint;
                send_xdnd_leave(
                    &self.selection.conn,
                    *self.selection.window,
                    &endpoint,
                    &self.selection.atoms,
                );
                offer.source.cancel();
            }
        }
    }

    pub fn xfixes_selection_notify<D>(
        dh: &DisplayHandle,
        data: &mut D,
        id: XwmId,
        event: SelectionNotifyEvent,
    ) -> Result<(), ReplyOrIdError>
    where
        D: XwmHandler + SeatHandler + DndGrabHandler + 'static,
        <D as SeatHandler>::PointerFocus: DndFocus<D>,
        <D as SeatHandler>::TouchFocus: DndFocus<D>,
    {
        let Some(xwm) = data.try_xwm_state(id) else {
            return Ok(());
        };
        xwm.dnd.expire_stale_offer();
        xwm.dnd.selection.prune_expired_pending();

        let _ = xwm.dnd.selection.owner_state.on_xfixes_notify(
            event.owner,
            *xwm.dnd.selection.window,
            event.timestamp,
        );
        if event.owner == *xwm.dnd.selection.window {
            return Ok(());
        }

        if xwm.dnd.active_offer.is_some() {
            // An X11 client tried to claim XdndSelection while our Wayland→X11 offer is active.
            xwm.conn
                .set_selection_owner(*xwm.dnd.selection.window, xwm.atoms.XdndSelection, CURRENT_TIME)?;
            xwm.conn.flush()?;
            return Ok(());
        }

        if let Some(active_drag) = xwm.dnd.active_drag.as_ref() {
            if active_drag.owner == event.owner && active_drag.state.lock().unwrap().phase.is_alive() {
                warn!("Got another selection notify for an already active grab. Ignoring...");
                return Ok(());
            } else {
                debug!("Dropping stale Xwm drag");
                if let Some(active_drag) = xwm.dnd.active_drag.take() {
                    active_drag.state.lock().unwrap().phase.mark_finished();
                }
                xwm.dnd.xdnd_active.store(false, Ordering::Release);
            }
        }

        if event.owner == x11rb::NONE {
            trace!("XDND selection went away");
            let grab = xwm.dnd.active_drag.take().map(|active_drag| {
                active_drag.state.lock().unwrap().phase.mark_finished();
                active_drag.grab
            });
            xwm.dnd.xdnd_active.store(false, Ordering::Release);
            if let Some(grab) = grab {
                cancel_active_drag_grab(data, grab);
            }
            return Ok(());
        }

        trace!("New XDND selection from {}", event.owner);
        // Only start an X11 drag if the seat currently holds a left-button
        // `ClickGrab` (or non-DnD touch grab) whose focus is an X11 surface of
        // this XWM. This prevents an X11 client from hijacking a Wayland
        // client's `ClickGrab`, popup grab, Wayland `DnDGrab`, or compositor
        // move/resize/tab grab by asserting `XdndSelection`.
        let ptr_grab = data
            .seat_state()
            .seats
            .iter()
            .flat_map(|seat| {
                seat.get_pointer().and_then(|ptr| {
                    ptr.with_grab(|serial, grab| {
                        let start_data = grab.start_data();
                        if grab.is::<crate::input::pointer::ClickGrab<D>>()
                            && start_data.button == BTN_LEFT
                            && start_data
                                .focus
                                .as_ref()
                                .is_some_and(|(f, _)| f.is_x11_surface(id))
                        {
                            Some((seat.clone(), serial, start_data.clone()))
                        } else {
                            None
                        }
                    })
                    .flatten()
                })
            })
            .max_by(|(_, s1, _), (_, s2, _)| s1.partial_cmp(s2).unwrap_or(cmp::Ordering::Equal));

        let touch_grab = data
            .seat_state()
            .seats
            .iter()
            .flat_map(|seat| {
                seat.get_touch().and_then(|touch| {
                    touch
                        .with_grab(|serial, grab| {
                            let start_data = grab.start_data();
                            if grab.is::<crate::input::touch::TouchDownGrab<D>>()
                                && start_data
                                    .focus
                                    .as_ref()
                                    .is_some_and(|(f, _)| f.is_x11_surface(id))
                            {
                                Some((seat.clone(), serial, start_data.clone()))
                            } else {
                                None
                            }
                        })
                        .flatten()
                })
            })
            .max_by(|(_, s1, _), (_, s2, _)| s1.partial_cmp(s2).unwrap_or(cmp::Ordering::Equal));

        if ptr_grab.is_none() && touch_grab.is_none() {
            return Ok(());
        }

        // Create an InputOnly override-redirect drop proxy so it never allocates a
        // backing X11 surface or churns visibility of windows underneath.
        let Some(xwm) = data.try_xwm_state(id) else {
            return Ok(());
        };
        let window = xwm.conn.generate_id()?;
        xwm.conn.create_window(
            0,
            window,
            xwm.screen.root,
            0,
            0,
            xwm.screen.width_in_pixels,
            xwm.screen.height_in_pixels,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new()
                .override_redirect(1)
                .event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        xwm.conn.change_property32(
            PropMode::REPLACE,
            window,
            xwm.atoms.XdndAware,
            AtomEnum::ATOM,
            &[DND_VERSION],
        )?;
        xwm.conn.change_property8(
            PropMode::REPLACE,
            window,
            xwm.atoms.WM_NAME,
            xwm.atoms.UTF8_STRING,
            b"Smithay XDND proxy",
        )?;
        xwm.conn.map_window(window)?;
        xwm.conn
            .configure_window(window, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))?;
        xwm.conn.flush()?;

        let window = OwnedX11Window::new(window, &xwm.conn);

        let state = Arc::new(Mutex::new(XwmSourceState {
            mapped: true,
            phase: DragPhase::new(DragCtx),
            source: None,
            pending_configure: None,
            metadata: SourceMetadata {
                mime_types: vec![],
                dnd_actions: SmallVec::from_elem(DndAction::Copy, 1),
            },
            offered_atoms: HashMap::new(),
            accepted_mime: false,
            active_action: DndAction::None,
            last_timestamp: None,
            deferred_transfer: None,
            version: 0,
        }));
        let source = XwmDndSource {
            xwm: id,
            conn: Arc::downgrade(&xwm.conn),
            root: xwm.screen.root,
            atoms: xwm.atoms,
            target: window.clone(),
            state: state.clone(),
            pending_transfers: xwm.dnd.selection.pending_transfers.clone(),
            transfer_watchdog_ping: xwm.dnd.transfer_watchdog_ping.clone(),
        };

        // Install the DnDGrab and record which seat/serial owns it so XdndLeave
        // or XdndSelection loss can cancel the Wayland grab immediately.
        let active_grab = match (ptr_grab, touch_grab) {
            (Some((seat, s1, start_data)), Some((_, s2, _))) if s1 >= s2 => {
                let Some(pointer) = seat.get_pointer() else {
                    return Ok(());
                };
                let grab = DnDGrab::new_pointer(dh, start_data, source, seat.clone());
                let seat_name = seat.name().to_owned();
                pointer.set_grab(data, grab, s1, Focus::Keep);
                ActiveDragGrab::Pointer { seat_name, serial: s1 }
            }
            (Some((seat, serial, start_data)), None) => {
                let Some(pointer) = seat.get_pointer() else {
                    return Ok(());
                };
                let grab = DnDGrab::new_pointer(dh, start_data, source, seat.clone());
                let seat_name = seat.name().to_owned();
                pointer.set_grab(data, grab, serial, Focus::Keep);
                ActiveDragGrab::Pointer { seat_name, serial }
            }
            (_, Some((seat, serial, start_data))) => {
                let Some(touch) = seat.get_touch() else {
                    return Ok(());
                };
                let grab = DnDGrab::new_touch(dh, start_data, source, seat.clone());
                let seat_name = seat.name().to_owned();
                touch.set_grab(data, grab, serial);
                ActiveDragGrab::Touch { seat_name, serial }
            }
            (None, None) => return Ok(()),
        };
        let Some(xwm) = data.try_xwm_state(id) else {
            return Ok(());
        };
        xwm.dnd.active_drag = Some(XwmActiveDrag {
            target: window,
            owner: event.owner,
            grab: active_grab,
            state,
            pending_transfers: xwm.dnd.selection.pending_transfers.clone(),
        });
        xwm.dnd.xdnd_active.store(true, Ordering::Release);

        Ok(())
    }

    /// Returns `true` when `XdndDrop` was just sent from `DroppingAwaitingStatus`
    /// so the caller can re-arm the stale-offer expiry timer.
    pub fn handle_status(
        &mut self,
        status_msg: ClientMessageData,
        atoms: &Atoms,
        client_scale: Arc<AtomicF64>,
    ) -> bool {
        let mut close_offer = false;
        let mut sent_drop = false;

        if let Some(offer) = self.active_offer.as_ref() {
            let data = status_msg.as_data32();
            let mut offer_state = offer.state.lock().unwrap();

            // Match against the active TargetEndpoint (which may be a nested child window
            // such as a VST3 plugin editor, not only the top-level X11Surface!).
            if offer_state.endpoint.target() == data[0] {
                let accepted = (data[1] & 1) != 0;
                let mut pos_update = false;

                if !matches!(
                    offer_state.phase.stored(),
                    OfferPhaseState::DroppedAwaitingFinish(()) | OfferPhaseState::Closed(())
                ) {
                    let old_action = offer_state.preferred_action;
                    if accepted {
                        let new_action = DndAction::from_x(data[4], atoms);
                        if new_action != DndAction::None && offer_state.supported_actions.contains(&new_action)
                        {
                            offer_state.preferred_action = new_action;
                        } else if offer_state.supported_actions.contains(&DndAction::Copy) {
                            offer_state.preferred_action = DndAction::Copy;
                        } else {
                            offer_state.preferred_action = offer_state
                                .supported_actions
                                .first()
                                .copied()
                                .unwrap_or(DndAction::None);
                        }
                        offer.source.accepted(offer_state.primary_mime.clone());
                        offer.source.choose_action(offer_state.preferred_action);
                    } else {
                        // Keep `preferred_action`: it's what the next `XdndPosition`
                        // requests, and a target that rejected one spot (a VST3 editor's
                        // non-drop area, a GTK widget without a drop site, or a Chromium
                        // non-drop region) must still be asked for Copy when the pointer
                        // reaches a spot that accepts it. GTK/Chromium answer a position
                        // requesting no action with another reject, so clearing it here
                        // locks the drag out for good. `client_accepts` alone gates drops.
                        offer.source.accepted(None);
                        offer.source.choose_action(DndAction::None);
                    }

                    if old_action != offer_state.preferred_action {
                        pos_update = true;
                    }
                }

                let queued_pos = offer_state
                    .pos_cached
                    .take()
                    .or(pos_update.then_some(offer_state.last_pos));
                let has_queued = queued_pos.is_some();

                let action = offer_state.phase.with_typed(|st| match st {
                    OfferPhaseAny::HoverAwaitingStatus(s) => {
                        let (next, act) = s.on_status(accepted, has_queued);
                        (next.into(), act)
                    }
                    OfferPhaseAny::DroppingAwaitingStatus(s) => {
                        let (next, act) = s.on_status(accepted);
                        (next.into(), act)
                    }
                    OfferPhaseAny::HoverIdle(s) => (s.on_unsolicited_status(accepted).into(), StatusAction::Idle),
                    OfferPhaseAny::DroppedAwaitingFinish(s) => (s.into(), StatusAction::Idle),
                    OfferPhaseAny::Closed(s) => (s.into(), StatusAction::Idle),
                });

                let mut endpoint = offer_state.endpoint;
                match action {
                    StatusAction::SendQueuedPosition => {
                        if let Some(pos) = queued_pos {
                            let scale = client_scale.load(Ordering::Acquire);
                            offer_state.last_pos = pos;
                            // Re-check nested XdndAware child windows on queued
                            // motion so fast drags across embedded plugin/child
                            // drop targets still retarget cleanly.
                            let root_loc = (offer.top_level.last_configure().loc + pos.to_i32_round())
                                .to_client_precise_round::<_, i32>(scale);
                            let root = self.selection.conn.setup().roots[0].root;
                            if let Ok(Some(new_endpoint)) = find_xdnd_endpoint(
                                root,
                                offer.top_level.window_id(),
                                root_loc.x,
                                root_loc.y,
                                &mut offer_state.endpoint_cache,
                                &self.selection.conn,
                                atoms,
                            ) && new_endpoint != endpoint
                            {
                                send_xdnd_leave(&self.selection.conn, *self.selection.window, &endpoint, atoms);
                                if send_xdnd_enter(
                                    &self.selection.conn,
                                    *self.selection.window,
                                    &new_endpoint,
                                    &offer_state.mime_atoms,
                                    atoms,
                                )
                                .is_ok()
                                {
                                    endpoint = new_endpoint;
                                    offer_state.endpoint = new_endpoint;
                                    offer_state.phase.retarget();
                                    offer_state.phase.with_typed(|st| match st {
                                        OfferPhaseAny::HoverIdle(s) => (s.on_motion().into(), ()),
                                        other => (other, ()),
                                    });
                                    offer.source.accepted(None);
                                    offer.source.choose_action(DndAction::None);
                                } else {
                                    offer_state.phase.force_close();
                                    offer.source.accepted(None);
                                    offer.source.choose_action(DndAction::None);
                                    close_offer = true;
                                }
                            }
                            if !close_offer {
                                send_xdnd_position(
                                    &self.selection.conn,
                                    *self.selection.window,
                                    &endpoint,
                                    &offer.top_level,
                                    pos,
                                    offer_state.preferred_action,
                                    atoms,
                                    scale,
                                );
                            }
                        }
                    }
                    StatusAction::SendDrop => {
                        offer_state.dropped_at = Some(Instant::now());
                        send_xdnd_drop(&self.selection.conn, *self.selection.window, &endpoint, atoms);
                        sent_drop = true;
                    }
                    StatusAction::SendLeaveAndClose => {
                        send_xdnd_leave(&self.selection.conn, *self.selection.window, &endpoint, atoms);
                        offer.source.cancel();
                        close_offer = true;
                    }
                    StatusAction::Idle => {}
                }
            }
        }

        if close_offer {
            self.active_offer.take();
        }
        sent_drop
    }

    pub fn has_active_offer(&self) -> bool {
        self.active_offer.is_some()
    }

    pub fn handle_finished(&mut self, status_msg: ClientMessageData) {
        let mut finish_offer = false;
        if let Some(offer) = self.active_offer.as_ref() {
            let mut offer_state = offer.state.lock().unwrap();
            let data = status_msg.as_data32();
            trace!("Got XDND finished msg: {:?}", data);

            if data[0] != offer_state.endpoint.target() {
                return;
            }
            if !matches!(
                offer_state.phase.stored(),
                OfferPhaseState::DroppedAwaitingFinish(())
            ) {
                return;
            }
            offer_state.phase.with_typed(|st| match st {
                OfferPhaseAny::DroppedAwaitingFinish(s) => (s.on_finished().into(), ()),
                other => (other, ()),
            });
            offer.source.finished();
            finish_offer = true;
        }
        if finish_offer {
            self.active_offer.take();
        }
    }

    pub fn transfer(&mut self, mime_type: impl AsRef<str>, send_fd: OwnedFd) {
        if let Some(offer) = self.active_offer.as_ref() {
            offer.source.send(mime_type.as_ref(), send_fd);
        }
    }

    pub fn handle_enter(
        &mut self,
        target_window: X11Window,
        enter_msg: ClientMessageData,
    ) -> Result<(), ReplyOrIdError> {
        if let Some(drag) = self.active_drag.as_mut() {
            if target_window != *drag.target {
                return Ok(());
            }
            let mut drag_state = drag.state.lock().unwrap();
            let data = enter_msg.as_data32();

            trace!("Got XDND enter msg: {:?}", data);
            if drag_state.source.is_some_and(|w| w != data[0]) {
                debug!(
                    "Received XdndEnter from unknown source (got: {}, state: {:?}), ignoring..",
                    data[0], drag_state.source
                );
                return Ok(());
            }
            drag_state.source = Some(data[0]);
            let source = data[0];

            // Negotiate version per XDND spec rather than rejecting version > 5.
            let version = (data[1] >> 24).min(DND_VERSION);

            // get types (filtering out control pseudo-targets and preserving the
            // exact X11 atom offered for each Wayland MIME type, e.g. literal
            // `text/plain` vs `TEXT`).
            let raw_atoms: Vec<Atom> = if (data[1] & 1) == 0 {
                (2..5).map(|i| data[i]).filter(|&a| a != 0).collect()
            } else {
                let reply = self
                    .selection
                    .conn
                    .get_property(
                        false,
                        source,
                        self.selection.atoms.XdndTypeList,
                        AtomEnum::ANY,
                        0,
                        4096,
                    )?
                    .reply_unchecked()?;
                let Some(reply) = reply else {
                    return Ok(());
                };
                let Some(values) = reply.value32() else {
                    return Ok(());
                };
                values.filter(|&a| a != 0).collect()
            };

            let (mimes, offered_atoms) =
                resolve_offered_mime_types(&raw_atoms, &self.selection.conn, &self.selection.atoms)?;

            drag_state.metadata.mime_types = mimes;
            drag_state.offered_atoms = offered_atoms;
            if drag_state.metadata.dnd_actions.is_empty() {
                drag_state.metadata.dnd_actions = SmallVec::from_elem(DndAction::Copy, 1);
            }
            drag_state.version = version;
        }

        Ok(())
    }

    pub fn handle_position(
        &mut self,
        target_window: X11Window,
        pos_msg: ClientMessageData,
    ) -> Result<(), ReplyOrIdError> {
        if let Some(drag) = self.active_drag.as_ref() {
            if target_window != *drag.target {
                return Ok(());
            }
            let mut drag_state = drag.state.lock().unwrap();

            let data = pos_msg.as_data32();
            if drag_state.source.is_none_or(|w| w != data[0]) {
                debug!(
                    "Received XdndPosition from unknown source (got: {}, expected: {:?}), ignoring..",
                    data[0], drag_state.source
                );
                return Ok(());
            }
            let source = data[0];

            // Copy is always safe & supported on XDND; avoid advertising Move to Wayland
            // targets unless explicitly negotiated safely.
            let mut actions = SmallVec::from_elem(DndAction::Copy, 1);
            if drag_state.version > 1 {
                match DndAction::from_x(data[4], &self.selection.atoms) {
                    DndAction::Move => actions.push(DndAction::Move),
                    DndAction::Ask => actions.push(DndAction::Ask),
                    _ => {}
                }
            }

            drag_state.last_timestamp = Some(data[3]);
            drag_state.metadata.dnd_actions = actions;

            send_x11_drag_status(&self.selection.conn, &self.selection.atoms, *drag.target, source, &drag_state)?;

            if let Some((mime_type, fd)) = drag_state.deferred_transfer.take() {
                let ts = drag_state.last_timestamp.unwrap_or(CURRENT_TIME);
                let preferred_atom = drag_state.offered_atoms.get(&mime_type).copied();
                request_x11_dnd_transfer(
                    &self.selection.conn,
                    self.selection.conn.setup().roots[0].root,
                    &self.selection.atoms,
                    &drag.pending_transfers,
                    &self.transfer_watchdog_ping,
                    &mime_type,
                    preferred_atom,
                    fd,
                    ts,
                )?;
            }
        }
        Ok(())
    }

    pub fn handle_leave(
        &mut self,
        target_window: X11Window,
        leave_msg: ClientMessageData,
    ) -> Result<Option<ActiveDragGrab>, ReplyOrIdError> {
        let mut clear = false;
        if let Some(drag) = self.active_drag.as_mut() {
            if target_window != *drag.target {
                return Ok(None);
            }
            let mut state = drag.state.lock().unwrap();

            let data = leave_msg.as_data32();
            trace!("Got XDND leave msg: {:?}", data);

            if state.source.is_none_or(|w| w != data[0]) {
                debug!(
                    "Received XdndLeave from unknown source (got: {}, expected: {:?}), ignoring..",
                    data[0], state.source
                );
                return Ok(None);
            }
            let _ = state.source.take();
            state.deferred_transfer = None;
            // If our full-screen proxy window is still mapped over Wayland,
            // XdndLeave means the X11 source cancelled the drag (e.g. Escape)
            // rather than our own unmap when the pointer moved onto an X11
            // target. Mark finished so the Wayland DnD grab cancels immediately
            // instead of dropping on button release.
            if state.mapped {
                state.phase.mark_finished();
                clear = true;
            } else if !state.phase.is_alive() {
                clear = true;
            }
        }
        if clear {
            let grab = self.active_drag.take().map(|d| d.grab);
            self.xdnd_active.store(false, Ordering::Release);
            return Ok(grab);
        }
        Ok(None)
    }

    pub fn handle_drop(
        &mut self,
        target_window: X11Window,
        drop_msg: ClientMessageData,
    ) -> Result<(), ReplyOrIdError> {
        // Validate target window & source window BEFORE taking `active_drag`!
        let data = drop_msg.as_data32();
        trace!("Got XDND drop msg: {:?}", data);

        let Some(drag_ref) = self.active_drag.as_ref() else {
            return Ok(());
        };
        if target_window != *drag_ref.target {
            return Ok(());
        }
        {
            let state = drag_ref.state.lock().unwrap();
            if state.source.is_none_or(|w| w != data[0]) {
                debug!(
                    "Received XdndDrop from unknown source (got: {}, expected: {:?}), ignoring..",
                    data[0], state.source
                );
                return Ok(());
            }
        }

        // Now validated: take ownership of active_drag.
        let drag = self.active_drag.take().unwrap();
        self.xdnd_active.store(false, Ordering::Release);

        let mut state = drag.state.lock().unwrap();
        let source = data[0];
        let conn = &self.selection.conn;
        let atoms = &self.selection.atoms;

        if state.version >= 1 {
            state.last_timestamp = Some(data[2]);
        }

        match state.phase.on_x11_drop() {
            XdndFinishedReply::Accepted => {
                // Wayland target already finished reading & called finish() before XdndDrop arrived!
                let reply = [
                    *drag.target,
                    1 << 0,
                    state.active_action.to_x(atoms),
                    0,
                    0,
                ];
                conn.send_event(
                    false,
                    source,
                    EventMask::NO_EVENT,
                    ClientMessageEvent::new(32, source, atoms.XdndFinished, reply),
                )?;
                conn.flush()?;
                return Ok(());
            }
            XdndFinishedReply::Rejected => {
                let reply = [*drag.target, 0, 0, 0, 0];
                conn.send_event(
                    false,
                    source,
                    EventMask::NO_EVENT,
                    ClientMessageEvent::new(32, source, atoms.XdndFinished, reply),
                )?;
                conn.flush()?;
                return Ok(());
            }
            XdndFinishedReply::None => {}
        }

        if let Some((mime_type, fd)) = state.deferred_transfer.take() {
            let ts = state.last_timestamp.unwrap_or(CURRENT_TIME);
            let preferred_atom = state.offered_atoms.get(&mime_type).copied();
            if !request_x11_dnd_transfer(
                conn,
                conn.setup().roots[0].root,
                atoms,
                &drag.pending_transfers,
                &self.transfer_watchdog_ping,
                &mime_type,
                preferred_atom,
                fd,
                ts,
            )? {
                let reply = [*drag.target, 0, 0, 0, 0];
                conn.send_event(
                    false,
                    source,
                    EventMask::NO_EVENT,
                    ClientMessageEvent::new(32, source, atoms.XdndFinished, reply),
                )?;
                conn.flush()?;
            }
        }

        Ok(())
    }
}

/// Allocate a fresh `InputOnly` transfer requestor window per `receive()` call
/// (fixing both Bug C1 `drag.owner`→`*transfer_win` and Bug C6 concurrent `receive()` clobbering!).
#[allow(clippy::too_many_arguments)]
fn request_x11_dnd_transfer(
    conn: &Arc<RustConnection>,
    root: X11Window,
    atoms: &Atoms,
    pending_transfers: &Arc<Mutex<HashMap<X11Window, PendingTransfer>>>,
    transfer_watchdog_ping: &ping::Ping,
    mime_type: &str,
    preferred_atom: Option<Atom>,
    fd: OwnedFd,
    timestamp: u32,
) -> Result<bool, ReplyOrIdError> {
    let Some(atom) = (match preferred_atom {
        Some(atom) => Some(atom),
        None => atom_from_mime(mime_type, conn, atoms)?,
    }) else {
        warn!("Unable to determine atom for mime_type ({})", mime_type);
        return Ok(false);
    };

    let req_win = conn.generate_id()?;
    conn.create_window(
        0,
        req_win,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )?;
    let owned = OwnedX11Window::new(req_win, conn);
    pending_transfers
        .lock()
        .unwrap()
        .insert(req_win, PendingTransfer::new(owned, fd));

    if let Err(err) = conn.convert_selection(
        req_win,
        atoms.XdndSelection,
        atom,
        atoms._WL_SELECTION,
        timestamp,
    ) {
        pending_transfers.lock().unwrap().remove(&req_win);
        return Err(err.into());
    }
    conn.flush()?;
    transfer_watchdog_ping.ping();
    Ok(true)
}

fn send_x11_drag_status(
    conn: &RustConnection,
    atoms: &Atoms,
    proxy: X11Window,
    source: X11Window,
    state: &XwmSourceState,
) -> Result<(), ReplyOrIdError> {
    let mut flags = 1 << 1; // want position updates
    let effective_action = if state.active_action != DndAction::None {
        state.active_action
    } else if state.accepted_mime {
        DndAction::Copy
    } else {
        DndAction::None
    };
    if state.phase.is_alive() && (state.accepted_mime || effective_action != DndAction::None) {
        flags |= 1 << 0;
    }
    let data = [proxy, flags, 0, 0, effective_action.to_x(atoms)];
    conn.send_event(
        false,
        source,
        EventMask::NO_EVENT,
        ClientMessageEvent::new(32, source, atoms.XdndStatus, data),
    )?;
    conn.flush()?;
    Ok(())
}

impl DndAction {
    fn from_x(atom: Atom, atoms: &Atoms) -> DndAction {
        match atom {
            x if x == atoms.XdndActionCopy => DndAction::Copy,
            x if x == atoms.XdndActionMove => DndAction::Move,
            x if x == atoms.XdndActionAsk => DndAction::Ask,
            _ => DndAction::None,
        }
    }

    fn to_x(self, atoms: &Atoms) -> Atom {
        match self {
            DndAction::Copy => atoms.XdndActionCopy,
            DndAction::Move => atoms.XdndActionMove,
            DndAction::Ask => atoms.XdndActionAsk,
            DndAction::None => AtomEnum::NONE.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum ActiveDragGrab {
    Pointer { seat_name: String, serial: Serial },
    Touch { seat_name: String, serial: Serial },
}

pub(super) fn cancel_active_drag_grab<D>(data: &mut D, grab: ActiveDragGrab)
where
    D: SeatHandler + 'static,
{
    let seats = data.seat_state().seats.clone();
    match grab {
        ActiveDragGrab::Pointer { seat_name, serial } => {
            if let Some(seat) = seats.into_iter().find(|s| s.name() == seat_name)
                && let Some(pointer) = seat.get_pointer()
                && pointer.has_grab(serial)
            {
                pointer.unset_grab(data, SERIAL_COUNTER.next_serial(), InputTime::from_millis(0));
            }
        }
        ActiveDragGrab::Touch { seat_name, serial } => {
            if let Some(seat) = seats.into_iter().find(|s| s.name() == seat_name)
                && let Some(touch) = seat.get_touch()
                && touch.has_grab(serial)
            {
                touch.unset_grab(data);
            }
        }
    }
}

#[derive(Debug)]
struct XwmSourceState {
    phase: DragPhase,
    source: Option<X11Window>,

    mapped: bool,
    pending_configure: Option<(u16, u16)>,

    accepted_mime: bool,
    active_action: DndAction,
    last_timestamp: Option<u32>,
    deferred_transfer: Option<(String, OwnedFd)>,
    version: u32,

    metadata: SourceMetadata,
    offered_atoms: HashMap<String, Atom>,
}

#[derive(Debug)]
pub struct XwmActiveDrag {
    target: OwnedX11Window,
    owner: X11Window,
    grab: ActiveDragGrab,

    state: Arc<Mutex<XwmSourceState>>,
    pending_transfers: Arc<Mutex<HashMap<X11Window, PendingTransfer>>>,
}

#[derive(Debug)]
pub struct XwmDndSource {
    xwm: XwmId,
    conn: Weak<RustConnection>,
    root: X11Window,
    atoms: Atoms,

    target: OwnedX11Window,

    state: Arc<Mutex<XwmSourceState>>,
    pending_transfers: Arc<Mutex<HashMap<X11Window, PendingTransfer>>>,
    transfer_watchdog_ping: ping::Ping,
}

impl Drop for XwmDndSource {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.upgrade() {
            let mut state = self.state.lock().unwrap();
            if state.mapped {
                let _ = conn.unmap_window(*self.target);
                let _ = conn.flush();
                state.mapped = false;
            }
        }
    }
}

impl IsAlive for XwmDndSource {
    fn alive(&self) -> bool {
        self.state.lock().unwrap().phase.is_alive()
    }
}

impl XwmDndSource {
    fn push_status(&self, state: &XwmSourceState) {
        if let (Some(conn), Some(source)) = (self.conn.upgrade(), state.source) {
            if let Err(err) = send_x11_drag_status(&conn, &self.atoms, *self.target, source, state) {
                warn!("Failed to push XdndStatus to X11 source: {:?}", err);
            }
        }
    }
}

impl Source for XwmDndSource {
    fn metadata(&self) -> Option<crate::input::dnd::SourceMetadata> {
        Some(self.state.lock().unwrap().metadata.clone())
    }

    fn accepted(&self, mime_type: Option<String>) {
        let mut state = self.state.lock().unwrap();
        let accepted = mime_type.is_some();
        if state.accepted_mime != accepted {
            state.accepted_mime = accepted;
            self.push_status(&state);
        }
    }

    fn choose_action(&self, action: DndAction) {
        let mut state = self.state.lock().unwrap();
        if state.active_action != action {
            state.active_action = action;
            self.push_status(&state);
        }
    }

    fn send(&self, mime_type: &str, fd: OwnedFd) {
        let mut state = self.state.lock().unwrap();
        if !state.metadata.mime_types.iter().any(|m| m == mime_type) {
            return;
        }

        if let Err(err) = rustix::fs::fcntl_setfl(&fd, OFlags::WRONLY | OFlags::NONBLOCK) {
            warn!(?err, "Failed to restrict file descriptor");
        }

        if let Some(conn) = self.conn.upgrade() {
            trace!("XDND Transfer from xwayland -> wayland");

            if let Some(timestamp) = state.last_timestamp {
                let preferred_atom = state.offered_atoms.get(mime_type).copied();
                if let Err(err) = request_x11_dnd_transfer(
                    &conn,
                    self.root,
                    &self.atoms,
                    &self.pending_transfers,
                    &self.transfer_watchdog_ping,
                    mime_type,
                    preferred_atom,
                    fd,
                    timestamp,
                ) {
                    warn!("Failed to request selection for Dnd drop: {:?}", err);
                }
            } else {
                state.deferred_transfer = Some((mime_type.to_string(), fd));
            }
        }
    }

    fn drop_performed(&self) {}

    fn cancel(&self) {
        let mut state = self.state.lock().unwrap();
        if state.phase.on_wl_cancelled() == XdndFinishedReply::Rejected {
            if let (Some(conn), Some(source)) = (self.conn.upgrade(), state.source) {
                trace!("XDND cancelled after X11 drop, sending XdndFinished(rejected)");
                let data = [*self.target, 0, 0, 0, 0];
                if let Err(err) = conn.send_event(
                    false,
                    source,
                    EventMask::NO_EVENT,
                    ClientMessageEvent::new(32, source, self.atoms.XdndFinished, data),
                ) {
                    warn!("Failed to send XdndFinished: {:?}", err);
                }
                let _ = conn.flush();
            }
        }
    }

    fn finished(&self) {
        let mut state = self.state.lock().unwrap();
        if state.phase.on_wl_finished() == XdndFinishedReply::Accepted {
            if let (Some(conn), Some(source)) = (self.conn.upgrade(), state.source) {
                trace!("XDND done, sending XdndFinished(accepted)");
                let effective_action = if state.active_action != DndAction::None {
                    state.active_action
                } else {
                    DndAction::Copy
                };
                let data = [
                    *self.target,
                    1 << 0,
                    effective_action.to_x(&self.atoms),
                    0,
                    0,
                ];
                if let Err(err) = conn.send_event(
                    false,
                    source,
                    EventMask::NO_EVENT,
                    ClientMessageEvent::new(32, source, self.atoms.XdndFinished, data),
                ) {
                    warn!("Failed to send XdndFinished: {:?}", err);
                }
                let _ = conn.flush();
            }
        }
    }

    fn is_client_local(&self, target: &dyn Any) -> bool {
        target.downcast_ref::<XwmId>().is_some_and(|id| *id == self.xwm)
    }
}

#[derive(Debug)]
struct XwmOfferState {
    endpoint: TargetEndpoint,
    phase: OfferPhase,

    preferred_action: DndAction,
    supported_actions: SmallVec<[DndAction; 3]>,
    primary_mime: Option<String>,
    mime_atoms: Vec<Atom>,
    endpoint_cache: HashMap<X11Window, Option<TargetEndpoint>>,

    last_pos: Point<f64, Logical>,
    pos_cached: Option<Point<f64, Logical>>,

    active: bool,
    dropped_at: Option<Instant>,
}

pub struct XwmActiveOffer {
    top_level: X11Surface,
    state: Arc<Mutex<XwmOfferState>>,
    source: Arc<dyn Source>,
}

impl fmt::Debug for XwmActiveOffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("XwmActiveOffer")
            .field("top_level", &self.top_level.window_id())
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// Type implementing [`OfferData`](crate::input::dnd::OfferData) for XDND based DnD sources
#[derive(Debug)]
pub struct XwmOfferData<S: Source> {
    state: Arc<Mutex<XwmOfferState>>,
    source: Arc<S>,
}

fn get_proxy_window(
    window: X11Window,
    conn: &impl ConnectionExt,
    atoms: &Atoms,
) -> Result<Option<X11Window>, ConnectionError> {
    if let Some(prop) = conn
        .get_property(false, window, atoms.XdndProxy, AtomEnum::WINDOW, 0, 1)?
        .reply_unchecked()?
    {
        if let Some(proxy) = prop.value32().and_then(|mut val| val.next()) {
            if let Some(prop) = conn
                .get_property(false, proxy, atoms.XdndProxy, AtomEnum::WINDOW, 0, 1)?
                .reply_unchecked()?
            {
                if let Some(verify) = prop.value32().and_then(|mut val| val.next()) {
                    if proxy == verify {
                        return Ok(Some(proxy));
                    }
                }
            }
        }
    }

    Ok(None)
}

fn xdnd_endpoint_of(
    window: X11Window,
    conn: &impl ConnectionExt,
    atoms: &Atoms,
) -> Result<Option<TargetEndpoint>, ConnectionError> {
    let proxy = get_proxy_window(window, conn, atoms)?;
    let proxy_or_window = proxy.unwrap_or(window);

    let Some(prop) = conn
        .get_property(false, proxy_or_window, atoms.XdndAware, AtomEnum::ANY, 0, 1)?
        .reply_unchecked()?
    else {
        return Ok(None);
    };
    if prop.type_ != AtomEnum::ATOM.into() {
        return Ok(None);
    }
    let Some(client_ver) = prop.value32().and_then(|mut v| v.next()) else {
        return Ok(None);
    };
    if client_ver < MIN_DND_VERSION {
        return Ok(None);
    }
    Ok(Some(TargetEndpoint::new(
        window,
        proxy,
        client_ver.min(DND_VERSION),
    )))
}

fn xdnd_endpoint_of_cached(
    window: X11Window,
    cache: &mut HashMap<X11Window, Option<TargetEndpoint>>,
    conn: &impl ConnectionExt,
    atoms: &Atoms,
) -> Result<Option<TargetEndpoint>, ConnectionError> {
    if let Some(cached) = cache.get(&window) {
        return Ok(*cached);
    }
    let ep = xdnd_endpoint_of(window, conn, atoms)?;
    // Cap cache size per drag to stay bounded on pathological window trees.
    if cache.len() < 256 {
        cache.insert(window, ep);
    }
    Ok(ep)
}

/// Walk down the X11 child window hierarchy under `(root_x, root_y)` starting at
/// `top_window`, returning the deepest `XdndAware` window (essential for embedded
/// plugin windows such as VST3 editors inside DAW host windows).
///
/// Reuses `cache` for per-window `XdndProxy`/`XdndAware` property results across
/// motions within the same drag so steady-state motion only issues
/// `translate_coordinates` queries.
fn find_xdnd_endpoint(
    root: X11Window,
    top_window: X11Window,
    root_x: i32,
    root_y: i32,
    cache: &mut HashMap<X11Window, Option<TargetEndpoint>>,
    conn: &impl ConnectionExt,
    atoms: &Atoms,
) -> Result<Option<TargetEndpoint>, ConnectionError> {
    let src_x = root_x.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    let src_y = root_y.clamp(i16::MIN as i32, i16::MAX as i32) as i16;

    let mut current = top_window;
    let mut best = xdnd_endpoint_of_cached(current, cache, conn, atoms)?;

    for _ in 0..MAX_CHILD_TRAVERSAL_DEPTH {
        let Some(reply) = conn
            .translate_coordinates(root, current, src_x, src_y)?
            .reply_unchecked()?
        else {
            break;
        };
        if reply.child == x11rb::NONE || reply.child == current {
            break;
        }
        current = reply.child;
        if let Some(ep) = xdnd_endpoint_of_cached(current, cache, conn, atoms)? {
            best = Some(ep);
        }
    }

    Ok(best)
}

fn collect_xdnd_mime_atoms(
    mimes: &[String],
    conn: &RustConnection,
    atoms: &Atoms,
) -> Result<Vec<Atom>, ReplyOrIdError> {
    // Prioritize `text/uri-list` into slot 0 because some X11 clients only inspect
    // the 3 inline slots of `XdndEnter` even when `XdndTypeList` is set.
    let mut ordered: Vec<&String> = mimes.iter().collect();
    if let Some(pos) = ordered.iter().position(|m| m.as_str() == "text/uri-list") {
        let uri = ordered.remove(pos);
        ordered.insert(0, uri);
    }

    let mut result = Vec::with_capacity(ordered.len() + 1);
    for mime in ordered {
        if let Some(atom) = atom_from_mime(mime, conn, atoms)? {
            if !result.contains(&atom) {
                result.push(atom);
            }
        }
        // Also expose literal `text/plain;charset=utf-8` alongside `UTF8_STRING`
        // for GTK/Qt/Electron X11 targets that look up the MIME name directly.
        if mime == "text/plain;charset=utf-8" {
            let literal = atoms.TEXT_PLAIN_UTF8;
            if literal != AtomEnum::NONE.into() && !result.contains(&literal) {
                result.push(literal);
            }
        }
    }
    Ok(result)
}

fn send_xdnd_enter(
    conn: &RustConnection,
    source_window: X11Window,
    endpoint: &TargetEndpoint,
    mime_atoms: &[Atom],
    atoms: &Atoms,
) -> Result<(), ReplyOrIdError> {
    let mut enter_data = [
        source_window,
        endpoint.version() << 24,
        AtomEnum::NONE.into(),
        AtomEnum::NONE.into(),
        AtomEnum::NONE.into(),
    ];
    for (i, mime_type) in mime_atoms.iter().take(3).enumerate() {
        enter_data[i + 2] = *mime_type;
    }

    if mime_atoms.len() > 3 {
        enter_data[1] |= 1;
        conn.change_property32(
            PropMode::REPLACE,
            source_window,
            atoms.XdndTypeList,
            AtomEnum::ATOM,
            mime_atoms,
        )?;
    } else {
        conn.delete_property(source_window, atoms.XdndTypeList)?;
    }

    trace!(?endpoint, ?enter_data, "Sending XdndEnter");
    conn.send_event(
        false,
        endpoint.destination(),
        EventMask::NO_EVENT,
        ClientMessageEvent::new(32, endpoint.target(), atoms.XdndEnter, enter_data),
    )?;
    conn.flush()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn send_xdnd_position(
    conn: &RustConnection,
    source_window: X11Window,
    endpoint: &TargetEndpoint,
    top_level: &X11Surface,
    location: Point<f64, Logical>,
    preferred_action: DndAction,
    atoms: &Atoms,
    client_scale: f64,
) {
    let root_loc = (top_level.last_configure().loc + location.to_i32_round())
        .to_client_precise_round::<_, i32>(client_scale);
    let data = [
        source_window,
        0,
        pack_xdnd_xy(root_loc.x, root_loc.y),
        CURRENT_TIME,
        preferred_action.to_x(atoms),
    ];

    if let Err(err) = conn.send_event(
        false,
        endpoint.destination(),
        EventMask::NO_EVENT,
        ClientMessageEvent::new(32, endpoint.target(), atoms.XdndPosition, data),
    ) {
        warn!("Failed to send XdndPosition event: {:?}", err);
    }
    let _ = conn.flush();
}

fn send_xdnd_leave(
    conn: &RustConnection,
    source_window: X11Window,
    endpoint: &TargetEndpoint,
    atoms: &Atoms,
) {
    let data = [source_window, 0, 0, 0, 0];
    trace!(?endpoint, "Sending XdndLeave");
    if let Err(err) = conn.send_event(
        false,
        endpoint.destination(),
        EventMask::NO_EVENT,
        ClientMessageEvent::new(32, endpoint.target(), atoms.XdndLeave, data),
    ) {
        warn!("Failed to send XdndLeave event: {:?}", err);
    }
    let _ = conn.flush();
}

fn send_xdnd_drop(
    conn: &RustConnection,
    source_window: X11Window,
    endpoint: &TargetEndpoint,
    atoms: &Atoms,
) {
    let data = [source_window, 0, CURRENT_TIME, 0, 0];
    trace!(?endpoint, "Sending XdndDrop");
    if let Err(err) = conn.send_event(
        false,
        endpoint.destination(),
        EventMask::NO_EVENT,
        ClientMessageEvent::new(32, endpoint.target(), atoms.XdndDrop, data),
    ) {
        warn!("Failed to send XdndDrop event: {:?}", err);
    }
    let _ = conn.flush();
}

impl<D: XwmHandler + SeatHandler> DndFocus<D> for X11Surface {
    type OfferData<S>
        = XwmOfferData<S>
    where
        S: Source;

    fn enter<S: Source>(
        &self,
        data: &mut D,
        _dh: &DisplayHandle,
        source: Arc<S>,
        _seat: &Seat<D>,
        location: Point<f64, Logical>,
        _serial: &Serial,
    ) -> Option<Self::OfferData<S>> {
        let xwm_id = self.xwm_id()?;
        let xwm = data.try_xwm_state(xwm_id)?;

        if source.is_client_local(&xwm_id) {
            if let Some(active_drag) = xwm.dnd.active_drag.as_mut() {
                trace!("XDND grab entered X11Surface, unmapping proxy");
                let mut drag_state = active_drag.state.lock().unwrap();
                if drag_state.mapped {
                    xwm.conn
                        .unmap_window(*active_drag.target)
                        .inspect_err(|err| warn!("Unable to unmap proxy dnd window: {}", err))
                        .ok()?;
                    let _ = xwm.conn.flush();
                    drag_state.last_timestamp = None;
                    drag_state.mapped = false;
                }
            }

            None
        } else {
            trace!("Wayland dnd grab entered Xwayland surface, taking over XDND_SELECTION");
            xwm.dnd.expire_stale_offer();
            if xwm.dnd.selection.owner() != *xwm.dnd.selection.window {
                xwm.conn
                    .set_selection_owner(*xwm.dnd.selection.window, xwm.atoms.XdndSelection, CURRENT_TIME)
                    .inspect_err(|err| warn!("Failed to take X11 DND_SELECTION: {:?}", err))
                    .ok()?;
                let _ = xwm.conn.flush();
            }

            let client_scale = xwm.client_scale.load(Ordering::Acquire);
            let root_loc = (self.last_configure().loc + location.to_i32_round())
                .to_client_precise_round::<_, i32>(client_scale);
            let mut endpoint_cache = HashMap::new();
            let endpoint = find_xdnd_endpoint(
                xwm.screen.root,
                self.window_id(),
                root_loc.x,
                root_loc.y,
                &mut endpoint_cache,
                &xwm.conn,
                &self.atoms,
            )
            .ok()??;

            let metadata = source.metadata()?;
            let primary_mime = if metadata.mime_types.iter().any(|m| m == "text/uri-list") {
                Some("text/uri-list".to_string())
            } else {
                metadata.mime_types.first().cloned()
            };
            let mime_atoms = collect_xdnd_mime_atoms(&metadata.mime_types, &xwm.conn, &xwm.atoms)
                .inspect_err(|err| warn!("Failed to convert mime types: {:?}", err))
                .ok()?;

            xwm.dnd.selection.mime_types = metadata.mime_types;

            send_xdnd_enter(
                &xwm.conn,
                *xwm.dnd.selection.window,
                &endpoint,
                &mime_atoms,
                &self.atoms,
            )
            .inspect_err(|err| warn!("Failed to send XdndEnter: {:?}", err))
            .ok()?;

            let initial_action = if metadata.dnd_actions.contains(&DndAction::Copy) {
                DndAction::Copy
            } else {
                metadata
                    .dnd_actions
                    .first()
                    .copied()
                    .unwrap_or(DndAction::None)
            };

            let mut phase = OfferPhase::new(OfferCtx::default());
            phase.with_typed(|st| match st {
                OfferPhaseAny::HoverIdle(s) => (s.on_motion().into(), ()),
                other => (other, ()),
            });
            send_xdnd_position(
                &xwm.conn,
                *xwm.dnd.selection.window,
                &endpoint,
                self,
                location,
                initial_action,
                &xwm.atoms,
                client_scale,
            );

            let offer = XwmOfferData {
                state: Arc::new(Mutex::new(XwmOfferState {
                    endpoint,
                    phase,

                    preferred_action: initial_action,
                    supported_actions: metadata.dnd_actions,
                    primary_mime,
                    mime_atoms,
                    endpoint_cache,

                    last_pos: location,
                    pos_cached: None,

                    active: true,
                    dropped_at: None,
                })),
                source,
            };
            xwm.dnd.active_offer = Some(XwmActiveOffer {
                top_level: self.clone(),
                state: offer.state.clone(),
                source: offer.source.clone(),
            });

            Some(offer)
        }
    }

    fn motion<S: Source>(
        &self,
        data: &mut D,
        offer: Option<&mut XwmOfferData<S>>,
        _seat: &Seat<D>,
        location: Point<f64, Logical>,
        _time: InputTime,
    ) {
        let Some(offer) = offer else { return };
        let Some(xwm_id) = self.xwm_id() else { return };
        let Some(xwm) = data.try_xwm_state(xwm_id) else { return };
        let client_scale = xwm.client_scale.load(Ordering::Acquire);

        let mut state = offer.state.lock().unwrap();
        if matches!(
            state.phase.stored(),
            OfferPhaseState::DroppingAwaitingStatus(())
                | OfferPhaseState::DroppedAwaitingFinish(())
                | OfferPhaseState::Closed(())
        ) {
            return;
        }
        state.last_pos = location;

        // Throttle nested XdndAware child queries to XdndStatus cadence rather
        // than every high-frequency pointer motion event.
        let ready_to_send = matches!(state.phase.stored(), OfferPhaseState::HoverIdle(()));
        if !ready_to_send {
            state.pos_cached = Some(location);
            return;
        }

        // Re-check nested XdndAware child windows so dragging across embedded
        // child drop targets (e.g., VST3 plugins) retargets cleanly.
        let root_loc = (self.last_configure().loc + location.to_i32_round())
            .to_client_precise_round::<_, i32>(client_scale);
        let endpoint_res = {
            let cache = &mut state.endpoint_cache;
            find_xdnd_endpoint(
                xwm.screen.root,
                self.window_id(),
                root_loc.x,
                root_loc.y,
                cache,
                &xwm.conn,
                &self.atoms,
            )
        };
        if let Ok(Some(new_endpoint)) = endpoint_res {
            if new_endpoint != state.endpoint {
                send_xdnd_leave(&xwm.conn, *xwm.dnd.selection.window, &state.endpoint, &self.atoms);
                if send_xdnd_enter(
                    &xwm.conn,
                    *xwm.dnd.selection.window,
                    &new_endpoint,
                    &state.mime_atoms,
                    &self.atoms,
                )
                .is_ok()
                {
                    state.endpoint = new_endpoint;
                    state.pos_cached = None;
                    state.phase.retarget();
                    offer.source.accepted(None);
                    offer.source.choose_action(DndAction::None);
                } else {
                    state.pos_cached = None;
                    state.phase.force_close();
                    offer.source.accepted(None);
                    offer.source.choose_action(DndAction::None);
                    drop(state);
                    xwm.dnd.active_offer = None;
                    return;
                }
            }
        }

        let should_send = state.phase.with_typed(|st| match st {
            OfferPhaseAny::HoverIdle(s) => (s.on_motion().into(), true),
            OfferPhaseAny::HoverAwaitingStatus(s) => (s.into(), false),
            OfferPhaseAny::DroppingAwaitingStatus(s) => (s.into(), false),
            OfferPhaseAny::DroppedAwaitingFinish(s) => (s.into(), false),
            OfferPhaseAny::Closed(s) => (s.into(), false),
        });
        if !should_send {
            state.pos_cached = Some(location);
            return;
        }

        let endpoint = state.endpoint;
        let preferred = state.preferred_action;
        send_xdnd_position(
            &xwm.conn,
            *xwm.dnd.selection.window,
            &endpoint,
            self,
            location,
            preferred,
            &xwm.atoms,
            client_scale,
        );
    }

    fn leave<S: Source>(&self, data: &mut D, offer: Option<&mut XwmOfferData<S>>, _seat: &Seat<D>) {
        let Some(xwm_id) = self.xwm_id() else { return };
        let Some(offer) = offer else {
            // Remap and flush the proxy when dragging out of an X11 window onto Wayland.
            trace!("XDND grab left X11Surface, remapping proxy");

            let Some(xwm) = data.try_xwm_state(xwm_id) else { return };
            if let Some(active_drag) = xwm.dnd.active_drag.as_mut() {
                let mut drag_state = active_drag.state.lock().unwrap();
                if !drag_state.mapped {
                    if let Err(err) = xwm.conn.map_window(*active_drag.target) {
                        warn!("Unable to map proxy dnd window: {}", err);
                        return;
                    }

                    let mut configure = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
                    if let Some((w, h)) = drag_state.pending_configure.take() {
                        configure = configure.width(Some(w as u32)).height(Some(h as u32));
                    }
                    if let Err(err) = xwm.conn.configure_window(*active_drag.target, &configure) {
                        warn!("Unable to configure proxy dnd window: {}", err);
                        return;
                    }
                    let _ = xwm.conn.flush();
                    drag_state.mapped = true;
                }
            }

            return;
        };

        let mut state = offer.state.lock().unwrap();
        let should_leave = state.phase.with_typed(|st| match st {
            OfferPhaseAny::HoverIdle(s) => (s.on_leave().into(), true),
            OfferPhaseAny::HoverAwaitingStatus(s) => (s.on_leave().into(), true),
            OfferPhaseAny::DroppingAwaitingStatus(s) => (s.into(), false),
            OfferPhaseAny::DroppedAwaitingFinish(s) => (s.into(), false),
            OfferPhaseAny::Closed(s) => (s.into(), false),
        });
        if should_leave {
            if let Some(xwm) = data.try_xwm_state(xwm_id) {
                send_xdnd_leave(&xwm.conn, *xwm.dnd.selection.window, &state.endpoint, &self.atoms);
                xwm.dnd.active_offer = None;
            }
        }
    }

    fn drop<S: Source>(&self, data: &mut D, offer: Option<&mut XwmOfferData<S>>, _seat: &Seat<D>) {
        let Some(xwm_id) = self.xwm_id() else { return };
        let Some(xwm) = data.try_xwm_state(xwm_id) else { return };

        let Some(offer) = offer else {
            // The X11 source was dropped on an X11 window; release our proxy/grab state.
            if let Some(active_drag) = xwm.dnd.active_drag.take() {
                active_drag.state.lock().unwrap().phase.mark_finished();
                xwm.dnd.xdnd_active.store(false, Ordering::Release);
            }
            return;
        };

        let mut state = offer.state.lock().unwrap();
        let action = state.phase.with_typed(|st| match st {
            OfferPhaseAny::HoverIdle(s) => {
                let (next, act) = s.on_drop();
                (next.into(), act)
            }
            OfferPhaseAny::HoverAwaitingStatus(s) => {
                let (next, act) = s.on_drop();
                (next.into(), act)
            }
            OfferPhaseAny::DroppingAwaitingStatus(s) => (s.into(), DropAction::NoOp),
            OfferPhaseAny::DroppedAwaitingFinish(s) => (s.into(), DropAction::NoOp),
            OfferPhaseAny::Closed(s) => (s.into(), DropAction::NoOp),
        });

        let endpoint = state.endpoint;
        match action {
            DropAction::WaitForStatus => {
                state.dropped_at = Some(Instant::now());
                xwm.arm_offer_expiry();
            }
            DropAction::SendDrop => {
                // Note: DnDGrab::drop already invokes `source.drop_performed()` when
                // `validated() == true`, so we do NOT call it a second time here.
                state.dropped_at = Some(Instant::now());
                send_xdnd_drop(&xwm.conn, *xwm.dnd.selection.window, &endpoint, &self.atoms);
                xwm.arm_offer_expiry();
            }
            DropAction::SendLeaveAndClose => {
                send_xdnd_leave(&xwm.conn, *xwm.dnd.selection.window, &endpoint, &self.atoms);
                drop(state);
                xwm.dnd.active_offer = None;
            }
            DropAction::NoOp => {}
        }
    }

    fn is_x11_surface(&self, xwm: XwmId) -> bool {
        self.xwm_id() == Some(xwm)
    }
}

impl<S: Source> OfferData for XwmOfferData<S> {
    fn disable(&self) {
        self.state.lock().unwrap().active = false;
    }

    fn drop(&self) {
        // Phase transition happens in `DndFocus::drop`.
    }

    fn validated(&self) -> bool {
        let state = self.state.lock().unwrap();
        // Optimistically validate an early drop released before the X11 target
        // replies to our initial `XdndPosition`, letting `DroppingAwaitingStatus`
        // wait for `XdndStatus` and cancel cleanly if the target rejects.
        let optimistic_initial = matches!(state.phase.stored(), OfferPhaseState::HoverAwaitingStatus(()))
            && !state.phase.ctx().received_status;
        state.active
            && state.preferred_action != DndAction::None
            && (state.phase.ctx().client_accepts || optimistic_initial)
    }
}
