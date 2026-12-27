//! Aizome's compositor logic: what happens on the desktop, as opposed to
//! the plumbing that keeps clients connected (the core,
//! `aizome-comp-core`).
//!
//! It holds window management and placement (`wm/`, `actions.rs`), tab
//! groups and Desks, key and pointer bindings and the command key
//! (`bindings.rs`, `input.rs`), focus policy, decorations and how they're
//! drawn (`decor.rs`; text and icons come from the core), the overlays (switcher,
//! overview, marking menu, area picker), motion (`anim.rs`), and each
//! frame's scene (`render.rs`).
//!
//! The core loads this library at run time and swaps it for a new build
//! (`aizomectl reload`, ⌃❖R) between two frames, without disconnecting a
//! client: the old logic saves its state ([`Saved`], JSON), the new one
//! starts from it. Rules for code here (docs/reload.md):
//!
//! - Keep state in [`Logic`] (reached through `state.lg.m()`), never in
//!   smithay's user data or anywhere else the core keeps: a rebuilt
//!   library's types keep their TypeIds but may change their layout.
//! - No statics that must survive a reload; they start afresh.
//! - No closures of your own on the event loop: ask the core for timers
//!   ([`State::schedule`]); pointer grabs go through
//!   [`State::set_logic_pointer_grab`].
//! - New fields of saved state need `#[serde(default)]`.
//! - A panic is caught; the core rolls back to the logic that ran before
//!   and tells the user.

pub mod actions;
pub mod anim;
pub mod bindings;
pub mod cmdkey;
pub mod config;
pub mod decor;
pub mod frost;
pub mod grabs;
pub mod hooks;
pub mod input;
pub mod memory;
pub mod overlays;
pub mod render;
pub mod requests;
pub mod scales;
pub mod slides;
pub mod wm;

use std::collections::{HashMap, HashSet};

use aizome_comp_core::logic::LogicHost;
use serde::{Deserialize, Serialize};

pub use aizome_comp_core::{Rect, State, WinId};

/// A variant of this logic built for tests (`AIZOME_LOGIC_VARIANT` at
/// build time): `red` draws the focus colour pure red and takes the
/// `test-panic` action, which panics.
pub const VARIANT: Option<&str> = option_env!("AIZOME_LOGIC_VARIANT");

/// What logic modules use everywhere.
pub mod prelude {
    pub use crate::actions::Actions;
    pub use crate::input::InputExt;
    pub use crate::requests::RequestsExt;
    pub use crate::{Lg, Logic};
    pub use aizome_comp_core::{Aizome, Rect, State, WinId};
}

/// The action a key decided on, run once the key is through.
pub enum PendingKeyAction {
    Binding(bindings::Action),
    /// Deferred switcher close triggered by releasing ❖, run once the release
    /// has updated smithay's keyboard state while focus is still unset.
    CloseSwitcher {
        activate: bool,
    },
}

/// The logic's state.
pub struct Logic {
    /// The window-management model: windows, tab groups, Desks, stacking,
    /// focus history.
    pub wm: wm::Model,
    /// What the logic keeps per window beside the model.
    pub wins: HashMap<WinId, WinData>,
    /// Windows whose IPC description changed since the last broadcast.
    pub dirty_windows: HashSet<WinId>,
    /// Last size and position per app_id.
    pub remembered: memory::Remembered,
    pub bindings: bindings::Bindings,
    pub anims: anim::Animations,
    pub overlays: overlays::Overlays,
    /// The shell's notification cards sliding in and out.
    pub slides: slides::Slides,
    pub interactive: input::Interactive,
    /// Slow keys and sticky keys.
    pub access: input::Access,
    /// The action a key decided on, run once the key is through.
    pub pending_action: Option<PendingKeyAction>,
    /// What was last published to the core ([`hooks::publish`]).
    published: Option<(u64, bool, bool, bool)>,
    /// The surfaces' scales as last told ([`scales::refresh`]).
    pub scales_seen: Option<u64>,
    /// Processes playing sound, with their parents (a browser plays from a
    /// child of the process its windows belong to), as the shell says.
    pub audible: HashSet<i32>,
    /// True while an automatic focus call (`window_mapped`, client fullscreen)
    /// is executing, so `focus_window` can distinguish explicit user focus
    /// choices from startup auto-focus.
    pub auto_focusing: bool,
}

