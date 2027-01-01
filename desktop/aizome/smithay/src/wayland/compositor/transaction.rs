// A synchronized update stays on its surface until an independent
// commit reaches it. Only after all constraints are satisfied do those
// updates form a single transaction for the compositor to apply.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt,
    sync::{atomic::AtomicBool, Arc},
};

use indexmap::IndexMap;
use wayland_server::{protocol::wl_surface::WlSurface, DisplayHandle, Resource, Weak};

use crate::utils::{IsAlive, Serial};

use super::{tree::PrivateSurfaceData, CompositorHandler};

/// Types potentially blocking state changes
pub trait Blocker {
    /// Retrieve the current state of the blocker
    fn state(&self) -> BlockerState;
}

/// States of a [`Blocker`]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlockerState {
    /// The block is pending and not resolved yet
    Pending,
    /// The block got released and changes can be applied
    Released,
    /// The block got cancelled and changes should be discarded
    Cancelled,
}

/// A simple [`Blocker`] barrier
#[derive(Debug, Clone)]
pub struct Barrier(Arc<AtomicBool>);

impl PartialEq for Barrier {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for Barrier {}

impl Barrier {
    /// Initialize a new [`Barrier`] with the provided state
    pub fn new(signaled: bool) -> Self {
        Self(Arc::new(AtomicBool::new(signaled)))
    }

    /// Query if this barrier has been signaled
    #[inline]
    pub fn is_signaled(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Signal this barrier
    #[inline]
    pub fn signal(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Release)
    }
}

impl Blocker for Barrier {
    fn state(&self) -> BlockerState {
        if self.is_signaled() {
            BlockerState::Released
        } else {
            BlockerState::Pending
        }
    }
}

// Dependencies describe committed snapshots in MultiCache. They never
// duplicate a buffer or its ownership guard.
#[derive(Debug)]
pub(super) struct Update {
    pub(super) id: Serial,
    pub(super) blockers: Vec<Box<dyn Blocker + Send>>,
    pub(super) children: Vec<(Weak<WlSurface>, Serial)>,
    pub(super) dependent: Option<Weak<WlSurface>>,
}

#[derive(Debug)]
pub(crate) struct Transaction {
    // The common one-surface transaction needs no collection allocation.
    root: (Weak<WlSurface>, Serial),
    descendants: IndexMap<Weak<WlSurface>, Serial>,
}

impl fmt::Debug for Box<dyn Blocker + Send> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Blocker").field("state", &self.state()).finish()
    }
}

// The Rust Wayland backend still resolves the object id during its
// destruction callbacks. Smithay has already marked that surface dead.
fn live(surface: &Weak<WlSurface>) -> Option<WlSurface> {
    surface.upgrade().ok().filter(IsAlive::alive)
}

impl Transaction {
    fn ready(root: (Weak<WlSurface>, Serial), children: &mut Vec<(Weak<WlSurface>, Update)>) -> Self {
        // Applying the newest selected snapshot merges its predecessors
        // in order. Notify the compositor just once per surface.
        let mut descendants = IndexMap::new();
        for (child, update) in children.drain(..) {
            let latest = descendants.entry(child).or_insert(update.id);
            if *latest < update.id {
                *latest = update.id;
            }
        }
        Self { root, descendants }
    }

    pub(crate) fn apply<C: CompositorHandler + 'static>(self, dh: &DisplayHandle, state: &mut C) {
        // The root was fixed at submission. A later set_sync/set_desync
        // cannot change which commit makes the whole tree visible.
        let mut detached = Vec::new();
        for (surface, id) in &self.descendants {
            let Some(child) = live(surface) else { continue };
            // A delayed commit can outlive the child's role or parent.
            // Only defer rendering if the submitted tree still covers it.
            let covered = PrivateSurfaceData::apply_state(&child, *id, dh, |parent| {
                self.root.0 == *parent || self.descendants.contains_key(&parent.downgrade())
            });
            PrivateSurfaceData::invoke_post_commit_hooks::<C>(state, dh, &child);
            if covered {
                state.commit_synchronized(&child);
            } else {
                detached.push(child);
            }
        }
        for child in detached {
            state.commit(&child);
        }
        let (surface, id) = self.root;
        if let Some(root) = live(&surface) {
            PrivateSurfaceData::with_states(&root, |states| states.cached_state.apply_state(id, dh));
            PrivateSurfaceData::invoke_post_commit_hooks::<C>(state, dh, &root);
            state.commit(&root);
        }
    }
}

// A delayed parent must not monopolize a shared prefix. For example,
// after reparenting, P can depend on C1 while Q needs C1 and C2. Either
// can submit first. If only C2 has a timer, P must still apply C1 now.
type Key = (Weak<WlSurface>, u32);

