use std::{
    collections::{HashMap, VecDeque},
    fmt,
    os::fd::{BorrowedFd, OwnedFd},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use calloop::{LoopHandle, RegistrationToken};
use tracing::{debug, trace, warn};
use x11rb::{
    connection::Connection as _,
    errors::ReplyOrIdError,
    protocol::{
        xfixes::{ConnectionExt as _, SelectionEventMask},
        xproto::{
            Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask,
            GetPropertyReply, PropMode, SELECTION_NOTIFY_EVENT, Screen, SelectionNotifyEvent,
            SelectionRequestEvent, Window as X11Window, WindowClass,
        },
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

use crate::{
    wayland::selection::SelectionTarget,
    xwayland::xwm::{Atoms, OwnedX11Window},
};

// copied from wlroots - docs say "maximum size can vary widely depending on the implementation"
// and there is no way to query the maximum size, you just get a non-descriptive `Length` error...
pub const INCR_CHUNK_SIZE: usize = 64 * 1024;

/// Maximum number of unique MIME target atoms accepted from an X11 `TARGETS` or
/// `XdndTypeList` property to bound atom lookup work and memory.
pub const MAX_TARGETS_ATOMS: usize = 256;

/// Maximum total size of an incoming X11 selection transfer (64 MiB).
pub const MAX_SELECTION_BYTES: usize = 64 * 1024 * 1024;

/// `long_length` (in 32-bit units) passed to `GetProperty` for incoming X11
/// selection payloads so a hostile X11 owner cannot force unbounded allocation.
pub const MAX_SELECTION_LONG_LENGTH: u32 = (MAX_SELECTION_BYTES / 4) as u32;

/// Pending incoming selection requests older than this are pruned so a hung
/// X11 selection owner cannot leak `OwnedX11Window` + `OwnedFd` indefinitely.
pub const PENDING_TRANSFER_TIMEOUT: Duration = Duration::from_secs(10);

/// Active incoming or outgoing transfers with no read/write/INCR progress for
/// this long are aborted so a stalled X11 or Wayland peer cannot hang a paste
/// indefinitely.
pub const TRANSFER_IDLE_TIMEOUT: Duration = Duration::from_secs(10);

/// Typestate machines for X11 selection ownership, `SelectionNotify` decoding,
/// and outgoing/incoming INCR transfers.
///
/// Attempting to flush another chunk after `IncrFinalZeroSent` does not compile:
///
/// ```compile_fail,E0599
/// use smithay::xwayland::xwm::selection_machine::outgoing::IncrFinalZeroSent;
/// fn illegal(s: IncrFinalZeroSent<'_>) {
///     let _ = s.on_read_eof();
/// }
/// ```
#[allow(missing_docs)]
pub mod selection_machine {
    #![deny(clippy::wildcard_enum_match_arm)]

    use x11rb::protocol::xproto::{Atom, AtomEnum, Window as X11Window};

    /// Typed owner of an X11 selection (eliminates the `owner`-overwrite bug where
    /// clearing our own Wayland proxy erroneously emitted `cleared_selection`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SelectionOwner {
        None,
        X11Client { owner: X11Window, timestamp: u32 },
        WaylandProxy { timestamp: u32 },
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum OwnerTransition {
        BecameX11Client { owner: X11Window },
        ClearedFromX11Client,
        BecameWaylandProxy,
        Unchanged,
    }

    impl SelectionOwner {
        pub fn on_xfixes_notify(
            &mut self,
            new_owner: X11Window,
            proxy_window: X11Window,
            timestamp: u32,
        ) -> OwnerTransition {
            let prev = *self;
            if new_owner == x11rb::NONE {
                *self = SelectionOwner::None;
                match prev {
                    SelectionOwner::X11Client { .. } => OwnerTransition::ClearedFromX11Client,
                    SelectionOwner::WaylandProxy { .. } | SelectionOwner::None => OwnerTransition::Unchanged,
                }
            } else if new_owner == proxy_window {
                *self = SelectionOwner::WaylandProxy { timestamp };
                match prev {
                    SelectionOwner::WaylandProxy { .. } => OwnerTransition::Unchanged,
                    SelectionOwner::None | SelectionOwner::X11Client { .. } => {
                        OwnerTransition::BecameWaylandProxy
                    }
                }
            } else {
                *self = SelectionOwner::X11Client {
                    owner: new_owner,
                    timestamp,
                };
                OwnerTransition::BecameX11Client { owner: new_owner }
            }
        }

        pub fn raw_owner(&self, proxy_window: X11Window) -> X11Window {
            match *self {
                SelectionOwner::None => x11rb::NONE,
                SelectionOwner::X11Client { owner, .. } => owner,
                SelectionOwner::WaylandProxy { .. } => proxy_window,
            }
        }

        pub fn is_wayland_proxy(&self) -> bool {
            matches!(self, SelectionOwner::WaylandProxy { .. })
        }

        pub fn timestamp(&self) -> u32 {
            match *self {
                SelectionOwner::None => x11rb::CURRENT_TIME,
                SelectionOwner::X11Client { timestamp, .. }
                | SelectionOwner::WaylandProxy { timestamp } => timestamp,
            }
        }
    }

    /// Strict ICCCM §2.2 decoding of `SelectionNotify`: refused conversion is
    /// signaled by `property == NONE`, never `target == NONE`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SelectionNotifyKind {
        Refused,
        Data { property: Atom, target: Atom },
    }

    impl SelectionNotifyKind {
        pub fn decode(property: Atom, target: Atom) -> Self {
            if property == AtomEnum::NONE.into() {
                Self::Refused
            } else {
                Self::Data { property, target }
            }
        }
    }

    /// ICCCM §2.2: if a requestor passes `property == NONE`, the target atom is
    /// used as the destination property name.
    pub fn effective_request_property(property: Atom, target: Atom) -> Atom {
        if property == AtomEnum::NONE.into() {
            target
        } else {
            property
        }
    }

    /// Typestate for an outgoing (Wayland → X11) selection transfer.
    ///
    /// Makes sending a duplicate 0-byte INCR terminator or double `SelectionNotify`
    /// unrepresentable.
    pub mod outgoing {
        #![deny(clippy::wildcard_enum_match_arm)]

        #[derive(Debug, Default)]
        pub struct OutgoingCtx {
            pub eof_reached: bool,
        }

        aizome_typestate::machine! {
            #[derive(Debug)]
            pub struct OutgoingPhase over OutgoingCtx {
                #[derive(Debug, Clone, Copy, PartialEq, Eq)]
                stored(Copy) OutgoingPhaseState;
                typed OutgoingPhaseAny;
                states {
                    /// Reading bytes into buffer before deciding direct vs INCR.
                    ReadingDirect,
                    /// INCR active; a property chunk (or initial INCR marker) is currently
                    /// set on the requestor and we are waiting for `PropertyNotify(DELETE)`.
                    IncrWaitingDelete,
                    /// INCR active; requestor deleted the previous chunk and is ready for
                    /// the next chunk as soon as bytes (or EOF) are available.
                    IncrReadyToWrite,
                    /// INCR active; the single final 0-byte chunk has been written; next
                    /// `PropertyNotify(DELETE)` closes the transfer with no second write.
                    IncrFinalZeroSent,
                    /// Terminal state.
                    Closed,
                }
                branches {
                    ReadBranch = ReadingDirect | IncrWaitingDelete | IncrReadyToWrite | IncrFinalZeroSent | Closed;
                    DeleteBranch = IncrWaitingDelete | IncrReadyToWrite | IncrFinalZeroSent | Closed;
                }
                with_typed(pub);
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum OutgoingStep {
            /// Buffer more bytes from fd.
            ContinueReading,
            /// Pause polling the fd (backpressure) until `PropertyNotify(DELETE)`
            /// drains our buffered chunk.
            PauseReading,
            /// Send `INCR` property + `SelectionNotify(success=true)` and subscribe to `PROPERTY_CHANGE`.
            StartIncr,
            /// Flush up to `INCR_CHUNK_SIZE` bytes (non-empty) right now.
            FlushChunk,
            /// Flush the single final 0-byte terminator chunk right now.
            FlushFinalZero,
            /// Direct (non-INCR) EOF: flush buffer + `SelectionNotify(success=true)` + close.
            FinishDirect,
            /// Transfer is completely finished; remove from map & loop.
            Close,
            /// Wait for requestor's `PropertyNotify(DELETE)` (stop polling fd if EOF).
            WaitForDelete { stop_reading: bool },
        }

        impl<'s> ReadingDirect<'s> {
            pub fn on_bytes(self, buffered_len: usize, chunk_size: usize) -> (ReadBranch<'s>, OutgoingStep) {
                if buffered_len >= chunk_size {
                    (
                        ReadBranch::IncrWaitingDelete(IncrWaitingDelete::enter(self.ctx, ())),
                        OutgoingStep::StartIncr,
                    )
                } else {
                    (ReadBranch::ReadingDirect(self), OutgoingStep::ContinueReading)
                }
            }

            pub fn on_read_eof(self) -> (ReadBranch<'s>, OutgoingStep) {
                self.ctx.eof_reached = true;
                (
                    ReadBranch::Closed(Closed::enter(self.ctx, ())),
                    OutgoingStep::FinishDirect,
                )
            }
        }

        impl<'s> IncrWaitingDelete<'s> {
            pub fn on_bytes(self, buffered_len: usize, chunk_size: usize) -> (ReadBranch<'s>, OutgoingStep) {
                let step = if buffered_len >= chunk_size {
                    OutgoingStep::PauseReading
                } else {
                    OutgoingStep::ContinueReading
                };
                (ReadBranch::IncrWaitingDelete(self), step)
            }

            pub fn on_read_eof(self) -> (ReadBranch<'s>, OutgoingStep) {
                self.ctx.eof_reached = true;
                (
                    ReadBranch::IncrWaitingDelete(self),
                    OutgoingStep::WaitForDelete { stop_reading: true },
                )
            }

            pub fn on_property_deleted(self, buffered_len: usize) -> (DeleteBranch<'s>, OutgoingStep) {
                if buffered_len > 0 {
                    (
                        DeleteBranch::IncrWaitingDelete(self),
                        OutgoingStep::FlushChunk,
                    )
                } else if self.ctx.eof_reached {
                    (
                        DeleteBranch::IncrFinalZeroSent(IncrFinalZeroSent::enter(self.ctx, ())),
                        OutgoingStep::FlushFinalZero,
                    )
                } else {
                    (
                        DeleteBranch::IncrReadyToWrite(IncrReadyToWrite::enter(self.ctx, ())),
                        OutgoingStep::ContinueReading,
                    )
                }
            }
        }

        impl<'s> IncrReadyToWrite<'s> {
            pub fn on_bytes(self, buffered_len: usize) -> (ReadBranch<'s>, OutgoingStep) {
                if buffered_len > 0 {
                    (
                        ReadBranch::IncrWaitingDelete(IncrWaitingDelete::enter(self.ctx, ())),
                        OutgoingStep::FlushChunk,
                    )
                } else {
                    (ReadBranch::IncrReadyToWrite(self), OutgoingStep::ContinueReading)
                }
            }

            pub fn on_read_eof(self, buffered_len: usize) -> (ReadBranch<'s>, OutgoingStep) {
                self.ctx.eof_reached = true;
                if buffered_len > 0 {
                    (
                        ReadBranch::IncrWaitingDelete(IncrWaitingDelete::enter(self.ctx, ())),
                        OutgoingStep::FlushChunk,
                    )
                } else {
                    (
                        ReadBranch::IncrFinalZeroSent(IncrFinalZeroSent::enter(self.ctx, ())),
                        OutgoingStep::FlushFinalZero,
                    )
                }
            }
        }

        impl<'s> IncrFinalZeroSent<'s> {
            /// Requestor deleted the 0-byte terminator: transfer is done, NEVER flush again.
            pub fn on_property_deleted(self) -> (DeleteBranch<'s>, OutgoingStep) {
                (DeleteBranch::Closed(Closed::enter(self.ctx, ())), OutgoingStep::Close)
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::outgoing::*;
        use super::*;

        #[test]
        fn clearing_wayland_proxy_never_emits_cleared_from_x11() {
            let mut owner = SelectionOwner::None;
            let proxy = 0x10;
            assert_eq!(
                owner.on_xfixes_notify(proxy, proxy, 1),
                OwnerTransition::BecameWaylandProxy
            );
            assert_eq!(
                owner.on_xfixes_notify(x11rb::NONE, proxy, 2),
                OwnerTransition::Unchanged
            );
            assert_eq!(
                owner.on_xfixes_notify(0x20, proxy, 3),
                OwnerTransition::BecameX11Client { owner: 0x20 }
            );
            assert_eq!(
                owner.on_xfixes_notify(x11rb::NONE, proxy, 4),
                OwnerTransition::ClearedFromX11Client
            );
        }

        #[test]
        fn exact_chunk_multiple_sends_exactly_one_zero_terminator() {
            let mut m = OutgoingPhase::new(OutgoingCtx::default());
            // 64 KiB read -> StartIncr
            let step = m.with_typed(|st| match st {
                OutgoingPhaseAny::ReadingDirect(s) => {
                    let (n, step) = s.on_bytes(65536, 65536);
                    (n.into(), step)
                }
                OutgoingPhaseAny::IncrWaitingDelete(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrReadyToWrite(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrFinalZeroSent(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::Closed(s) => (s.into(), OutgoingStep::Close),
            });
            assert_eq!(step, OutgoingStep::StartIncr);

            // Requestor deletes INCR property -> flush 64 KiB chunk (buffer becomes empty)
            let step = m.with_typed(|st| match st {
                OutgoingPhaseAny::IncrWaitingDelete(s) => {
                    let (n, step) = s.on_property_deleted(65536);
                    (n.into(), step)
                }
                OutgoingPhaseAny::ReadingDirect(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrReadyToWrite(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrFinalZeroSent(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::Closed(s) => (s.into(), OutgoingStep::Close),
            });
            assert_eq!(step, OutgoingStep::FlushChunk);

            // Requestor deletes chunk while buffer is empty & not EOF -> IncrReadyToWrite
            let step = m.with_typed(|st| match st {
                OutgoingPhaseAny::IncrWaitingDelete(s) => {
                    let (n, step) = s.on_property_deleted(0);
                    (n.into(), step)
                }
                OutgoingPhaseAny::ReadingDirect(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrReadyToWrite(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrFinalZeroSent(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::Closed(s) => (s.into(), OutgoingStep::Close),
            });
            assert_eq!(step, OutgoingStep::ContinueReading);

            // EOF arrives with 0 bytes left -> FlushFinalZero -> IncrFinalZeroSent
            let step = m.with_typed(|st| match st {
                OutgoingPhaseAny::IncrReadyToWrite(s) => {
                    let (n, step) = s.on_read_eof(0);
                    (n.into(), step)
                }
                OutgoingPhaseAny::ReadingDirect(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrWaitingDelete(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrFinalZeroSent(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::Closed(s) => (s.into(), OutgoingStep::Close),
            });
            assert_eq!(step, OutgoingStep::FlushFinalZero);

            // Requestor deletes final 0-byte chunk -> Close (NEVER a second FlushFinalZero!)
            let step = m.with_typed(|st| match st {
                OutgoingPhaseAny::IncrFinalZeroSent(s) => {
                    let (n, step) = s.on_property_deleted();
                    (n.into(), step)
                }
                OutgoingPhaseAny::ReadingDirect(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrWaitingDelete(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrReadyToWrite(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::Closed(s) => (s.into(), OutgoingStep::Close),
            });
            assert_eq!(step, OutgoingStep::Close);
            assert_eq!(*m.stored(), OutgoingPhaseState::Closed(()));
        }

        #[test]
        fn outgoing_incr_pauses_reading_when_chunk_buffered() {
            let mut m = OutgoingPhase::new(OutgoingCtx::default());
            let step = m.with_typed(|st| match st {
                OutgoingPhaseAny::ReadingDirect(s) => {
                    let (n, step) = s.on_bytes(65536, 65536);
                    (n.into(), step)
                }
                OutgoingPhaseAny::IncrWaitingDelete(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrReadyToWrite(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrFinalZeroSent(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::Closed(s) => (s.into(), OutgoingStep::Close),
            });
            assert_eq!(step, OutgoingStep::StartIncr);

            // While waiting for DELETE, reading up to 1 chunk pauses further fd polling.
            let step = m.with_typed(|st| match st {
                OutgoingPhaseAny::IncrWaitingDelete(s) => {
                    let (n, step) = s.on_bytes(32768, 65536);
                    (n.into(), step)
                }
                OutgoingPhaseAny::ReadingDirect(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrReadyToWrite(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrFinalZeroSent(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::Closed(s) => (s.into(), OutgoingStep::Close),
            });
            assert_eq!(step, OutgoingStep::ContinueReading);

            let step = m.with_typed(|st| match st {
                OutgoingPhaseAny::IncrWaitingDelete(s) => {
                    let (n, step) = s.on_bytes(65536, 65536);
                    (n.into(), step)
                }
                OutgoingPhaseAny::ReadingDirect(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrReadyToWrite(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::IncrFinalZeroSent(s) => (s.into(), OutgoingStep::Close),
                OutgoingPhaseAny::Closed(s) => (s.into(), OutgoingStep::Close),
            });
            assert_eq!(step, OutgoingStep::PauseReading);
        }

        #[test]
        fn selection_notify_refused_is_decoded_from_property_none() {
            assert_eq!(
                SelectionNotifyKind::decode(AtomEnum::NONE.into(), 42),
                SelectionNotifyKind::Refused
            );
            assert_eq!(
                SelectionNotifyKind::decode(99, 42),
                SelectionNotifyKind::Data {
                    property: 99,
                    target: 42
                }
            );
        }
    }
}

pub use self::selection_machine::{
    OwnerTransition, SelectionNotifyKind, SelectionOwner, effective_request_property,
    outgoing::{OutgoingCtx, OutgoingPhase, OutgoingPhaseAny, OutgoingPhaseState, OutgoingStep},
};

#[derive(Debug)]
pub struct PendingTransfer {
    pub window: OwnedX11Window,
    pub fd: OwnedFd,
    pub created_at: Instant,
}

impl PendingTransfer {
    pub fn new(window: OwnedX11Window, fd: OwnedFd) -> Self {
        Self {
            window,
            fd,
            created_at: Instant::now(),
        }
    }
}

#[derive(Debug)]
pub struct XWmSelection {
    pub atom: Atom,

    pub conn: Arc<RustConnection>,
    pub atoms: Atoms,
    pub window: OwnedX11Window,
    pub owner_state: SelectionOwner,
    /// Tracks whether the Wayland side currently wants us to hold X11 selection
    /// ownership, even before the async `XFixesSelectionNotify` round-trip arrives.
    pub proxy_requested: bool,
    pub mime_types: Vec<String>,
    /// Maps each advertised Wayland MIME type back to the exact X11 target atom
    /// the current X11 selection owner offered (e.g. literal `text/plain` vs
    /// `TEXT`, or `text/plain;charset=utf-8` vs `UTF8_STRING`).
    pub offered_atoms: HashMap<String, Atom>,

    pub pending_transfers: Arc<Mutex<HashMap<X11Window, PendingTransfer>>>,
    pub incoming: HashMap<X11Window, IncomingTransfer>,
    pub outgoing: HashMap<X11Window, OutgoingTransfer>,
}

pub struct IncomingTransfer {
    pub token: Option<RegistrationToken>,
    pub window: OwnedX11Window,

    pub incr: bool,
    pub source_data: VecDeque<u8>,
    pub total_bytes: usize,
    pub latin1_to_utf8: bool,
    pub incr_done: bool,
    pub last_activity: Instant,
}

impl fmt::Debug for IncomingTransfer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IncomingTransfer")
            .field("token", &self.token)
            .field("window", &self.window)
            .field("incr", &self.incr)
            .field("source_data_len", &self.source_data.len())
            .field("total_bytes", &self.total_bytes)
            .field("latin1_to_utf8", &self.latin1_to_utf8)
            .field("incr_done", &self.incr_done)
            .finish()
    }
}

impl IncomingTransfer {
    /// Appends a received X11 property payload, enforcing `MAX_SELECTION_BYTES`
    /// and transcoding ISO-8859-1 `STRING` payloads to UTF-8 when requested.
    ///
    /// Returns `false` if the transfer exceeded `MAX_SELECTION_BYTES` and must be
    /// aborted.
    pub fn read_selection_prop(&mut self, reply: GetPropertyReply) -> bool {
        self.last_activity = Instant::now();
        if reply.bytes_after > 0 {
            warn!(
                bytes_after = reply.bytes_after,
                "Incoming X11 selection property exceeded maximum size; aborting transfer"
            );
            return false;
        }
        let added = reply.value.len();
        if self.total_bytes.saturating_add(added) > MAX_SELECTION_BYTES {
            warn!(
                total_bytes = self.total_bytes,
                added,
                max = MAX_SELECTION_BYTES,
                "Incoming X11 selection transfer exceeded size cap; aborting transfer"
            );
            return false;
        }
        self.total_bytes += added;
        if self.latin1_to_utf8 && reply.value.iter().any(|&b| b >= 0x80) {
            let mut buf = [0u8; 4];
            for &b in &reply.value {
                if b < 0x80 {
                    self.source_data.push_back(b);
                } else {
                    let s = (b as char).encode_utf8(&mut buf);
                    self.source_data.extend(s.as_bytes());
                }
            }
        } else {
            self.source_data.extend(&reply.value);
        }
        true
    }

    pub fn write_selection(&mut self, fd: BorrowedFd<'_>) -> std::io::Result<bool> {
        if self.source_data.is_empty() {
            return Ok(true);
        }

        let (head, _) = self.source_data.as_slices();
        match rustix::io::write(fd, head) {
            Ok(len) => {
                if len > 0 {
                    self.last_activity = Instant::now();
                }
                self.source_data.drain(..len);
                Ok(self.source_data.is_empty())
            }
            Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => Ok(false),
            Err(err) => Err(std::io::Error::from(err)),
        }
    }

    pub fn destroy<D>(mut self, handle: &LoopHandle<'_, D>) {
        if let Some(token) = self.token.take() {
            handle.remove(token);
        }
    }
}

impl Drop for IncomingTransfer {
    fn drop(&mut self) {
        if self.token.is_some() {
            tracing::warn!(
                ?self,
                "IncomingTransfer freed before being removed from EventLoop"
            );
        }
    }
}

pub struct OutgoingTransfer {
    pub conn: Arc<RustConnection>,
    pub token: Option<RegistrationToken>,

    pub phase: OutgoingPhase,
    pub source_data: VecDeque<u8>,
    pub request: SelectionRequestEvent,
    pub property: Atom,
    pub utf8_to_latin1: bool,
    pending_utf8: [u8; 4],
    pending_utf8_len: usize,
    pub last_activity: Instant,
}

impl fmt::Debug for OutgoingTransfer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutgoingTransfer")
            .field("conn", &"...")
            .field("token", &self.token)
            .field("phase", &self.phase)
            .field("source_data_len", &self.source_data.len())
            .field("request", &self.request)
            .field("property", &self.property)
            .field("utf8_to_latin1", &self.utf8_to_latin1)
            .finish()
    }
}

impl OutgoingTransfer {
    pub fn new(conn: Arc<RustConnection>, request: SelectionRequestEvent) -> Self {
        let property = effective_request_property(request.property, request.target);
        let utf8_to_latin1 = request.target == Atom::from(AtomEnum::STRING);
        Self {
            conn,
            token: None,
            phase: OutgoingPhase::new(OutgoingCtx::default()),
            source_data: VecDeque::new(),
            request,
            property,
            utf8_to_latin1,
            pending_utf8: [0; 4],
            pending_utf8_len: 0,
            last_activity: Instant::now(),
        }
    }

    pub fn push_bytes(&mut self, chunk: &[u8]) {
        if !self.utf8_to_latin1 {
            self.source_data.extend(chunk);
            return;
        }
        // Fast path: pure ASCII with no buffered incomplete UTF-8 sequence.
        if self.pending_utf8_len == 0 && chunk.is_ascii() {
            self.source_data.extend(chunk);
            return;
        }
        let mut combined = Vec::with_capacity(self.pending_utf8_len + chunk.len());
        combined.extend_from_slice(&self.pending_utf8[..self.pending_utf8_len]);
        combined.extend_from_slice(chunk);
        self.pending_utf8_len = 0;

        let mut slice = combined.as_slice();
        while !slice.is_empty() {
            match std::str::from_utf8(slice) {
                Ok(valid) => {
                    for ch in valid.chars() {
                        let code = ch as u32;
                        self.source_data.push_back(if code <= 0xFF { code as u8 } else { b'?' });
                    }
                    break;
                }
                Err(err) => {
                    let valid = &slice[..err.valid_up_to()];
                    // SAFETY: `valid_up_to()` guarantees valid UTF-8 prefix.
                    for ch in std::str::from_utf8(valid).unwrap().chars() {
                        let code = ch as u32;
                        self.source_data.push_back(if code <= 0xFF { code as u8 } else { b'?' });
                    }
                    slice = &slice[err.valid_up_to()..];
                    match err.error_len() {
                        Some(invalid_len) => {
                            self.source_data.push_back(b'?');
                            slice = &slice[invalid_len..];
                        }
                        None => {
                            // Incomplete UTF-8 sequence at end of chunk; save up to 3 bytes.
                            let n = slice.len().min(self.pending_utf8.len());
                            self.pending_utf8[..n].copy_from_slice(&slice[..n]);
                            self.pending_utf8_len = n;
                            break;
                        }
                    }
                }
            }
        }
    }

    pub fn flush_pending_utf8_eof(&mut self) {
        if self.pending_utf8_len > 0 {
            self.source_data.push_back(b'?');
            self.pending_utf8_len = 0;
        }
    }

    pub fn is_incr(&self) -> bool {
        !matches!(
            self.phase.stored(),
            OutgoingPhaseState::ReadingDirect(()) | OutgoingPhaseState::Closed(())
        )
    }

    /// Whether the outgoing pipe reader should be enabled to prefetch the next
    /// chunk (bounded to one `INCR_CHUNK_SIZE` ahead for true backpressure).
    pub fn needs_more_data(&self) -> bool {
        !self.phase.ctx().eof_reached && self.source_data.len() < INCR_CHUNK_SIZE
    }

    pub fn flush_data(&mut self) -> Result<usize, ReplyOrIdError> {
        let len = std::cmp::min(self.source_data.len(), INCR_CHUNK_SIZE);
        {
            let data = self.source_data.make_contiguous();
            self.conn.change_property8(
                PropMode::REPLACE,
                self.request.requestor,
                self.property,
                self.request.target,
                &data[..len],
            )?;
        }
        self.source_data.drain(..len);
        self.conn.flush()?;

        Ok(self.source_data.len())
    }

    /// Flush a 0-byte INCR terminator chunk.
    pub fn flush_zero_terminator(&mut self) -> Result<(), ReplyOrIdError> {
        self.conn.change_property8(
            PropMode::REPLACE,
            self.request.requestor,
            self.property,
            self.request.target,
            &[],
        )?;
        self.conn.flush()?;
        Ok(())
    }

    /// Subscribe to `PROPERTY_CHANGE` on `request.requestor` while preserving any
    /// existing event mask so `InputOnly` and child clipboard requestors (GTK/Qt/xclip)
    /// deliver `PropertyNotify(DELETE)` during outgoing INCR transfers.
    fn subscribe_requestor_property_change(&self) -> Result<(), ReplyOrIdError> {
        let existing_mask = self
            .conn
            .get_window_attributes(self.request.requestor)?
            .reply_unchecked()?
            .map(|attr| attr.your_event_mask)
            .unwrap_or(EventMask::NO_EVENT);
        if !existing_mask.contains(EventMask::PROPERTY_CHANGE) {
            self.conn.change_window_attributes(
                self.request.requestor,
                &ChangeWindowAttributesAux::new()
                    .event_mask(existing_mask | EventMask::PROPERTY_CHANGE),
            )?;
        }
        Ok(())
    }

    pub fn on_property_deleted(&mut self) -> Result<bool, ReplyOrIdError> {
        let buffered = self.source_data.len();
        let step = self.phase.with_typed(|st| match st {
            OutgoingPhaseAny::IncrWaitingDelete(s) => {
                let (next, step) = s.on_property_deleted(buffered);
                (next.into(), step)
            }
            OutgoingPhaseAny::IncrFinalZeroSent(s) => {
                let (next, step) = s.on_property_deleted();
                (next.into(), step)
            }
            OutgoingPhaseAny::ReadingDirect(s) => (s.into(), OutgoingStep::ContinueReading),
            OutgoingPhaseAny::IncrReadyToWrite(s) => (s.into(), OutgoingStep::ContinueReading),
            OutgoingPhaseAny::Closed(s) => (s.into(), OutgoingStep::Close),
        });

        match step {
            OutgoingStep::FlushChunk => {
                let remaining = self.flush_data()?;
                trace!(
                    requestor = self.request.requestor,
                    remaining,
                    "Sent outgoing INCR chunk on PropertyNotify(DELETE)"
                );
                Ok(false)
            }
            OutgoingStep::FlushFinalZero => {
                self.flush_zero_terminator()?;
                trace!(
                    requestor = self.request.requestor,
                    "Sent final 0-byte INCR terminator"
                );
                Ok(false)
            }
            OutgoingStep::Close => Ok(true),
            OutgoingStep::ContinueReading
            | OutgoingStep::PauseReading
            | OutgoingStep::StartIncr
            | OutgoingStep::FinishDirect
            | OutgoingStep::WaitForDelete { .. } => Ok(false),
        }
    }

    pub fn destroy<D>(mut self, handle: &LoopHandle<'_, D>) {
        if let Some(token) = self.token.take() {
            handle.remove(token);
        }
    }
}

impl Drop for OutgoingTransfer {
    fn drop(&mut self) {
        if self.token.is_some() {
            tracing::warn!(
                ?self,
                "OutgoingTransfer freed before being removed from EventLoop"
            );
        }
    }
}

impl XWmSelection {
    pub fn new(
        conn: &Arc<RustConnection>,
        screen: &Screen,
        atoms: &Atoms,
        atom: Atom,
    ) -> Result<Self, ReplyOrIdError> {
        let window = conn.generate_id()?;
        conn.create_window(
            screen.root_depth,
            window,
            screen.root,
            0,
            0,
            10,
            10,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;

        if atom == atoms.CLIPBOARD {
            conn.set_selection_owner(window, atoms.CLIPBOARD_MANAGER, x11rb::CURRENT_TIME)?;
        }
        conn.xfixes_select_selection_input(
            window,
            atom,
            SelectionEventMask::SET_SELECTION_OWNER
                | SelectionEventMask::SELECTION_WINDOW_DESTROY
                | SelectionEventMask::SELECTION_CLIENT_CLOSE,
        )?;
        conn.flush()?;

        debug!(
            selection_window = ?window,
            ?atom,
            "Selection init",
        );

        Ok(XWmSelection {
            atom,
            conn: conn.clone(),
            atoms: *atoms,
            window: OwnedX11Window::new(window, conn),
            owner_state: SelectionOwner::None,
            proxy_requested: false,
            mime_types: Vec::new(),
            offered_atoms: HashMap::new(),
            pending_transfers: Arc::new(Mutex::new(HashMap::new())),
            incoming: HashMap::new(),
            outgoing: HashMap::new(),
        })
    }

    pub fn owner(&self) -> X11Window {
        self.owner_state.raw_owner(*self.window)
    }

    pub fn timestamp(&self) -> u32 {
        self.owner_state.timestamp()
    }

    pub fn prune_expired_pending(&self) {
        let now = Instant::now();
        let mut pending = self.pending_transfers.lock().unwrap();
        pending.retain(|_, p| now.saturating_duration_since(p.created_at) < PENDING_TRANSFER_TIMEOUT);
    }

    /// Abort all pending and in-flight incoming transfers (e.g. when the X11
    /// selection owner dies or changes mid-INCR), closing their Wayland fds so
    /// readers unblock with EOF immediately.
    pub fn abort_incoming<D>(&mut self, loop_handle: &LoopHandle<'_, D>) {
        for (_, transfer) in self.incoming.drain() {
            transfer.destroy(loop_handle);
        }
        self.pending_transfers.lock().unwrap().clear();
    }

    /// Abort any pending, incoming, or outgoing transfer that has made no
    /// progress for `timeout`. Returns the earliest remaining deadline, if any.
    pub fn prune_stalled_transfers<D>(
        &mut self,
        loop_handle: &LoopHandle<'_, D>,
        now: Instant,
        timeout: Duration,
    ) -> Option<Instant> {
        let mut next_deadline: Option<Instant> = None;
        let mut record_deadline = |at: Instant| {
            let deadline = at + timeout;
            next_deadline = Some(match next_deadline {
                Some(prev) => prev.min(deadline),
                None => deadline,
            });
        };

        {
            let mut pending = self.pending_transfers.lock().unwrap();
            pending.retain(|win, p| {
                if now.saturating_duration_since(p.created_at) >= PENDING_TRANSFER_TIMEOUT {
                    debug!(requestor = win, "Aborting timed-out pending X11 selection transfer");
                    false
                } else {
                    record_deadline(p.created_at);
                    true
                }
            });
        }

        let expired_in: Vec<X11Window> = self
            .incoming
            .iter()
            .filter_map(|(&win, t)| {
                if now.saturating_duration_since(t.last_activity) >= timeout {
                    Some(win)
                } else {
                    record_deadline(t.last_activity);
                    None
                }
            })
            .collect();
        for win in expired_in {
            if let Some(transfer) = self.incoming.remove(&win) {
                debug!(requestor = win, "Aborting stalled incoming X11 selection transfer");
                transfer.destroy(loop_handle);
            }
        }

        let expired_out: Vec<X11Window> = self
            .outgoing
            .iter()
            .filter_map(|(&win, t)| {
                if now.saturating_duration_since(t.last_activity) >= timeout {
                    Some(win)
                } else {
                    record_deadline(t.last_activity);
                    None
                }
            })
            .collect();
        for win in expired_out {
            if let Some(mut transfer) = self.outgoing.remove(&win) {
                debug!(
                    requestor = transfer.request.requestor,
                    incr = transfer.is_incr(),
                    "Aborting stalled outgoing Wayland->X11 selection transfer"
                );
                if transfer.is_incr() {
                    let _ = transfer.flush_zero_terminator();
                } else {
                    let _ = send_selection_notify_resp(&transfer.conn, &transfer.request, false);
                }
                transfer.destroy(loop_handle);
            }
        }

        next_deadline
    }

    pub fn next_transfer_deadline(&self, timeout: Duration) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let mut bump = |d: Instant| {
            next = Some(match next {
                Some(prev) => prev.min(d),
                None => d,
            });
        };
        for p in self.pending_transfers.lock().unwrap().values() {
            bump(p.created_at + PENDING_TRANSFER_TIMEOUT);
        }
        for t in self.incoming.values() {
            bump(t.last_activity + timeout);
        }
        for t in self.outgoing.values() {
            bump(t.last_activity + timeout);
        }
        next
    }

    pub fn destroy_all<D>(&mut self, loop_handle: &LoopHandle<'_, D>) {
        for (_, transfer) in self.incoming.drain() {
            transfer.destroy(loop_handle);
        }
        for (_, transfer) in self.outgoing.drain() {
            transfer.destroy(loop_handle);
        }
        self.pending_transfers.lock().unwrap().clear();
    }

    pub fn window_destroyed<D>(&mut self, window: &X11Window, loop_handle: &LoopHandle<'_, D>) -> bool {
        (if let Some(transfer) = self.incoming.remove(window) {
            transfer.destroy(loop_handle);
            true
        } else {
            false
        }) || (if let Some(transfer) = self.outgoing.remove(window) {
            transfer.destroy(loop_handle);
            true
        } else {
            false
        }) || self.pending_transfers.lock().unwrap().remove(window).is_some()
    }

    pub fn has_window(&self, window: &X11Window) -> bool {
        self.window == *window
            || self.incoming.contains_key(window)
            || self.pending_transfers.lock().unwrap().contains_key(window)
    }

    pub fn type_(&self) -> Option<SelectionTarget> {
        match self.atom {
            x if x == self.atoms.CLIPBOARD => Some(SelectionTarget::Clipboard),
            x if x == self.atoms.PRIMARY => Some(SelectionTarget::Primary),
            _ => None,
        }
    }
}

pub enum OutgoingAction {
    Done,
    DoneReading,
    PauseReading,
    WaitForReadable,
}

pub fn read_selection_callback(
    conn: &RustConnection,
    atoms: &Atoms,
    fd: BorrowedFd<'_>,
    transfer: &mut OutgoingTransfer,
) -> Result<OutgoingAction, ReplyOrIdError> {
    let mut buf = [0; INCR_CHUNK_SIZE];
    let len = match rustix::io::read(fd, &mut buf) {
        Ok(len) => len,
        Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => {
            return Ok(OutgoingAction::WaitForReadable);
        }
        Err(_) => {
            debug!(
                requestor = transfer.request.requestor,
                "File descriptor error, aborting transfer."
            );
            if transfer.is_incr() {
                let _ = transfer.flush_zero_terminator();
            } else {
                send_selection_notify_resp(conn, &transfer.request, false)?;
            }
            return Ok(OutgoingAction::Done);
        }
    };
    trace!(
        requestor = transfer.request.requestor,
        "Transfer became readable, read {} bytes", len
    );
    transfer.last_activity = Instant::now();

    if len > 0 {
        transfer.push_bytes(&buf[..len]);
        let buffered = transfer.source_data.len();
        let step = transfer.phase.with_typed(|st| match st {
            OutgoingPhaseAny::ReadingDirect(s) => {
                let (next, step) = s.on_bytes(buffered, INCR_CHUNK_SIZE);
                (next.into(), step)
            }
            OutgoingPhaseAny::IncrWaitingDelete(s) => {
                let (next, step) = s.on_bytes(buffered, INCR_CHUNK_SIZE);
                (next.into(), step)
            }
            OutgoingPhaseAny::IncrReadyToWrite(s) => {
                let (next, step) = s.on_bytes(buffered);
                (next.into(), step)
            }
            OutgoingPhaseAny::IncrFinalZeroSent(s) => (s.into(), OutgoingStep::Close),
            OutgoingPhaseAny::Closed(s) => (s.into(), OutgoingStep::Close),
        });
        match step {
            OutgoingStep::StartIncr => {
                trace!(
                    requestor = transfer.request.requestor,
                    "Transfer became incremental"
                );
                transfer.subscribe_requestor_property_change()?;
                conn.change_property32(
                    PropMode::REPLACE,
                    transfer.request.requestor,
                    transfer.property,
                    atoms.INCR,
                    &[INCR_CHUNK_SIZE as u32],
                )?;
                conn.flush()?;
                send_selection_notify_resp(conn, &transfer.request, true)?;
                // A full chunk is already buffered; pause reading until the
                // requestor deletes the INCR property so backpressure flows
                // naturally to the Wayland sender across arbitrarily large transfers.
                return Ok(OutgoingAction::PauseReading);
            }
            OutgoingStep::FlushChunk => {
                let remaining = transfer.flush_data()?;
                trace!(
                    requestor = transfer.request.requestor,
                    remaining,
                    "Send data chunk"
                );
                return Ok(if remaining >= INCR_CHUNK_SIZE {
                    OutgoingAction::PauseReading
                } else {
                    OutgoingAction::WaitForReadable
                });
            }
            OutgoingStep::ContinueReading => return Ok(OutgoingAction::WaitForReadable),
            OutgoingStep::PauseReading => return Ok(OutgoingAction::PauseReading),
            OutgoingStep::FlushFinalZero
            | OutgoingStep::FinishDirect
            | OutgoingStep::Close
            | OutgoingStep::WaitForDelete { .. } => return Ok(OutgoingAction::DoneReading),
        }
    } else {
        transfer.flush_pending_utf8_eof();
        let buffered = transfer.source_data.len();
        let step = transfer.phase.with_typed(|st| match st {
            OutgoingPhaseAny::ReadingDirect(s) => {
                let (next, step) = s.on_read_eof();
                (next.into(), step)
            }
            OutgoingPhaseAny::IncrWaitingDelete(s) => {
                let (next, step) = s.on_read_eof();
                (next.into(), step)
            }
            OutgoingPhaseAny::IncrReadyToWrite(s) => {
                let (next, step) = s.on_read_eof(buffered);
                (next.into(), step)
            }
            OutgoingPhaseAny::IncrFinalZeroSent(s) => (s.into(), OutgoingStep::WaitForDelete { stop_reading: true }),
            OutgoingPhaseAny::Closed(s) => (s.into(), OutgoingStep::Close),
        });
        match step {
            OutgoingStep::FinishDirect => {
                let remaining = transfer.flush_data()?;
                debug!(
                    requestor = transfer.request.requestor,
                    remaining,
                    "Non-Incr transfer completed"
                );
                send_selection_notify_resp(conn, &transfer.request, true)?;
                return Ok(OutgoingAction::Done);
            }
            OutgoingStep::FlushChunk => {
                let remaining = transfer.flush_data()?;
                trace!(
                    requestor = transfer.request.requestor,
                    remaining,
                    "Sent trailing INCR chunk at EOF"
                );
                return Ok(OutgoingAction::DoneReading);
            }
            OutgoingStep::FlushFinalZero => {
                transfer.flush_zero_terminator()?;
                trace!(
                    requestor = transfer.request.requestor,
                    "Sent final 0-byte INCR terminator at EOF"
                );
                return Ok(OutgoingAction::DoneReading);
            }
            OutgoingStep::WaitForDelete { .. } => return Ok(OutgoingAction::DoneReading),
            OutgoingStep::Close => return Ok(OutgoingAction::Done),
            OutgoingStep::ContinueReading | OutgoingStep::PauseReading | OutgoingStep::StartIncr => {
                return Ok(OutgoingAction::WaitForReadable);
            }
        }
    }
}

pub enum IncomingAction {
    Done,
    WaitForProperty,
    WaitForWritable,
}

pub fn write_selection_callback(
    fd: BorrowedFd<'_>,
    conn: &RustConnection,
    atoms: &Atoms,
    transfer: &mut IncomingTransfer,
) -> Result<IncomingAction, ReplyOrIdError> {
    match transfer.write_selection(fd) {
        Ok(true) => {
            if transfer.incr {
                conn.delete_property(*transfer.window, atoms._WL_SELECTION)?;
                conn.flush()?;
                Ok(IncomingAction::WaitForProperty)
            } else {
                debug!(?transfer, "Non-Incr Transfer complete!");
                Ok(IncomingAction::Done)
            }
        }
        Ok(false) => Ok(IncomingAction::WaitForWritable),
        Err(err) => {
            warn!(?err, "Transfer errored; aborting incoming selection transfer");
            transfer.source_data.clear();
            if transfer.incr {
                let _ = conn.delete_property(*transfer.window, atoms._WL_SELECTION);
                let _ = conn.flush();
            }
            Ok(IncomingAction::Done)
        }
    }
}

pub fn send_selection_notify_resp(
    conn: &RustConnection,
    req: &SelectionRequestEvent,
    success: bool,
) -> Result<(), ReplyOrIdError> {
    let property = if success {
        effective_request_property(req.property, req.target)
    } else {
        AtomEnum::NONE.into()
    };
    conn.send_event(
        false,
        req.requestor,
        EventMask::NO_EVENT,
        SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: req.time,
            requestor: req.requestor,
            selection: req.selection,
            target: req.target,
            property,
        },
    )?;
    conn.flush()?;
    Ok(())
}