/// Per window, beside the model.
#[derive(Default)]
pub struct WinData {
    pub decor: decor::DecorCache,
    /// Anchors attached to interactive resize configures, coalesced into serial
    /// ranges per distinct anchor so long drags (> 64 motions) never evict the
    /// anchor for an earlier configure that a slow client has yet to commit.
    pub resize_anchors: Vec<PendingAnchor>,
    /// The size last asked of the client.
    pub requested_size: Option<(i32, i32)>,
    /// Nominal placement rectangle last requested for a placed (`Split*`/`Fill`)
    /// window, so `refit_placed_windows` only preserves a wider client `min_size`
    /// when the placement target itself has not changed.
    pub placed_target: Option<Rect>,
    /// Incremented on external geometry mutations (move, IPC resize, placement,
    /// relayout, output adoption, stacking/unstacking) so a live `ResizeGrab`
    /// stops instead of continuing from a stale starting rectangle.
    pub geom_rev: u64,
    /// True when an intermediate resize commit updated the active tab's rect
    /// while deferring peer configures until settlement, so peers still sync on
    /// settlement even if the final size equals the intermediate size.
    pub group_sync_pending: bool,
    /// Short post-map grace window during which an initially-unidentified
    /// toplevel (e.g. an X11 askpass before `WM_CLASS` arrives via
    /// xwayland-satellite) may promote to a floating auth prompt on
    /// `AppIdChanged`.
    pub late_prompt_until: Option<std::time::Instant>,
    /// Whether late auth-prompt promotion may also restore focus (cleared if
    /// the user explicitly focused another window after this window mapped).
    pub late_prompt_may_focus: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResizeAnchor {
    pub left: bool,
    pub top: bool,
    /// The rect when the resize began.
    pub start: Rect,
    /// Display content bounds when the resize originated from a tiled placement
    /// (split/fill); `None` for ordinary free-window resizes.
    #[serde(default)]
    pub bounds: Option<Rect>,
    /// True for configures sent while the pointer grab was active; false on the
    /// release configure sent by `ResizeGrab::unset` (or after logic reload).
    pub active: bool,
}

/// A contiguous range of configure serials that share one [`ResizeAnchor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingAnchor {
    pub first_serial: u32,
    pub last_serial: u32,
    pub anchor: ResizeAnchor,
}

/// What a logic hands to the next across a reload: the model and what
/// else the user would miss (and cards in motion). Caches, overlays and
/// grabs start afresh.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub model: Option<wm::Model>,
    pub requested_sizes: HashMap<WinId, (i32, i32)>,
    pub resize_anchors: HashMap<WinId, Vec<PendingAnchor>>,
    pub group_sync_pending: Vec<WinId>,
    /// Notification cards in motion.
    pub slides: Vec<slides::SavedSlide>,
    pub audible: Vec<i32>,
}

impl Logic {
    pub fn new(settings: &aizome_comp_core::aizome_config::Settings) -> Logic {
        let desks = settings.desks_or_default().into_iter().map(|d| (d.name, d.folder));
        Logic {
            wm: wm::Model::new(desks),
            wins: HashMap::new(),
            dirty_windows: HashSet::new(),
            remembered: memory::Remembered::load(),
            bindings: bindings::Bindings::new(&settings.keys.bindings),
            anims: anim::Animations::default(),
            overlays: overlays::Overlays::default(),
            slides: slides::Slides::default(),
            interactive: input::Interactive::default(),
            access: input::Access::default(),
            pending_action: None,
            published: None,
            scales_seen: None,
            audible: HashSet::new(),
            auto_focusing: false,
        }
    }

    /// Whether any of a Desk's windows belongs to a process playing sound.
    pub fn desk_audible(&self, desk: wm::DeskId) -> bool {
        !self.audible.is_empty()
            && self
                .wm
                .desk_windows(desk)
                .iter()
                .any(|id| self.wm.get(*id).and_then(|w| w.pid).is_some_and(|pid| self.audible.contains(&pid)))
    }

    /// Notes that a window's IPC description changed.
    pub fn window_changed(&mut self, id: WinId) {
        self.dirty_windows.insert(id);
    }

    pub fn data(&mut self, id: WinId) -> &mut WinData {
        self.wins.entry(id).or_default()
    }