#[derive(Debug, Default)]
pub(crate) struct TransactionQueue {
    roots: VecDeque<(Weak<WlSurface>, Update)>,
    // Only deferred work needs an index. A desynchronized update is a
    // separate root: it orders subsequent commits on that surface but
    // cannot be taken through an old parent's child dependency.
    blocked_roots: HashSet<Key>,
    synchronized: HashMap<Key, Update>,
    // Reuse traversal storage across submissions, including wide trees.
    children: Vec<(Weak<WlSurface>, Update)>,
}

impl TransactionQueue {
    pub(super) fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    pub(super) fn submit(&mut self, surface: &WlSurface, updates: impl IntoIterator<Item = Update>) {
        self.roots
            .extend(updates.into_iter().map(|u| (surface.downgrade(), u)));
    }

    // Collect exactly the prefix named by this edge. Each update moves
    // once, even for a diamond in the dependency graph. No surface lock
    // is held while following an edge to another surface.
    fn collect(&mut self, child: &Weak<WlSurface>, through: Serial) {
        let start = self.children.len();
        if let Some(surface) = live(child) {
            PrivateSurfaceData::take_synchronized(&surface, through, |update| {
                self.children.push((child.clone(), update));
            });
        }
        if !self.synchronized.is_empty() {
            // A previous submission may already hold an older part of
            // this prefix. Stop at the first applied or independent update.
            let previous = self
                .children
                .get(start)
                .map_or(through.0, |(_, u)| u.id.0.wrapping_sub(1));
            let mut key = (child.clone(), previous);
            while let Some(update) = self.synchronized.remove(&key) {
                key.1 = key.1.wrapping_sub(1);
                self.children.push((child.clone(), update));
            }
        }
    }

    fn collect_children(&mut self, root: &Update) {
        for (child, through) in &root.children {
            self.collect(child, *through);
        }
        let mut i = 0;
        while i < self.children.len() {
            for j in 0..self.children[i].1.children.len() {
                let (child, through) = self.children[i].1.children[j].clone();
                self.collect(&child, through);
            }
            i += 1;
        }
    }

    fn blocked_by_root(&self, surface: &Weak<WlSurface>, id: Serial) -> bool {
        !self.blocked_roots.is_empty()
            && self
                .blocked_roots
                .contains(&(surface.clone(), id.0.wrapping_sub(1)))
    }

    fn state(&self, surface: &Weak<WlSurface>, root: &Update) -> BlockerState {
        use BlockerState::*;
        if !surface.is_alive() && !self.children.iter().any(|(s, _)| s.is_alive()) {
            return Cancelled;
        }
        let updates = std::iter::once((surface, root)).chain(self.children.iter().map(|(s, u)| (s, u)));
        let mut state = Released;
        for (s, update) in updates {
            if self.blocked_by_root(s, update.id) {
                state = Pending;
            }
            // Timers and fences on a destroyed surface may never fire.
            // Its surviving dependencies still have their own constraints.
            if !update.blockers.is_empty() && live(s).is_none() {
                continue;
            }
            for blocker in &update.blockers {
                match blocker.state() {
                    Cancelled => return Cancelled,
                    Pending => state = Pending,
                    Released => (),
                }
            }
        }
        state
    }

    pub(crate) fn take_ready(&mut self) -> Vec<Transaction> {
        let mut ready = Vec::new();
        loop {
            let mut waiting_on_child = false;
            let before = self.roots.len();
            for _ in 0..before {
                let (surface, root) = self.roots.pop_front().unwrap();
                // Check before collecting. Reversing parent and child
                // roles can make the root's own previous synchronized
                // update reachable through one of its current children.
                // Only an earlier candidate can apply that predecessor.
                let predecessor = !self.synchronized.is_empty()
                    && self
                        .synchronized
                        .contains_key(&(surface.clone(), root.id.0.wrapping_sub(1)));
                self.collect_children(&root);
                let state = self.state(&surface, &root);
                if state == BlockerState::Pending || (predecessor && state == BlockerState::Released) {
                    waiting_on_child |= predecessor;
                    self.synchronized
                        .extend(self.children.drain(..).map(|(s, u)| ((s, u.id.0), u)));
                    self.blocked_roots.insert((surface.clone(), root.id.0));
                    self.roots.push_back((surface, root));
                    continue;
                }
                if !self.blocked_roots.is_empty() {
                    self.blocked_roots.remove(&(surface.clone(), root.id.0));
                }
                if state == BlockerState::Released {
                    ready.push(Transaction::ready((surface, root.id), &mut self.children));
                } else {
                    self.children.clear();
                }
            }
            // A later candidate may have consumed a previously blocked
            // prefix. Only retry if a root waited on one and we made progress.
            if !waiting_on_child || before == self.roots.len() {
                return ready;
            }
        }
    }
}