    /// Invalidates any pending resize anchors and bumps `geom_rev` so a live
    /// interactive resize grab sees its starting geometry was superseded.
    pub fn invalidate_resize(&mut self, id: WinId) {
        let d = self.data(id);
        d.geom_rev = d.geom_rev.wrapping_add(1);
        d.resize_anchors.clear();
        d.placed_target = None;
    }

    /// Associates a configure `serial` with the resize `anchor` that produced it,
    /// coalescing consecutive configures with the same anchor into a single
    /// serial range so long drags never evict an older outstanding serial.
    pub fn push_resize_anchor(&mut self, id: WinId, serial: u32, anchor: ResizeAnchor) {
        let anchors = &mut self.data(id).resize_anchors;
        if let Some(last) = anchors.last_mut() {
            if last.anchor == anchor {
                last.last_serial = serial;
                return;
            }
            if last.first_serial == serial && last.last_serial == serial {
                last.anchor = anchor;
                return;
            }
        }
        anchors.push(PendingAnchor { first_serial: serial, last_serial: serial, anchor });
    }

    /// Resolves the resize anchor that produced `current_serial`, pruning
    /// superseded ranges and clearing inactive entries once settled.
    pub fn anchor_for_serial(&mut self, id: WinId, current_serial: Option<u32>, settled: bool) -> Option<ResizeAnchor> {
        let d = self.wins.get_mut(&id)?;
        let cs = current_serial?;
        let idx = d.resize_anchors.iter().rposition(|e| cs.wrapping_sub(e.first_serial) as i32 >= 0)?;
        let entry = d.resize_anchors[idx];
        if idx > 0 {
            d.resize_anchors.drain(..idx);
        }
        if settled && !entry.anchor.active && cs.wrapping_sub(entry.last_serial) as i32 >= 0 {
            d.resize_anchors.clear();
        }
        Some(entry.anchor)
    }
}

/// This library's mark: the address of a static, different for every
/// copy loaded.
static MARK: u8 = 0;

fn mark() -> usize {
    &MARK as *const u8 as usize
}

/// The logic's state, from the core's slot.
pub trait Lg {
    fn m(&mut self) -> &mut Logic;
    fn r(&self) -> &Logic;
}

impl Lg for LogicHost {
    fn m(&mut self) -> &mut Logic {
        let (p, owner) = self.raw();
        assert!(!p.is_null() && owner == mark(), "compositor logic code ran against another logic's state");
        // Safety: this library made the box (the mark says so) and the
        // borrow is tied to the core's slot, which the borrow checker
        // keeps from being taken twice.
        unsafe { &mut *(p as *mut Logic) }
    }

    fn r(&self) -> &Logic {
        let (p, owner) = self.raw();
        assert!(!p.is_null() && owner == mark(), "compositor logic code ran against another logic's state");
        // Safety: as above.
        unsafe { &*(p as *const Logic) }
    }
}

/// Gives the core a fresh state box (from `init`).
fn install(host: &mut LogicHost, logic: Logic) {
    let p = Box::into_raw(Box::new(logic)) as *mut ();
    host.set_raw(p, mark());
}

/// Takes the state box back (from `release`).
fn uninstall(host: &mut LogicHost) -> Option<Box<Logic>> {
    let (p, owner) = host.raw();
    if p.is_null() || owner != mark() {
        return None;
    }
    host.take_raw();
    // Safety: made by `install` in this library.
    Some(unsafe { Box::from_raw(p as *mut Logic) })
}

/// The ABI this library was built against, readable from its file before
/// it is loaded.
#[used]
static ABI_MARK: [u8; 81] = aizome_comp_core::logic::abi_marker();

/// The entry point the core looks up.
#[unsafe(no_mangle)]
pub fn aizome_logic_entry() -> &'static aizome_comp_core::LogicVTable {
    // Touch the mark so it's kept.
    let _ = std::hint::black_box(&ABI_MARK);
    &hooks::VTABLE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desk_plays_sound_when_a_window_of_a_playing_process_is_on_it() {
        let mut l = Logic::new(&aizome_comp_core::aizome_config::Settings::default());
        let d2 = l.wm.desks()[1].id;
        let rect = crate::wm::Rect::new(0, 0, 100, 100);
        let a = l.wm.insert("firefox", "Music", Some(4242), rect, None);
        l.wm.move_to_desk(a, d2);
        assert!(!l.desk_audible(d2));
        l.audible = [4242].into_iter().collect();
        assert!(l.desk_audible(d2));
        assert!(!l.desk_audible(l.wm.desks()[0].id));
    }
}
